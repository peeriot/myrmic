use std::path::Path;
use std::process::{Command, Output};

fn delete(pid_dir: &Path, names: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_myrmic"))
        .args(["runtimes", "delete", "--pid-path"])
        .arg(pid_dir)
        .args(names)
        .output()
        .expect("myrmic runs")
}

/// The pid file of a runtime that is gone, which `delete` removes.
fn stale_pid_file(pid_dir: &Path, name: &str) {
    std::fs::write(pid_dir.join(format!("{name}.pid")), "1\n").expect("write pid file");
}

#[test]
fn missing_names_do_not_keep_the_others_from_being_deleted() {
    let dir = tempfile::tempdir().expect("tempdir");
    stale_pid_file(dir.path(), "a");
    stale_pid_file(dir.path(), "b");
    stale_pid_file(dir.path(), "other");

    let output = delete(dir.path(), &["missing1", "a", "missing2", "b"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success(), "{stderr}");
    for name in ["missing1", "missing2"] {
        let message = format!("no runtime {name:?} found in");
        assert_eq!(stderr.matches(&message).count(), 1, "{stderr}");
    }
    assert!(!dir.path().join("a.pid").exists(), "{stderr}");
    assert!(!dir.path().join("b.pid").exists(), "{stderr}");
    assert!(dir.path().join("other.pid").exists(), "{stderr}");
}

#[test]
fn a_failed_delete_does_not_keep_the_others_from_being_deleted() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Listed in the pid directory, but gone when `delete` opens it.
    std::os::unix::fs::symlink("nowhere", dir.path().join("broken.pid")).expect("symlink");
    stale_pid_file(dir.path(), "a");
    stale_pid_file(dir.path(), "b");

    let output = delete(dir.path(), &["a", "broken", "b"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("no runtime \"broken\""), "{stderr}");
    assert!(!dir.path().join("a.pid").exists(), "{stderr}");
    assert!(!dir.path().join("b.pid").exists(), "{stderr}");
}
