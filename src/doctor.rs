use crate::*;
use std::{fs, io::IsTerminal, time::Instant};

fn path_collision() -> bool {
    let Ok(current) = std::env::current_exe().and_then(fs::canonicalize) else {
        return false;
    };
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(format!("reporapi{}", std::env::consts::EXE_SUFFIX));
        let Ok(metadata) = fs::metadata(&candidate) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        metadata.is_file() && fs::canonicalize(candidate).is_ok_and(|path| path != current)
    })
}

fn writable(path: &Path) -> Result<()> {
    let mut parent = path;
    loop {
        match parent.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                parent = parent.parent().ok_or(Error::Data)?;
            }
            Ok(_) => return Err(Error::Data),
            Err(error) => return Err(error.into()),
        }
    }
    let probe = parent.join(format!(
        ".reporapi-doctor-{}-{}",
        std::process::id(),
        OffsetDateTime::now_utc().unix_timestamp_nanos()
    ));
    store::save(&probe, "", false)?;
    fs::remove_file(probe)?;
    Ok(())
}

fn storage_root(root: PathBuf) -> Result<PathBuf> {
    match root.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => Ok(root),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(root),
        _ => Err(Error::Data),
    }
}

struct Checks(Report);
impl Checks {
    fn add(&mut self, check: &'static str, status: &'static str, detail: impl Into<J>) {
        self.0
            .items
            .push(obj!("check" => check, "status" => status, "detail" => detail.into()));
        if status == "fail" {
            self.0.code = 1;
        }
    }
    fn local(&mut self, check: &'static str, result: Result<()>, help: &'static str) {
        match result {
            Ok(()) => self.add(check, "pass", "Available"),
            Err(_) => self.add(check, "fail", help),
        }
    }
    fn helper(&mut self, name: &'static str, help: &'static str, stop: &Stop) {
        let result = security::run(
            security::command(name).arg("--version"),
            4096,
            stop,
            Instant::now() + Duration::from_secs(3),
        );
        self.add(
            name,
            if result.is_ok() { "pass" } else { "warning" },
            if result.is_ok() { "Available" } else { help },
        );
    }
}

pub fn run(root: Result<PathBuf>, offline: bool, stop: &Stop) -> Result<Report> {
    let mut checks = Checks(Report::new(J::Null));
    checks.add("version", "pass", env!("CARGO_PKG_VERSION"));
    checks.add(
        "platform",
        "pass",
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
    );
    checks.helper(
        "git",
        "Install Git to scan committed local snapshots.",
        stop,
    );
    checks.helper(
        "gh",
        "Install GitHub CLI to use its login, or set GH_TOKEN.",
        stop,
    );
    match root.and_then(storage_root) {
        Err(_) => {
            checks.add(
                "storage",
                "fail",
                "Set a valid platform application data directory.",
            );
            for check in ["configuration", "cache", "history"] {
                checks.add(check, "skipped", "Application data directory unavailable.");
            }
        }
        Ok(root) => {
            checks.local("configuration", store::Config::read(&root).map(|_| ()),
                "Check config.json permissions and schema. Move an invalid file aside to use defaults.");
            checks.local(
                "cache",
                writable(&root.join("cache")),
                "Give your user access to the application data and cache directories.",
            );
            checks.local(
                "history",
                writable(&root.join("history")),
                "Give your user access to the application data and history directories.",
            );
        }
    }
    if std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::env::var("TERM").as_deref() != Ok("dumb")
    {
        checks.add("terminal", "pass", "Interactive terminal detected.");
    } else {
        checks.add(
            "terminal",
            "warning",
            "Open a supported interactive terminal for the workspace.",
        );
    }
    if path_collision() {
        checks.add(
            "command name",
            "warning",
            "Another reporapi executable is on PATH. Use its full path or check command resolution.",
        );
    } else {
        checks.add(
            "command name",
            "pass",
            "No other reporapi executable found on PATH.",
        );
    }
    check(stop)?;
    if offline {
        match api::credential_source(stop) {
            Ok(source) => checks.add(
                "credentials",
                "pass",
                format!("{source} available. Identity unchecked."),
            ),
            Err(_) => checks.add(
                "credentials",
                "warning",
                "Check environment overrides or run reporapi auth login.",
            ),
        }
        checks.add("GitHub API", "skipped", "Offline mode.");
    } else {
        match Api::open(stop.clone()) {
            Ok(api) => {
                checks.add("credentials", "pass", format!("{} verified.", api.source));
                checks.add("GitHub API", "pass", "Authenticated API request succeeded.");
            }
            Err(error) => {
                check(stop)?;
                checks.add("credentials", "warning", error.to_string());
                match api::ping(stop) {
                    Ok(()) => checks.add("GitHub API", "pass", "Public API request succeeded."),
                    Err(error) => checks.add("GitHub API", "fail", error.to_string()),
                }
            }
        }
    }
    check(stop)?;
    Ok(checks.0)
}
