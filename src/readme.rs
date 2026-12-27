use crate::{security::*, *};
pub struct Doc {
    pub path: String,
    pub sha: String,
    pub body: String,
}
fn allowed(path: &str) -> bool {
    let file = path
        .strip_prefix(".github/")
        .or_else(|| path.strip_prefix("docs/"))
        .unwrap_or(path);
    matches!(
        file.to_ascii_lowercase().as_str(),
        "readme"
            | "readme.md"
            | "readme.markdown"
            | "readme.rst"
            | "readme.txt"
            | "readme.adoc"
            | "readme.org"
    )
}
pub fn fetch(api: &mut Api, repo: &str, branch: &str) -> Result<Doc> {
    let j = api.get(&format!("/repos/{repo}/readme?ref={}", encode(branch)))?;
    if j["type"].s()? != "file" || !allowed(j["path"].s()?) || !hex(j["sha"].s()?, 40) {
        return Err(Error::Data);
    }
    let body = String::from_utf8(decode(&j)?).map_err(|_| Error::Other("README is not UTF-8."))?;
    api.check_sensitive_text(&body)?;
    Ok(Doc {
        path: j["path"].s()?.into(),
        sha: j["sha"].s()?.into(),
        body,
    })
}
pub fn safe(body: &str) -> Result<String> {
    ensure(
        !risky(body) && !body.contains('\0'),
        "README may contain credentials or binary data. Inspect it privately.",
    )?;
    Ok(body.split('\n').map(clean).collect::<Vec<_>>().join("\n"))
}
fn validate(d: &J, legacy: bool) -> Result<()> {
    if legacy {
        d.keys(&["path", "branch", "message", "file", "sha256"])?;
        let file = d["file"].s()?;
        plain(file)?;
        ensure(
            file.len() <= 4096 && Path::new(file).is_absolute(),
            "Invalid legacy README source.",
        )?;
    } else {
        d.keys(&["path", "branch", "message", "sha256"])?;
    }
    let message = d["message"].s()?;
    plain(message)?;
    branch(d["branch"].s()?)?;
    ensure(
        allowed(d["path"].s()?)
            && hex(d["sha256"].s()?, 64)
            && !message.trim().is_empty()
            && message.len() <= 256,
        "Invalid README filename, message or source digest.",
    )
}

pub fn branch(branch: &str) -> Result<()> {
    plain(branch)?;
    ensure(
        !branch.is_empty()
            && branch.len() <= 255
            && !branch.starts_with('-')
            && !branch.ends_with('.')
            && !branch.contains("..")
            && !branch.contains("@{")
            && !branch.contains([' ', ':', '?', '*', '[', '\\', '^', '~'])
            && branch != "@"
            && branch
                .split('/')
                .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock")),
        "Use a valid Git branch name.",
    )
}

fn source(api: &Api, d: &J, path: &Path) -> Result<String> {
    let s = store::read(path, 1 << 20).map_err(|_| {
        Error::Other("Read the explicitly selected UTF-8 README source file again.")
    })?;
    api.check_sensitive_text(&s)?;
    safe(&s)?;
    if hash(s.as_bytes())? != d["sha256"].s()? {
        return Err(Error::Conflict);
    }
    Ok(s)
}
fn current(api: &mut Api, repo: &str, branch: &str, create: bool) -> Result<Option<Doc>> {
    // Verify a real branch before interpreting an unavailable README.
    let v = api.get(&format!("/repos/{repo}/branches/{}", encode(branch)))?;
    if v["name"].s()? != branch {
        return Err(Error::Conflict);
    }
    match fetch(api, repo, branch) {
        Ok(_) if create => Err(Error::Conflict),
        Ok(d) => Ok(Some(d)),
        Err(Error::Missing) if create => Ok(None),
        Err(e) => Err(e),
    }
}
pub fn prepare(api: &mut Api, r: &J, cmd: &Readme) -> Result<(J, J)> {
    let Readme::Update {
        file,
        message,
        branch,
        path,
        create,
        ..
    } = cmd
    else {
        return Err(Error::Data);
    };
    let branch = branch.as_deref().unwrap_or(r["default_branch"].s()?);
    let s = store::read(file, 1 << 20)?;
    api.check_sensitive_text(&s)?;
    api.check_sensitive_text(message)?;
    safe(&s)?;
    self::branch(branch)?;
    let doc = current(api, r["repo"].s()?, branch, *create)?;
    let dest = doc
        .as_ref()
        .map(|d| d.path.as_str())
        .or(path.as_deref())
        .ok_or(Error::Data)?;
    let after = obj!(
        "branch" => branch,
        "path" => dest,
        "message" => message.as_str(),
        "sha256" => hash(s.as_bytes())?);
    validate(&after, false)?;
    if let Some(d) = &doc {
        safe(&d.body)?;
        if d.body == s {
            return Ok((J::Null, J::Null));
        }
    }
    Ok((J::from(doc.map(|d| d.sha)), after))
}
pub fn verify_online(api: &mut Api, a: &J) -> Result<Option<Doc>> {
    let d = &a["after"];
    let old = current(
        api,
        a["repo"].s()?,
        d["branch"].s()?,
        a["before"] == J::Null,
    )?;
    if let Some(doc) = &old
        && (doc.sha != a["before"].s()? || doc.path != d["path"].s()?)
    {
        return Err(Error::Conflict);
    }
    Ok(old)
}

pub fn verify(api: &mut Api, a: &J, path: &Path) -> Result<(String, String)> {
    let new = source(api, &a["after"], path)?;
    let old = verify_online(api, a)?;
    if let Some(doc) = old {
        if doc.body == new {
            return Err(Error::Conflict);
        }
        safe(&doc.body)?;
        Ok((doc.body, new))
    } else {
        Ok((String::new(), new))
    }
}
pub fn shape(a: &J, legacy: bool) -> Result<()> {
    if a["before"] != J::Null && !hex(a["before"].s()?, 40) {
        return Err(Error::Data);
    }
    validate(&a["after"], legacy)
}
pub fn diff(old: &str, new: &str, path: &str) -> Result<String> {
    safe(old)?;
    safe(new)?;
    // Trim the common edges and keep three context lines on each side.
    let before = old.split_inclusive('\n').collect::<Vec<_>>();
    let after = new.split_inclusive('\n').collect::<Vec<_>>();
    let common = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let tail = before[common..]
        .iter()
        .rev()
        .zip(after[common..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let start = common.saturating_sub(3);
    let range = |n: usize| {
        let count = n - start - tail.saturating_sub(3);
        format!("{},{}", if count == 0 { 0 } else { start + 1 }, count)
    };
    let mut out = format!(
        "--- a/{path}\n+++ b/{path}\n@@ -{} +{} @@\n",
        range(before.len()),
        range(after.len())
    );
    for (tag, lines) in [
        (' ', &before[start..common]),
        ('-', &before[common..before.len() - tail]),
        ('+', &after[common..after.len() - tail]),
        (
            ' ',
            &after[after.len() - tail..after.len() - tail.saturating_sub(3)],
        ),
    ] {
        for line in lines {
            out.push(tag);
            for c in line.trim_end_matches('\n').chars() {
                if c.is_control()
                    || matches!(c,'\u{61c}'|'\u{200e}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')
                {
                    out.extend(c.escape_default());
                } else {
                    out.push(c)
                }
            }
            out.push('\n');
            if !line.ends_with('\n') {
                out += "\\ No newline at end of file\n"
            }
        }
    }
    Ok(out)
}
#[test]
fn paths() {
    for s in ["README.md", ".github/ReadMe.rst", "docs/README"] {
        assert!(allowed(s))
    }
    for s in [
        "../README.md",
        "README.md/x",
        ".github/workflows/README.md",
        "docs//README.md",
    ] {
        assert!(!allowed(s))
    }
    assert!(safe("a\0b").is_err());
    assert!(diff("a\n", "b\n", "README").unwrap().ends_with("-a\n+b\n"))
}

#[test]
fn credential_guard_applies_to_decoded_content_and_plan_fields() {
    use std::time::Instant;

    const OPAQUE: &str = "fixture-opaque-credential";

    struct Fixture;
    impl api::Transport for Fixture {
        fn contains_credential(&self, text: &str) -> bool {
            text.contains(OPAQUE)
        }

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
                "/repos/fixture/project/readme?ref=main" => obj!(
                    "type" => "file",
                    "path" => "README.md",
                    "sha" => "a".repeat(40),
                    "encoding" => "base64",
                    "size" => OPAQUE.len(),
                    "content" => base64(OPAQUE.as_bytes()),
                ),
                _ => return Err(Error::Missing),
            }
            .into())
        }
    }

    assert!(safe(OPAQUE).is_ok());
    let mut api = Api::connect(Box::new(Fixture), "test", Stop::default()).unwrap();
    assert!(matches!(
        fetch(&mut api, "fixture/project", "main"),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        api.check_sensitive_data(&obj!("after" => obj!("description" => OPAQUE))),
        Err(Error::Invalid(_))
    ));
}
