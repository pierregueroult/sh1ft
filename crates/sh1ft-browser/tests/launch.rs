//! Launch failures, in a process of their own: fds 3 and 4 start free here, the case where a
//! descriptor of the spawn's own exec-status pipe could land on them.

mod support;

use sh1ft_browser::{BrowserError, Cdp};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

#[test]
fn a_chromium_that_cannot_run_is_a_launch_error() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/sh1ft-browser-tests")
        .join(format!("exec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let not_executable = dir.join("chromium");
    std::fs::write(&not_executable, "Hôtel Brumelonde").expect("file");
    std::fs::set_permissions(&not_executable, std::fs::Permissions::from_mode(0o600))
        .expect("0600");
    let missing = dir.join("missing");
    for exe in [&missing, &not_executable] {
        match Cdp::launch(exe, &dir, support::no_record()) {
            Err(BrowserError::Launch(_)) => {}
            Err(other) => panic!("{}: {other}", exe.display()),
            Ok(_) => panic!("{} started", exe.display()),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
