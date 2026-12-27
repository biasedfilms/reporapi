use crate::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::mpsc::{RecvTimeoutError, sync_channel},
    time::Instant,
};

pub fn command(name: &str) -> Command {
    let mut c = Command::new(name);
    c.env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_ENTERPRISE_TOKEN")
        .env_remove("GITHUB_ENTERPRISE_TOKEN")
        .env_remove("GH_DEBUG")
        .stderr(Stdio::null());
    c
}

fn stop_child(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(id) = i32::try_from(child.id()) {
        use nix::{
            sys::signal::{Signal, killpg},
            unistd::Pid,
        };
        let _ = killpg(Pid::from_raw(id), Signal::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn run(c: &mut Command, max: usize, stop: &Stop, deadline: Instant) -> Result<Vec<u8>> {
    check(stop)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
    let Some(output) = child.stdout.take() else {
        stop_child(&mut child);
        return Err(Error::Data);
    };
    let (send, recv) = sync_channel(1);
    if let Err(e) = std::thread::Builder::new().spawn(move || {
        let mut data = Vec::new();
        let result = output
            .take(max as u64 + 1)
            .read_to_end(&mut data)
            .map(|_| data);
        let _ = send.send(result);
    }) {
        stop_child(&mut child);
        return Err(e.into());
    }
    let mut waited = false;
    let result = (|| {
        let mut output = None;
        loop {
            check(stop)?;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Other(
                    "Local command timed out. Check executable health and retry.",
                ));
            }
            if output.is_none() {
                match recv.recv_timeout(left.min(Duration::from_millis(20))) {
                    Ok(data) => {
                        let data = data?;
                        if data.len() > max {
                            return Err(Error::Data);
                        }
                        output = Some(data);
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return Err(Error::Data),
                }
            }
            if let Some(status) = child.try_wait()? {
                waited = true;
                return if status.success() {
                    output.ok_or(Error::Data)
                } else {
                    Err(Error::Data)
                };
            }
            std::thread::sleep(left.min(Duration::from_millis(2)));
        }
    })();
    if result.is_err() && !waited {
        stop_child(&mut child);
    }
    result
}

pub fn hash(data: &[u8]) -> Result<String> {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(data) {
        write!(hex, "{byte:02x}").map_err(|_| Error::Data)?;
    }
    Ok(hex)
}

pub fn web_url(s: &str) -> bool {
    (s.starts_with("https://") || s.starts_with("http://"))
        && !s.contains(char::is_whitespace)
        && !s.contains(['\\', '<', '>', '"'])
        && url::Url::parse(s).is_ok_and(|url| {
            url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && !s.split_once("://").is_some_and(|(_, rest)| {
                    rest.split(['/', '?', '#'])
                        .next()
                        .is_some_and(|host| host.contains('@'))
                })
        })
}
pub fn hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())
}
pub fn name(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.len() <= 100
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
}
pub fn repo(s: &str) -> bool {
    s.split_once('/').is_some_and(|(a, b)| name(a) && name(b))
}
pub fn clean(s: &str) -> String {
    s.chars().map(|c|{if c.is_control()||matches!(c,'\u{61c}'|'\u{200e}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'){' '}else{c}}).collect()
}
pub fn protect(s: &str) -> String {
    if risky(s) {
        return "[redacted]".into();
    }
    clean(s)
}
pub fn risky(s: &str) -> bool {
    s.lines().any(|l| detect(l).is_some())
}
pub fn detect(line: &str) -> Option<&'static str> {
    let mut normalized = clean(line);
    normalized.make_ascii_lowercase();
    let l = normalized.as_str();
    if l.contains("-----begin ") && l.contains("private key-----") {
        return Some("private-key");
    }
    const PROVIDERS: &str = "ghp_ gho_ ghs_ ghu_ ghr_ github_pat_ akia asia sk_live_ sk-proj- xoxb- xoxp- aiza glpat- eyj";
    if PROVIDERS.split_ascii_whitespace().any(|p| {
        l.match_indices(p).any(|(i, _)| {
            l[i + p.len()..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || b"_-.=".contains(b))
                .take(16)
                .count()
                >= 16
        })
    }) {
        return Some("provider-token");
    }
    let words = l.split_ascii_whitespace();
    if words.clone().zip(words.skip(1)).any(|(scheme, value)| {
        matches!(scheme, "bearer" | "basic")
            && possible_value(value)
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._+/=".contains(&b))
    }) || l.split("://").skip(1).any(|v| {
        v.split(['/', '?', '#', ' '])
            .next()
            .is_some_and(|h| h.contains('@'))
    }) {
        return Some("authorization");
    }
    for (i, _) in l.match_indices(['=', ':']) {
        let prefix = &l[l.ceil_char_boundary(i.saturating_sub(80))..i];
        let key = prefix
            .trim_end_matches([' ', '\'', '"'])
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'))
            .next()
            .unwrap_or("");
        if ![
            "token",
            "secret",
            "password",
            "passwd",
            "api_key",
            "api-key",
            "apikey",
            "access_key",
            "private_key",
            "credential",
        ]
        .iter()
        .any(|k| {
            key == *k
                || key
                    .strip_suffix(k)
                    .is_some_and(|prefix| prefix.ends_with(['_', '-']))
        }) {
            continue;
        }
        let tail = &l[i + 1..];
        let val = tail[..tail.floor_char_boundary(tail.len().min(4096))]
            .trim_start_matches([' ', '\'', '"'])
            .split([' ', '\'', '"', ',', ';'])
            .next()
            .unwrap_or("");
        if possible_value(val) {
            let mut counts = [0u32; 256];
            for b in val.bytes() {
                counts[b as usize] += 1
            }
            let entropy = counts
                .iter()
                .filter(|&&n| n > 0)
                .map(|&n| {
                    let p = n as f64 / val.len() as f64;
                    -p * p.log2()
                })
                .sum::<f64>();
            return Some(if val.len() >= 24 && entropy > 3.5 {
                "high-entropy"
            } else {
                "credential-assignment"
            });
        }
    }
    None
}

fn possible_value(value: &str) -> bool {
    value.len() >= 6
        && !value.starts_with(['$', '<', '*'])
        && !matches!(
            value,
            "example"
                | "placeholder"
                | "changeme"
                | "change_me"
                | "replace_me"
                | "redacted"
                | "[redacted]"
                | "your_token_here"
                | "your_password_here"
        )
}
pub fn sanitize(v: &J) -> J {
    match v {
        J::Str(s) => protect(s).into(),
        J::List(a) => a.iter().map(sanitize).collect::<Vec<_>>().into(),
        J::Obj(m) => J::Obj(m.iter().map(|(k, v)| (protect(k), sanitize(v))).collect()),
        _ => v.clone(),
    }
}
pub fn plain(s: &str) -> Result<()> {
    ensure(
        !risky(s) && clean(s) == s,
        "Remove sensitive values or control characters first.",
    )
}
pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
pub fn base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}
pub fn decode(v: &J) -> Result<Vec<u8>> {
    if v["encoding"].s()? != "base64" || v["size"].num()? > 1 << 20 {
        return Err(Error::Data);
    }
    let encoded = v["content"].s()?;
    if encoded.len() > 2 << 20 {
        return Err(Error::Data);
    }
    let out = STANDARD
        .decode(encoded.replace(['\r', '\n'], ""))
        .map_err(|_| Error::Data)?;
    if out.len() as u64 != v["size"].num()? {
        return Err(Error::Data);
    }
    Ok(out)
}
#[test]
fn codecs() {
    assert_eq!(
        hash(b"abc").unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    for n in 0..256 {
        let bytes = (0..n).map(|x| x as u8).collect::<Vec<_>>();
        assert_eq!(
            decode(
                &obj!("content" => base64(&bytes), "encoding" => "base64", "size" => bytes.len())
            )
            .unwrap(),
            bytes
        )
    }
}

#[test]
fn homepage_urls() {
    for url in [
        "https://example.org",
        "https://example.org:8443/app",
        "http://[::1]/",
    ] {
        assert!(web_url(url));
    }
    for url in [
        "https://user:secret@example.org",
        "https://@example.org",
        "https://example.org\\path",
        "https://example.org:99999",
        "file:///etc/config",
        "https://example.org/a b",
    ] {
        assert!(!web_url(url));
    }
}

#[cfg(unix)]
#[test]
fn command_deadline_and_output_limit() {
    let stop = Stop::default();
    let start = Instant::now();
    let result = run(
        command("/bin/sh").args(["-c", "sleep 20 & wait"]),
        1024,
        &stop,
        start + Duration::from_millis(80),
    );
    assert!(matches!(result, Err(Error::Other(_))));
    assert!(start.elapsed() < Duration::from_secs(3));
    let result = run(
        command("/bin/sh").args(["-c", "printf abcd"]),
        2,
        &stop,
        Instant::now() + Duration::from_secs(1),
    );
    assert!(matches!(result, Err(Error::Data)));
    stop.store(true, Ordering::Relaxed);
    let result = run(
        command("/bin/sh").args(["-c", "exit 3"]),
        1024,
        &stop,
        Instant::now() + Duration::from_secs(1),
    );
    assert!(matches!(result, Err(Error::Cancel)));
}
#[test]
fn unsafe_text() {
    assert_eq!(protect("\x1b]52;x\u{202e}"), " ]52;x ");
    assert!(risky(&format!("ghp_{}", "Z".repeat(30))));
    assert!(!risky("TOKEN=\u{24}{ENV_VAR}"));
    assert!(risky(&format!("{}password=synthetic", "你好".repeat(40))));
    assert!(risky(r#"{"API_TOKEN": "synthetic"}"#));
    assert!(risky("Authorization: Bearer synthetic"));
    assert!(!risky("some token documentation: example continuation"));
    assert!(!risky("GITHUB_TOKEN=replace_me"));
    assert!(risky(&format!(
        "{}\npassword=synthetic",
        "🧪".repeat(250_000)
    )));
}
