use std::{fs, path::Path, process::Command};
fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(root)
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=disabled",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success());
}
#[test]
fn committed_snapshot_only() {
    let root = std::env::temp_dir().join(format!(
        "reporapi test {} {}",
        std::process::id(),
        time::OffsetDateTime::now_utc().unix_timestamp_nanos()
    ));
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q"]);
    let secret = "A".repeat(35);
    fs::write(root.join(".env"), format!("password={secret}")).unwrap();
    fs::write(root.join("example"), "Hello").unwrap();
    git(&root, &["add", "-f", ".env", "example"]);
    git(&root, &["commit", "-qm", "Synthetic snapshot"]);
    fs::write(root.join(".env"), "no longer tracked content").unwrap();
    fs::write(root.join("untracked"), format!("password={secret}")).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_reporapi"))
            .env("HOME", &root)
            .env("LOCALAPPDATA", &root)
            .env("XDG_CONFIG_HOME", &root)
            .args(["scan", "--local"])
            .arg(&root)
            .args(["--fail-on", "warning", "--format", "json"])
            .output()
            .unwrap()
    };
    let first = run();
    assert_eq!(
        first.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let out = String::from_utf8(first.stdout).unwrap();
    assert!(
        out.contains("credential-assignment")
            && out.contains("sensitive-path")
            && !out.contains(&secret)
            && !out.contains("untracked")
    );
    fs::write(root.join("binary"), [0, 1, 2]).unwrap();
    fs::write(root.join("oversized"), vec![0; 1_048_577]).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../absent", root.join("link")).unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "Add exclusions"]);
    let second = run();
    assert_eq!(second.status.code(), Some(3));
    let out = String::from_utf8(second.stdout).unwrap();
    assert!(out.contains("\"binary\":1") && out.contains("\"oversize\":1"));
    #[cfg(unix)]
    assert!(out.contains("\"symlinks_submodules_or_invalid\":1"));
    fs::remove_dir_all(root).unwrap();
}
