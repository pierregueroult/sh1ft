//! Chromium on `--remote-debugging-pipe`: fd 3 carries commands to Chromium, fd 4
//! carries replies and events back, one JSON message per NUL byte.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One CDP event: method, params, flat session id (empty for the browser session).
#[derive(Debug, Clone)]
pub struct Event {
    pub method: String,
    pub params: Value,
    pub session: String,
    /// When the reader thread finished reading the message off fd 4.
    pub at: Instant,
}

type Pending = Arc<Mutex<HashMap<u64, Sender<Value>>>>;

pub struct Browser {
    child: Child,
    pub pid: i32,
    writer: Mutex<File>,
    next_id: AtomicU64,
    pending: Pending,
    events: Mutex<Option<Receiver<Event>>>,
    profile: PathBuf,
}

/// The Chromium executable unpacked by `fetch.sh`, unless `CHROMIUM` names another.
pub fn default_executable() -> PathBuf {
    if let Some(path) = std::env::var_os("CHROMIUM") {
        return PathBuf::from(path);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.join("target/chromium-spike/Chromium.app/Contents/MacOS/Chromium")
}

fn pipe() -> std::io::Result<(i32, i32)> {
    let mut fds = [0i32; 2];
    // SAFETY: `fds` has room for the two descriptors `pipe` writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // Move both ends above 10 and mark them close-on-exec, so `dup2` onto 3 and 4
    // in the child never clobbers the other end.
    let mut out = [0i32; 2];
    for (i, fd) in fds.iter().enumerate() {
        // SAFETY: `fd` is a descriptor `pipe` just returned.
        out[i] = unsafe { libc::fcntl(*fd, libc::F_DUPFD_CLOEXEC, 10) };
        if out[i] < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the original descriptor is ours and no longer used.
        unsafe { libc::close(*fd) };
    }
    Ok((out[0], out[1]))
}

impl Browser {
    /// Starts headless Chromium on the pipe with a fresh 0700 profile folder.
    pub fn launch(executable: &Path, extra: &[&str]) -> std::io::Result<Arc<Browser>> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let profile = std::env::temp_dir().join(format!(
            "chromium-pipe-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&profile)?;
        std::fs::set_permissions(&profile, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;

        let (to_chrome_r, to_chrome_w) = pipe()?;
        let (from_chrome_r, from_chrome_w) = pipe()?;

        // Extra switches for experiments only (`CHROMIUM_EXTRA`, space separated).
        let env_extra = std::env::var("CHROMIUM_EXTRA").unwrap_or_default();
        let mut cmd = Command::new(executable);
        cmd.arg("--headless")
            .arg("--remote-debugging-pipe")
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("--use-mock-keychain")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .args(extra)
            .args(env_extra.split_whitespace())
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(to_chrome_r, 3) < 0 || libc::dup2(from_chrome_w, 4) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // Own process group: the whole Chromium tree can be measured and killed at once.
                libc::setpgid(0, 0);
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        // SAFETY: the child holds its own copies; these ends are ours to close.
        unsafe {
            libc::close(to_chrome_r);
            libc::close(from_chrome_w);
        }
        // SAFETY: each descriptor is owned by exactly one `File` from here on.
        let writer = unsafe { File::from_raw_fd(to_chrome_w) };
        let reader = unsafe { File::from_raw_fd(from_chrome_r) };

        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, events_rx) = channel();
        let pid = child.id() as i32;
        let browser = Arc::new(Browser {
            child,
            pid,
            writer: Mutex::new(writer),
            next_id: AtomicU64::new(1),
            pending: pending.clone(),
            events: Mutex::new(Some(events_rx)),
            profile,
        });
        std::thread::Builder::new()
            .name("cdp-reader".into())
            .spawn(move || read_loop(reader, pending, events_tx))?;
        Ok(browser)
    }

    pub fn take_events(&self) -> Receiver<Event> {
        self.events.lock().expect("events lock").take().expect("events taken once")
    }

    fn write(&self, id: u64, method: &str, params: Value, session: Option<&str>) -> std::io::Result<()> {
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = Value::String(s.to_owned());
        }
        let mut bytes = serde_json::to_vec(&msg).expect("serialize");
        bytes.push(0);
        self.writer.lock().expect("writer lock").write_all(&bytes)
    }

    /// Sends a command without waiting for its reply.
    pub fn send(&self, method: &str, params: Value, session: Option<&str>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let _ = self.write(id, method, params, session);
    }

    /// Sends a command and waits for its reply (`result` on success, the `error` object as Err).
    pub fn call(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value, Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        self.pending.lock().expect("pending lock").insert(id, tx);
        if let Err(e) = self.write(id, method, params, session) {
            return Err(json!({ "message": e.to_string() }));
        }
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(reply) => match reply.get("error") {
                Some(err) => Err(err.clone()),
                None => Ok(reply.get("result").cloned().unwrap_or(Value::Null)),
            },
            Err(_) => Err(json!({ "message": format!("{method}: no reply in 30 s") })),
        }
    }

    /// Creates a page target and returns its flat session id (auto-attach must be on).
    pub fn new_page(&self, events: &Receiver<Event>, url: &str, context: Option<&str>) -> Result<String, Value> {
        let mut params = json!({ "url": url });
        if let Some(c) = context {
            params["browserContextId"] = Value::String(c.to_owned());
        }
        let target = self.call("Target.createTarget", params, None)?;
        let target_id = target["targetId"].as_str().unwrap_or_default().to_owned();
        let ev = wait_event(events, Duration::from_secs(10), |e| {
            e.method == "Target.attachedToTarget" && e.params["targetInfo"]["targetId"] == target_id.as_str()
        })
        .ok_or_else(|| json!({ "message": "no attachedToTarget" }))?;
        Ok(ev.params["sessionId"].as_str().unwrap_or_default().to_owned())
    }

    /// Asks Chromium to close, then kills the process group and removes the profile.
    pub fn close(&self) {
        let _ = self.call("Browser.close", json!({}), None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && process_alive(self.pid) {
            std::thread::sleep(Duration::from_millis(50));
        }
        // SAFETY: the group was created by our pre_exec for this child only.
        unsafe { libc::killpg(self.pid, libc::SIGKILL) };
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // SAFETY: as in `close`.
        unsafe { libc::killpg(self.pid, libc::SIGKILL) };
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

fn process_alive(pid: i32) -> bool {
    let mut status = 0;
    // SAFETY: non-blocking wait on our own child.
    let r = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    r == 0
}

fn read_loop(reader: File, pending: Pending, events: Sender<Event>) {
    let mut reader = BufReader::with_capacity(1 << 20, reader);
    let mut buf = Vec::with_capacity(1 << 20);
    loop {
        buf.clear();
        match reader.read_until(0, &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let at = Instant::now();
        if buf.last() == Some(&0) {
            buf.pop();
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&buf) else { continue };
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            if let Some(tx) = pending.lock().expect("pending lock").remove(&id) {
                let _ = tx.send(msg);
            }
            continue;
        }
        let Value::Object(mut obj) = msg else { continue };
        let event = Event {
            method: obj.remove("method").and_then(|m| m.as_str().map(str::to_owned)).unwrap_or_default(),
            params: obj.remove("params").unwrap_or(Value::Null),
            session: obj.remove("sessionId").and_then(|m| m.as_str().map(str::to_owned)).unwrap_or_default(),
            at,
        };
        if events.send(event).is_err() {
            // Nobody listens any more; keep draining so Chromium never blocks on fd 4.
        }
    }
}

/// Waits for the first event matching `pred`, dropping the others.
pub fn wait_event(events: &Receiver<Event>, timeout: Duration, pred: impl Fn(&Event) -> bool) -> Option<Event> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        match events.recv_timeout(left) {
            Ok(e) if pred(&e) => return Some(e),
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// Collects every event for `dur`.
pub fn collect_events(events: &Receiver<Event>, dur: Duration) -> Vec<Event> {
    let deadline = Instant::now() + dur;
    let mut out = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(e) => out.push(e),
            Err(_) => break,
        }
    }
    out
}

/// Resident set size in MiB of `root` and all its descendants (`ps -axo pid,ppid,rss`).
pub fn tree_rss_mb(root: i32) -> f64 {
    let out = Command::new("ps").args(["-axo", "pid=,ppid=,rss="]).output().expect("ps");
    let text = String::from_utf8_lossy(&out.stdout);
    let rows: Vec<(i32, i32, u64)> = text
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect();
    let mut tree = vec![root];
    let mut i = 0;
    while i < tree.len() {
        let parent = tree[i];
        tree.extend(rows.iter().filter(|r| r.1 == parent).map(|r| r.0));
        i += 1;
    }
    let kb: u64 = rows.iter().filter(|r| tree.contains(&r.0)).map(|r| r.2).sum();
    kb as f64 / 1024.0
}

/// Resident set size in MiB of the process group `pgid` (`ps -o rss= -g`).
pub fn group_rss_mb(pgid: i32) -> f64 {
    let out = Command::new("ps").args(["-o", "rss=", "-g", &pgid.to_string()]).output().expect("ps");
    let kb: u64 = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse::<u64>().ok()).sum();
    kb as f64 / 1024.0
}

/// Physical footprint in MiB of one process (`proc_pid_rusage`, what Activity Monitor shows as Memory).
pub fn footprint_mb(pid: i32) -> f64 {
    // SAFETY: zeroed plain-old-data struct, filled by the kernel.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let ptr = (&mut info as *mut libc::rusage_info_v2).cast::<libc::rusage_info_t>();
    // SAFETY: `info` is large enough for RUSAGE_INFO_V2.
    if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, ptr) } != 0 {
        return 0.0;
    }
    info.ri_phys_footprint as f64 / (1024.0 * 1024.0)
}

/// Physical footprint in MiB of `root` and all its descendants.
pub fn tree_footprint_mb(root: i32) -> f64 {
    descendants(root).into_iter().map(footprint_mb).sum()
}

fn descendants(root: i32) -> Vec<i32> {
    let out = Command::new("ps").args(["-axo", "pid=,ppid="]).output().expect("ps");
    let rows: Vec<(i32, i32)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect();
    let mut tree = vec![root];
    let mut i = 0;
    while i < tree.len() {
        let parent = tree[i];
        tree.extend(rows.iter().filter(|r| r.1 == parent).map(|r| r.0));
        i += 1;
    }
    tree
}

/// Resident set size in MiB of one process.
pub fn rss_mb(pid: u32) -> f64 {
    let out = Command::new("ps").args(["-o", "rss=", "-p", &pid.to_string()]).output().expect("ps");
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap_or(0.0) / 1024.0
}

/// Standard base64 (CDP frame data); no crate needed for a spike.
pub fn base64_decode(input: &[u8]) -> Vec<u8> {
    const fn table() -> [u8; 256] {
        let mut t = [255u8; 256];
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut i = 0;
        while i < 64 {
            t[alphabet[i] as usize] = i as u8;
            i += 1;
        }
        t
    }
    static TABLE: [u8; 256] = table();
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for &c in input {
        let v = TABLE[c as usize];
        if v == 255 {
            continue;
        }
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}
