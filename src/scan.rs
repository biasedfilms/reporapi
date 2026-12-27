use crate::{security::*, store::Config, *};
use std::{fs, time::Instant};
struct Entry {
    path: String,
    sha: String,
    size: u64,
    file: bool,
}
fn git(root: &Path, args: &[&str], max: usize, stop: &Stop, deadline: Instant) -> Result<Vec<u8>> {
    let mut c = command("git");
    c.env_clear();
    for k in ["PATH", "SystemRoot", "WINDIR", "TEMP", "TMPDIR"] {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_DIR", root.join(".git"))
        .current_dir(root)
        .args(["--no-pager", "--no-replace-objects"])
        .args(args);
    run(&mut c, max, stop, deadline).map_err(|err| match err {
        Error::Cancel | Error::Other(_) => err,
        _ => Error::Other("Cannot read committed Git objects. Check the repository root and local object availability."),
    })
}
fn valid(s: &str) -> bool {
    !s.contains(['\\', '\0']) && s.split('/').all(|p| !matches!(p, "" | "." | ".." | ".git"))
}
fn sensitive(path: &str) -> bool {
    let p = path.to_lowercase();
    let f = p.rsplit('/').next().unwrap_or("");
    matches!(
        f,
        ".env"
            | ".npmrc"
            | ".netrc"
            | "id_rsa"
            | "id_ed25519"
            | "credentials"
            | "credentials.json"
            | "secrets.yml"
            | "secrets.json"
    ) || (f.starts_with(".env.") && !matches!(f, ".env.example" | ".env.sample" | ".env.template"))
        || [".p12", ".pem", ".key", ".pfx"]
            .iter()
            .any(|e| f.ends_with(e))
}
pub fn local(root: &Path, cfg: &Config, stop: &Stop) -> Result<Report> {
    let start = Instant::now();
    let deadline = start + Duration::from_secs(cfg.seconds);
    ensure(
        root.symlink_metadata()?.is_dir(),
        "Select a local Git directory.",
    )?;
    let root = root.canonicalize()?;
    ensure(
        root.join(".git")
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir()),
        "Select a Git repository root with its own .git directory.",
    )?;
    for child in [
        "objects",
        "objects/info",
        "objects/pack",
        "refs",
        "config",
        "config.worktree",
        "HEAD",
        "packed-refs",
    ] {
        if let Ok(m) = root.join(".git").join(child).symlink_metadata() {
            ensure(!m.is_symlink(), "Linked Git storage is unsupported.")?
        }
    }
    ensure(
        [
            "objects/info/alternates",
            "objects/info/http-alternates",
            "commondir",
        ]
        .iter()
        .all(|path| {
            root.join(".git")
                .join(path)
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }),
        "External Git object stores are unsupported.",
    )?;
    check_git_storage(&root.join(".git/objects"), stop, deadline)?;
    let refs = root.join(".git/refs");
    if refs.try_exists()? {
        check_git_storage(&refs, stop, deadline)?;
    }
    let oid = String::from_utf8(git(
        &root,
        &["rev-parse", "--verify", "HEAD^{commit}"],
        100,
        stop,
        deadline,
    )?)
    .map_err(|_| Error::Data)?
    .trim()
    .to_owned();
    if !hex(&oid, 40) && !hex(&oid, 64) {
        return Err(Error::Data);
    }
    let raw = git(
        &root,
        &["ls-tree", "-r", "-l", "-z", &oid],
        16 << 20,
        stop,
        deadline,
    )?;
    let mut entries = vec![];
    for row in raw.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let split = row.iter().position(|&b| b == b'\t').ok_or(Error::Data)?;
        let meta = std::str::from_utf8(&row[..split]).map_err(|_| Error::Data)?;
        let path = std::str::from_utf8(&row[split + 1..]).unwrap_or("");
        let parts = meta.split_whitespace().collect::<Vec<_>>();
        if parts.len() != 4 || !hex(parts[2], oid.len()) {
            return Err(Error::Data);
        }
        let file = matches!(parts[0], "100644" | "100755") && parts[1] == "blob";
        entries.push(Entry {
            path: path.into(),
            sha: parts[2].into(),
            size: if file {
                parts[3].parse().map_err(|_| Error::Data)?
            } else {
                0
            },
            file,
        });
    }
    let mut r = Report::new(obj!("local" => "committed HEAD", "commit" => oid.as_str()));
    let label = protect(root.file_name().and_then(|s| s.to_str()).unwrap_or("local"));
    Scan {
        cfg,
        stop,
        start,
        label: &label,
        oid: &oid,
        truncated: false,
    }
    .inspect(&mut r, entries, |sha| {
        git(&root, &["cat-file", "blob", sha], 1 << 20, stop, deadline)
    })?;
    Ok(r)
}

fn check_git_storage(path: &Path, stop: &Stop, deadline: Instant) -> Result<()> {
    // Keep traversal depth fixed even when a repository has a malformed storage layout.
    let mut dirs = vec![(fs::read_dir(path)?, 0)];
    while let Some((entries, depth)) = dirs.last_mut() {
        check(stop)?;
        if Instant::now() >= deadline {
            return Err(Error::Other("Git storage inspection timed out."));
        }
        if let Some(entry) = entries.next() {
            let entry = entry?;
            let kind = entry.file_type()?;
            ensure(
                kind.is_dir() || kind.is_file(),
                "Linked or special Git storage is unsupported.",
            )?;
            if kind.is_dir() {
                ensure(
                    *depth < 32,
                    "Git storage directory nesting exceeds the limit.",
                )?;
                let depth = *depth + 1;
                dirs.push((fs::read_dir(entry.path())?, depth));
            }
        } else {
            dirs.pop();
        }
    }
    Ok(())
}
pub fn remote(api: &mut Api, scope: &Scope, r: &mut Report, item: &J, cfg: &Config) -> Result<()> {
    api.budget = Some((
        api.requests + cfg.requests as usize,
        Instant::now() + Duration::from_secs(cfg.seconds),
    ));
    let result = snapshot(api, scope, r, item, cfg);
    api.budget = None;
    result
}
fn snapshot(api: &mut Api, scope: &Scope, r: &mut Report, item: &J, cfg: &Config) -> Result<()> {
    let start = Instant::now();
    let before = api.requests;
    let stop = api.stop.clone();
    if cfg.requests < 2 {
        return Err(Error::Other("Scan requires at least two requests."));
    }
    let live;
    let item = if item["owner_id"] != api.user["id"] && item["permissions"]["push"] == J::Null {
        live = explorer::inspect(api, scope, item["repo"].s()?)?;
        if ["id", "owner_id", "repo", "visibility", "fork", "archived"]
            .iter()
            .any(|&key| live[key] != item[key])
        {
            return Err(Error::Conflict);
        }
        &live
    } else {
        item
    };
    if item["owner_id"] != api.user["id"] && item["permissions"]["push"].flag().ok() != Some(true) {
        return Err(Error::Denied);
    }
    let name = item["repo"].s()?;
    let head = api.get(&format!(
        "/repos/{name}/commits/{}",
        encode(item["default_branch"].s()?)
    ))?;
    let oid = head["sha"].s()?;
    let tree = head["commit"]["tree"]["sha"].s()?;
    if !hex(oid, 40) || !hex(tree, 40) {
        return Err(Error::Data);
    }
    let data = api.get(&format!("/repos/{name}/git/trees/{tree}?recursive=1"))?;
    if data["sha"].s()? != tree {
        return Err(Error::Conflict);
    }
    let mut entries = vec![];
    for v in data["tree"].list()? {
        if v["type"].s()? == "tree" {
            continue;
        }
        let file = matches!(v["mode"].s()?, "100644" | "100755") && v["type"].s()? == "blob";
        entries.push(Entry {
            path: v["path"].s()?.into(),
            sha: v["sha"].s()?.into(),
            size: if file { v["size"].num()? } else { 0 },
            file,
        })
    }
    Scan {
        cfg,
        stop: &stop,
        start,
        label: name,
        oid,
        truncated: data["truncated"].flag()?,
    }
    .inspect(r, entries, |sha| {
        if api.requests - before >= cfg.requests as usize {
            return Err(Error::Other("Request budget reached."));
        }
        if !hex(sha, 40) {
            return Err(Error::Data);
        }
        let v = api.get(&format!("/repos/{name}/git/blobs/{sha}"))?;
        if v["sha"].s()? != sha {
            return Err(Error::Conflict);
        }
        decode(&v)
    })
}
struct Scan<'a> {
    cfg: &'a Config,
    stop: &'a Stop,
    start: Instant,
    label: &'a str,
    oid: &'a str,
    truncated: bool,
}
impl Scan<'_> {
    fn inspect(
        &self,
        r: &mut Report,
        mut entries: Vec<Entry>,
        mut load: impl FnMut(&str) -> Result<Vec<u8>>,
    ) -> Result<()> {
        entries.sort_by_cached_key(|e| !sensitive(&e.path));
        let mut bytes = 0;
        let mut inspected = 0usize;
        let mut excluded = 0usize;
        let mut binary = 0usize;
        let mut large = 0usize;
        let mut unavailable = 0usize;
        let mut limited = 0usize;
        let mut suppressed = 0usize;
        let mut findings = 0usize;
        let total = entries.len();
        let cfg = self.cfg;
        let nonce = OffsetDateTime::now_utc().unix_timestamp_nanos();
        for (i, e) in entries.iter().enumerate() {
            self.stop.advance(i + 1, total);
            if check(self.stop).is_err()
                || self.start.elapsed().as_secs() >= cfg.seconds
                || findings >= 1000
            {
                limited += total - i;
                break;
            }
            if !e.file || !valid(&e.path) {
                excluded += 1;
                continue;
            }
            let mut report = |rule: &str, line: Option<usize>| {
                if cfg
                    .ignore
                    .iter()
                    .any(|j| j["rule"].text() == rule && j["path"].text() == e.path)
                {
                    suppressed += 1;
                    return;
                }
                findings += 1;
                r.items.push(obj!(
                    "repo" => self.label,
                    "path" => protect(&e.path),
                    "line" => line,
                    "id" => format!("{nonce:x}-{findings:x}"),
                    "severity" => if line.is_some(){"error"}else{"warning"},
                    "rule" => rule,
                    "status" => "candidate",
                    "evidence" => if line.is_some(){"Possible credential. Revoke if genuine, remove it and review history."}else{"Sensitive filename. Verify its contents privately."}))
            };
            if sensitive(&e.path) {
                report("sensitive-path", None)
            }
            if e.size > 1 << 20 {
                large += 1;
                continue;
            }
            if e.size > cfg.bytes.saturating_sub(bytes)
                || (inspected + binary + unavailable) as u64 >= cfg.files
            {
                limited += 1;
                continue;
            }
            bytes += e.size;
            let content = match load(&e.sha) {
                Ok(v) if v.len() as u64 == e.size => v,
                Ok(_) => {
                    unavailable += 1;
                    continue;
                }
                Err(err) => {
                    unavailable += 1;
                    r.fail(self.label, &err);
                    if matches!(
                        err,
                        Error::Rate(_)
                            | Error::Cancel
                            | Error::Auth
                            | Error::Denied
                            | Error::Other(_)
                            | Error::Network
                    ) {
                        limited += total - i - 1;
                        break;
                    }
                    continue;
                }
            };
            let Ok(text) = std::str::from_utf8(&content) else {
                binary += 1;
                continue;
            };
            if text.contains('\0') {
                binary += 1;
                continue;
            }
            inspected += 1;
            for (n, line) in text.lines().enumerate() {
                if let Some(rule) = detect(line) {
                    report(rule, Some(n + 1));
                    break;
                }
            }
        }
        let partial = self.truncated || excluded + binary + large + unavailable + limited > 0;
        if partial {
            r.code = 3
        }
        r.items.push(obj!(
            "repo" => self.label,
            "commit" => self.oid,
            "status" => if partial{"partial"}else{"inspected"},
            "files" => total,
            "inspected" => inspected,
            "bytes" => bytes,
            "symlinks_submodules_or_invalid" => excluded,
            "binary" => binary,
            "oversize" => large,
            "unavailable" => unavailable,
            "limited" => limited,
            "truncated" => self.truncated,
            "suppressed" => suppressed,
            "candidates" => findings));
        r.note = "Current commit only. First matching line per file. Review candidates privately."
            .into();
        Ok(())
    }
}

#[test]
fn cached_org_repository_scan_verifies_permission_and_identity() {
    struct Fixture {
        id: u64,
        push: bool,
    }
    impl api::Transport for Fixture {
        fn send(
            &mut self,
            method: &str,
            path: &str,
            _: Option<&J>,
            _: Option<&str>,
            _: Instant,
        ) -> Result<api::Reply> {
            assert_eq!(method, "GET");
            Ok(match path {
                "/user" => obj!("id" => 1u64, "login" => "fixture"),
                "/repos/org/example" => obj!(
                    "full_name" => "org/example", "visibility" => "public",
                    "id" => self.id, "owner" => obj!("id" => 2u64),
                    "fork" => false, "archived" => false, "default_branch" => "main",
                    "permissions" => obj!("push" => self.push),
                ),
                "/repos/org/example/commits/main" => obj!(
                    "sha" => "a".repeat(40),
                    "commit" => obj!("tree" => obj!("sha" => "b".repeat(40))),
                ),
                tree if tree
                    == format!(
                        "/repos/org/example/git/trees/{}?recursive=1",
                        "b".repeat(40)
                    ) =>
                {
                    obj!("sha" => "b".repeat(40), "truncated" => false, "tree" => Vec::<J>::new())
                }
                _ => return Err(Error::Missing),
            }
            .into())
        }
    }

    let missing = std::env::temp_dir().join(format!(
        "reporapi-scan-test-{}",
        OffsetDateTime::now_utc().unix_timestamp_nanos()
    ));
    let config = Config::read(&missing).unwrap();
    let scope = Scope {
        owner: Some("org".into()),
        ..Scope::default()
    };
    let cached = obj!(
        "repo" => "org/example", "owner_id" => 2u64, "id" => 3u64,
        "visibility" => "public", "fork" => false, "archived" => false,
        "default_branch" => "main",
    );
    let mut report = Report::new(J::Null);
    let connect =
        |id, push| Api::connect(Box::new(Fixture { id, push }), "test", Stop::default()).unwrap();
    assert!(matches!(
        remote(&mut connect(4, true), &scope, &mut report, &cached, &config),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        remote(
            &mut connect(3, false),
            &scope,
            &mut report,
            &cached,
            &config
        ),
        Err(Error::Denied)
    ));
    let mut api = connect(3, true);
    remote(&mut api, &scope, &mut report, &cached, &config).unwrap();
    assert_eq!(api.requests, 4);
    assert_eq!(report.items[0]["status"], J::from("inspected"));
}
