//! Chromium's process: whether it ended, and its helpers, which share its process group (set at
//! launch, the group id is Chromium's pid).
//!
//! A pid, and so the group id, stays reserved while Chromium is an unreaped zombie or while any
//! helper lives. So the group is only ever signalled right after `Browser::close` reaps the
//! leader, and only while a probe sees it non-empty: never after a delay that could let the id
//! be reused by another process.

use smol::Timer;
use std::time::{Duration, Instant};

/// How long the helpers left in the group get after the leader is reaped, before they are
/// killed.
const HELPERS_GRACE: Duration = Duration::from_secs(5);
/// How long the helpers get to go once killed.
const KILLED_GRACE: Duration = Duration::from_secs(1);
const POLL_EVERY: Duration = Duration::from_millis(50);

/// Whether `pid`, a child of ours, has ended. Never reaps it (`WNOWAIT`): the zombie keeps the
/// pid and the group id ours until `Browser::close` reaps it.
pub(crate) fn has_exited(pid: u32) -> bool {
    // SAFETY: an all-zero `siginfo_t` is a valid value; `waitid` fills it.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid, writable `siginfo_t`; `WNOWAIT` leaves the child waitable.
    let found = unsafe {
        libc::waitid(
            libc::P_PID,
            pid,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    found == 0 && info.si_pid != 0
}

/// Called right after the leader `pid` is reaped: waits for its group to empty, kills what is
/// left after `HELPERS_GRACE`. True once the group is empty.
pub(crate) async fn settle(pid: u32) -> bool {
    // 0 and 1 would name our own group and init's.
    let group = match i32::try_from(pid) {
        Ok(group) if group > 1 => group,
        _ => return false,
    };
    settle_with(
        || group_is_empty(group),
        || {
            // SAFETY: `killpg` only sends a signal; the probe just saw the group non-empty, so
            // its id is still reserved for our helpers.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        },
        HELPERS_GRACE,
        KILLED_GRACE,
    )
    .await
}

/// The decision of `settle`: no signal for a group seen empty; one kill once `grace` passes
/// with the group still non-empty, then `killed_grace` for it to empty.
async fn settle_with(
    mut is_empty: impl FnMut() -> bool,
    kill: impl FnOnce(),
    grace: Duration,
    killed_grace: Duration,
) -> bool {
    if wait_until_empty(&mut is_empty, grace).await {
        return true;
    }
    kill();
    wait_until_empty(&mut is_empty, killed_grace).await
}

async fn wait_until_empty(is_empty: &mut impl FnMut() -> bool, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if is_empty() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        Timer::after(POLL_EVERY).await;
    }
}

fn group_is_empty(group: i32) -> bool {
    // SAFETY: signal 0 checks for the group's processes and sends nothing.
    let found = unsafe { libc::killpg(group, 0) } == 0;
    !found && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const SHORT: Duration = Duration::from_millis(100);

    /// `settle_with` on a group that reads `empties` in turn (the last one repeats), with the
    /// kills it sent and its answer.
    fn settle_on(empties: &[bool]) -> (bool, u32) {
        let probes = Cell::new(0);
        let kills = Cell::new(0);
        let answer = smol::block_on(settle_with(
            || {
                let n = probes.get();
                probes.set(n + 1);
                empties[n.min(empties.len() - 1)]
            },
            || kills.set(kills.get() + 1),
            SHORT,
            SHORT,
        ));
        (answer, kills.get())
    }

    #[test]
    fn a_group_seen_empty_is_never_signalled() {
        assert_eq!(settle_on(&[true]), (true, 0));
    }

    #[test]
    fn helpers_that_leave_in_the_grace_are_not_signalled() {
        assert_eq!(settle_on(&[false, false, true]), (true, 0));
    }

    #[test]
    fn helpers_that_stay_are_killed_once() {
        assert_eq!(settle_on(&[false]), (false, 1));
    }

    #[test]
    fn exited_leaves_the_child_to_be_reaped() {
        let mut child = std::process::Command::new("/usr/bin/true")
            .spawn()
            .expect("true");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !has_exited(child.id()) {
            assert!(Instant::now() < deadline, "true never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(has_exited(child.id()), "still ended on a second look");
        // A reaping check would have left nothing to wait for (ECHILD).
        let status = child.try_wait().expect("the child is still waitable");
        assert!(status.is_some_and(|s| s.success()));
    }

    #[test]
    fn a_running_child_has_not_exited() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .spawn()
            .expect("sleep");
        assert!(!has_exited(child.id()));
        let _ = child.kill();
        let _ = child.wait();
    }
}
