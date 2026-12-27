use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Workspace(PathBuf);
impl Workspace {
    fn isolated() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "reporapi-cli-{}-{unique}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, args: &[&str]) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_reporapi"))
            .args(args)
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("LOCALAPPDATA", &self.0)
            .env("XDG_CONFIG_HOME", &self.0)
            .env("PATH", &self.0)
            .env("GH_TOKEN", "synthetic-doctor-value")
            .env_remove("GITHUB_TOKEN")
            .output()
            .unwrap();
        let secret = "synthetic-doctor-value";
        assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
        output
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn doctor_offline_runs_without_helpers_or_network() {
    let temp = Workspace::isolated();
    let output = temp.run(&["doctor", "--offline", "--format", "json"]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        report.contains(
            "\"check\":\"GitHub API\",\"detail\":\"Offline mode.\",\"status\":\"skipped\""
        )
    );
    assert!(report.contains("GH_TOKEN available. Identity unchecked."));
    assert!(report.contains("\"check\":\"git\""));
    assert!(!report.contains(&*temp.0.to_string_lossy()));
    assert!(output.stderr.is_empty());
}

#[test]
fn completions_are_generated_for_each_supported_shell() {
    let temp = Workspace::isolated();
    for (shell, marker) in [
        ("bash", "complete"),
        ("zsh", "#compdef reporapi"),
        ("fish", "complete -c reporapi"),
        ("powershell", "Register-ArgumentCompleter"),
    ] {
        let output = temp.run(&["completions", shell]);
        assert!(output.status.success(), "{shell}: {:?}", output.stderr);
        let script = String::from_utf8(output.stdout).unwrap();
        for command in ["doctor", "summary", "plan", marker] {
            assert!(script.contains(command), "{shell}: {command}");
        }
        assert!(output.stderr.is_empty());
    }
    assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 0);
}

#[test]
fn invalid_filters_and_unconfirmed_history_clear_fail_before_api_access() {
    let temp = Workspace::isolated();
    for args in [
        &["list", "--min-stars", "10", "--max-stars", "2"][..],
        &["list", "--archived", "yes"],
        &["list", "--fork", "yes"],
    ] {
        assert_eq!(temp.run(args).status.code(), Some(2));
    }
    assert_eq!(temp.run(&["history", "clear"]).status.code(), Some(5));
}
