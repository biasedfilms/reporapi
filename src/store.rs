use crate::*;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    sync::atomic::AtomicU64,
};
pub fn root() -> Result<PathBuf> {
    let var = |k| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(target_os = "macos")]
    let base = var("HOME").map(|p| p.join("Library/Application Support"));
    #[cfg(windows)]
    let base = var("LOCALAPPDATA");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|p| p.join(".config")));
    storage_root(&base.ok_or(Error::Other("No platform data directory."))?)
}

fn storage_root(base: &Path) -> Result<PathBuf> {
    let root = base.join("reporapi");
    let legacy = base.join("biasedfilms-repoctl");
    if check_dir(&legacy)? {
        let no_conflict = || {
            ensure(
                !check_dir(&root)?,
                "Both reporapi and biasedfilms-repoctl data directories exist. Back up both and resolve the history conflict before continuing.",
            )
        };
        if let Err(conflict) = no_conflict() {
            // A concurrent migration can finish between checking the two paths.
            return if check_dir(&legacy)? {
                Err(conflict)
            } else {
                Ok(root)
            };
        }
        // The lock travels with the directory. Do not recreate the old root
        // if another process completes migration before we open the lock.
        let _guard = match lock_file(&legacy) {
            Err(Error::File(std::io::ErrorKind::NotFound)) => {
                if !check_dir(&legacy)? && check_dir(&root)? {
                    return Ok(root);
                }
                return Err(Error::File(std::io::ErrorKind::NotFound));
            }
            result => result?,
        };
        no_conflict()?;
        let cache = legacy.join("cache");
        if check_dir(&cache)? {
            let backup = base.join("biasedfilms-repoctl-cache-backup");
            ensure(
                !check_dir(&backup)?,
                "Legacy cache backup already exists. Move it aside before migrating reporapi data.",
            )?;
            fs::rename(cache, backup)?;
            #[cfg(unix)]
            {
                File::open(&legacy)?.sync_all()?;
                File::open(base)?.sync_all()?;
            }
        }
        // Preserve account-specific history in place, including interrupted
        // runs and their replay records. No legacy cache enters the new root.
        fs::rename(legacy, &root)?;
        #[cfg(unix)]
        File::open(base)?.sync_all()?;
    }
    check_dir(&root)?;
    Ok(root)
}
pub fn check_dir(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(Error::Other(
            "Storage path must be a directory without a symlink.",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
pub fn dir(path: &Path) -> Result<()> {
    if check_dir(path)? {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path)?;
    if !path.symlink_metadata()?.is_dir() {
        return Err(Error::Data);
    }
    Ok(())
}
pub fn read(p: &Path, max: u64) -> Result<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(p)?;
    let meta = file.metadata()?;
    ensure(
        meta.is_file() && meta.len() <= max,
        "Use a regular file within the size limit.",
    )?;
    let mut s = String::new();
    file.take(max + 1).read_to_string(&mut s)?;
    if s.len() as u64 > max {
        return Err(Error::Data);
    }
    Ok(s)
}
pub fn load(p: &Path, max: u64) -> Result<J> {
    J::parse(&read(p, max)?)
}
pub fn lock(p: &Path) -> Result<File> {
    dir(p)?;
    lock_file(p)
}

fn lock_file(p: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    options
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(0x00200000);
    let path = p.join("lock");
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_file() => return Err(Error::Data),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let f = options.open(path)?;
    if !f.metadata()?.is_file() {
        return Err(Error::Data);
    }
    f.try_lock()
        .map_err(|_| Error::Other("Another operation is active. Try again shortly."))?;
    Ok(f)
}
pub fn save(path: &Path, data: &str, replace: bool) -> Result<()> {
    static N: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or(Error::Data)?;
    let tmp = parent.join(format!(
        ".reporapi-{}-{}-{}",
        std::process::id(),
        now(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(data.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if replace {
            fs::rename(&tmp, path)?
        } else {
            fs::hard_link(&tmp, path)?
        }
        #[cfg(unix)]
        File::open(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?
        .sync_all()?;
        Ok(())
    })();
    let _ = fs::remove_file(tmp);
    result
}
#[derive(Clone)]
pub struct Config {
    pub days: u64,
    pub files: u64,
    pub bytes: u64,
    pub seconds: u64,
    pub requests: u64,
    pub disabled: Vec<J>,
    pub ignore: Vec<J>,
}
impl Config {
    pub fn read(path: &Path) -> Result<Self> {
        let p = path.join("config.json");
        let j = if p.try_exists()? {
            load(&p, 65536)?
        } else {
            obj!("schema" => 1u64)
        };
        Self::parse(&j)
            .map_err(|_| Error::Other("Invalid config.json. Check the schema or move it aside."))
    }
    fn parse(j: &J) -> Result<Self> {
        let m = j.map()?;
        if j["schema"].num()? != 1
            || m.keys().any(|k| {
                ![
                    "schema",
                    "inactive_days",
                    "files",
                    "bytes",
                    "seconds",
                    "requests",
                    "disabled",
                    "suppress",
                ]
                .contains(&k.as_str())
            })
        {
            return Err(Error::Data);
        }
        let limit = |k: &str, max: u64| -> Result<u64> {
            let v = if m.contains_key(k) { j[k].num()? } else { max };
            if v == 0 || v > max {
                return Err(Error::Data);
            }
            Ok(v)
        };
        let list = |k: &str| -> Result<Vec<J>> {
            if m.contains_key(k) {
                Ok(j[k].list()?.to_vec())
            } else {
                Ok(vec![])
            }
        };
        let ignore = list("suppress")?;
        for v in &ignore {
            v.keys(&["rule", "path", "reason"])?;
            for k in ["rule", "path", "reason"] {
                if v[k].s()?.trim().is_empty() {
                    return Err(Error::Data);
                }
            }
        }
        let disabled = list("disabled")?;
        for v in &disabled {
            if !matches!(
                v.s()?,
                "topics"
                    | "description"
                    | "license"
                    | "default_branch"
                    | "inactivity"
                    | "homepage"
                    | "readme"
            ) {
                return Err(Error::Data);
            }
        }
        Ok(Self {
            days: if m.contains_key("inactive_days") {
                limit("inactive_days", 36500)?
            } else {
                180
            },
            files: limit("files", 500)?,
            bytes: limit("bytes", 25 << 20)?,
            seconds: limit("seconds", 120)?,
            requests: limit("requests", 502)?,
            disabled,
            ignore,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_bounds_and_suppressions() {
        for bad in [
            obj!("schema" => 2u64),
            obj!("schema" => 1u64,"files" => 501u64),
            obj!("schema" => 1u64,"disabled" => vec!["misspelled"]),
            obj!("schema" => 1u64,"suppress" => vec![obj!("path" => "x","rule" => "sensitive-path","reason" => "")]),
        ] {
            assert!(Config::parse(&bad).is_err())
        }
        let config =
            Config::parse(&obj!("schema" => 1u64,"files" => 3u64,"inactive_days" => 27u64))
                .unwrap();
        assert_eq!((config.files, config.days), (3, 27));
    }
    #[test]
    fn exclusive_files_and_lock() {
        let root = std::env::temp_dir().join(format!(
            "reporapi-storage-{}",
            OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        let guard = lock(&root).unwrap();
        assert!(lock(&root).is_err());
        let path = root.join("snapshot");
        save(&path, "original", false).unwrap();
        assert!(save(&path, "other", false).is_err());
        assert_eq!(read(&path, 30).unwrap(), "original");
        assert!(read(&path, 3).is_err());
        assert!(load(&path, 30).is_err());
        drop(guard);
        fs::remove_dir_all(root).unwrap();
    }
}
