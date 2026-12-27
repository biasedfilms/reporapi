use crate::{security::*, *};
use reqwest::{
    Client, Method, StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use std::time::{Instant, SystemTime};
use url::Url;

pub const HOST: &str = "api.github.com";
const MAX_BODY: usize = 16 << 20;
const DEADLINE: Duration = Duration::from_secs(20);
const CANCEL_POLL: Duration = Duration::from_millis(20);

pub struct Reply {
    pub value: J,
    pub next: bool,
    pub etag: Option<String>,
    pub cached: bool,
    pub pause: u64,
}
impl From<J> for Reply {
    fn from(value: J) -> Self {
        Self {
            value,
            next: false,
            etag: None,
            cached: false,
            pause: 0,
        }
    }
}
pub trait Transport: Send {
    fn contains_credential(&self, _: &str) -> bool {
        false
    }

    fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&J>,
        etag: Option<&str>,
        deadline: Instant,
    ) -> Result<Reply>;
}

pub fn login() -> Result<()> {
    eprintln!(
        "GitHub CLI may store credentials in plain text if the system keychain is unavailable. Cancel and use GH_TOKEN if needed."
    );
    if !command("gh")
        .args(["auth", "login", "--hostname", "github.com"])
        .stderr(std::process::Stdio::inherit())
        .status()
        .is_ok_and(|s| s.success())
    {
        return Err(Error::Auth);
    }
    Ok(())
}

fn credential(
    get: impl Fn(&str) -> Option<String>,
    helper: impl FnOnce() -> Option<String>,
) -> Result<(String, &'static str)> {
    for k in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Some(s) = get(k).filter(|s| !s.is_empty()) {
            return Ok((s, k));
        }
    }
    helper()
        .filter(|s| !s.is_empty())
        .map(|s| (s, "gh"))
        .ok_or(Error::Auth)
}

fn find_credential(stop: &Stop) -> Result<(String, &'static str)> {
    check(stop)?;
    let auth = credential(
        |k| match std::env::var(k) {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotUnicode(_)) => Some("\0".into()),
            Err(std::env::VarError::NotPresent) => None,
        },
        || {
            String::from_utf8(
                run(
                    command("gh").args(["auth", "token", "--hostname", "github.com"]),
                    4096,
                    stop,
                    Instant::now() + Duration::from_secs(5),
                )
                .ok()?,
            )
            .ok()
            .map(|s| s.trim().to_owned())
        },
    );
    check(stop)?;
    let (token, source) = auth?;
    if token.len() > 4096
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
    {
        return Err(Error::Auth);
    }
    Ok((token, source))
}

pub fn credential_source(stop: &Stop) -> Result<&'static str> {
    Ok(find_credential(stop)?.1)
}

fn parse(code: StatusCode, headers: &HeaderMap, body: &str) -> Result<Reply> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let limited = header("x-ratelimit-remaining") == Some("0");
    let wait = header("retry-after")
        .and_then(|s| {
            s.parse::<u64>().ok().or_else(|| {
                httpdate::parse_http_date(s).ok().map(|time| {
                    time.duration_since(SystemTime::now())
                        .map_or(1, |duration| duration.as_secs().saturating_add(1))
                })
            })
        })
        .or_else(|| {
            if limited {
                header("x-ratelimit-reset")
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|v| v.saturating_sub(now()))
            } else {
                None
            }
        })
        .unwrap_or(60)
        .max(1);
    match code.as_u16() {
        200 | 201 | 204 | 304 => {}
        400 | 422 => return Err(Error::Rejected),
        401 => return Err(Error::Auth),
        403 | 429
            if code == StatusCode::TOO_MANY_REQUESTS
                || limited
                || header("retry-after").is_some()
                || body.to_ascii_lowercase().contains("rate limit") =>
        {
            return Err(Error::Rate(wait));
        }
        403 => return Err(Error::Denied),
        404 => return Err(Error::Missing),
        409 => return Err(Error::Conflict),
        500..=599 => return Err(Error::Network),
        _ => {
            return Err(Error::Other(
                "Unexpected GitHub response. Check the repository name and GitHub status.",
            ));
        }
    }
    // Pagination requests are independently constructed from the original scope.
    let next = headers
        .get_all(header::LINK)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| {
            v.split([',', ';'])
                .any(|part| part.trim().eq_ignore_ascii_case("rel=\"next\""))
        });
    Ok(Reply {
        value: if matches!(code.as_u16(), 204 | 304) {
            J::Null
        } else {
            J::parse(body)?
        },
        cached: code == StatusCode::NOT_MODIFIED,
        next,
        etag: header("etag").filter(|v| valid_etag(v)).map(str::to_owned),
        pause: if limited { wait } else { 0 },
    })
}

fn valid_etag(value: &str) -> bool {
    let tag = value.strip_prefix("W/").unwrap_or(value);
    value.len() <= 255
        && tag
            .strip_prefix('"')
            .and_then(|tag| tag.strip_suffix('"'))
            .is_some_and(|tag| tag.bytes().all(|b| b == 0x21 || (0x23..=0x7e).contains(&b)))
}

fn contains_credential(value: &J, matches: &impl Fn(&str) -> bool) -> bool {
    match value {
        J::Str(value) => matches(value),
        J::List(values) => values
            .iter()
            .any(|value| contains_credential(value, matches)),
        J::Obj(values) => values
            .iter()
            .any(|(key, value)| matches(key) || contains_credential(value, matches)),
        _ => false,
    }
}

fn matches_environment_credential(matches: impl Fn(&str) -> bool) -> bool {
    ["GH_TOKEN", "GITHUB_TOKEN"]
        .into_iter()
        .any(|name| std::env::var(name).is_ok_and(|token| !token.is_empty() && matches(&token)))
}

pub fn check_environment_credentials(value: &J) -> Result<()> {
    ensure(
        !matches_environment_credential(|token| {
            contains_credential(value, &|text| text.contains(token))
        }),
        "The data contains a configured credential.",
    )
}

struct Native {
    client: Client,
    runtime: Option<tokio::runtime::Runtime>,
    base: Url,
    token: Option<String>,
    stop: Stop,
}
impl Native {
    fn new(token: Option<String>, stop: Stop) -> Result<Self> {
        let endpoint = format!("https://{HOST}/");
        #[cfg(all(reporapi_fixture, debug_assertions))]
        let endpoint = match std::env::var("REPORAPI_FIXTURE_PORT") {
            Ok(port) => format!(
                "http://127.0.0.1:{}/",
                port.parse::<u16>().map_err(|_| Error::Data)?
            ),
            Err(_) => endpoint,
        };
        let base = Url::parse(&endpoint).map_err(|_| Error::Data)?;
        let client = Client::builder()
            .https_only(base.scheme() == "https")
            .tls_sslkeylogfile(false)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(6))
            .timeout(DEADLINE)
            .default_headers(HeaderMap::from_iter([
                (
                    header::ACCEPT,
                    HeaderValue::from_static("application/vnd.github+json"),
                ),
                (
                    header::HeaderName::from_static("x-github-api-version"),
                    HeaderValue::from_static("2026-03-10"),
                ),
            ]))
            .user_agent(concat!("reporapi/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| Error::Network)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(2)
            .build()?;
        Ok(Self {
            client,
            runtime: Some(runtime),
            base,
            token,
            stop,
        })
    }

    fn url(&self, path: &str) -> Result<Url> {
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.contains(['\\', '#'])
            || !path.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::Data);
        }
        let url = self.base.join(path).map_err(|_| Error::Data)?;
        let raw_path = path.split_once('?').map_or(path, |(path, _)| path);
        if url.path() != raw_path || url.origin() != self.base.origin() {
            return Err(Error::Data);
        }
        Ok(url)
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            // An OS resolver may outlast the request deadline.
            runtime.shutdown_background();
        }
    }
}
impl Transport for Native {
    fn contains_credential(&self, text: &str) -> bool {
        self.token
            .as_ref()
            .is_some_and(|token| text.contains(token))
    }

    fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&J>,
        etag: Option<&str>,
        deadline: Instant,
    ) -> Result<Reply> {
        check(&self.stop)?;
        ensure(
            !self.contains_credential(path),
            "The requested path contains the active GitHub credential.",
        )?;
        let writing = method != "GET";
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| Error::Data)?;
        let mut request = self.client.request(method, self.url(path)?);
        #[cfg(all(reporapi_fixture, debug_assertions))]
        if self.base.scheme() == "http" {
            if let Ok(mode) = std::env::var("CASE") {
                request = request.header("x-reporapi-fixture-case", mode);
            }
        }
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(etag) = etag {
            if !valid_etag(etag) || self.contains_credential(etag) {
                return Err(Error::Invalid("Clear the invalid cache and refresh."));
            }
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        if let Some(body) = body {
            let body = body.to_string();
            if self.contains_credential(&body) {
                return Err(Error::Invalid(
                    "Remove credential values from the proposed change.",
                ));
            }
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body);
        }

        let exchange = async {
            let mut response = request.send().await.map_err(|_| Error::Network)?;
            if response
                .content_length()
                .is_some_and(|n| n > MAX_BODY as u64)
            {
                return Err(Error::Data);
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
                if chunk.len() > MAX_BODY - bytes.len() {
                    return Err(Error::Data);
                }
                bytes.extend_from_slice(&chunk);
            }
            let body = std::str::from_utf8(&bytes).map_err(|_| Error::Data)?;
            if self.contains_credential(body)
                || response.headers().get(header::ETAG).is_some_and(|value| {
                    value
                        .to_str()
                        .is_ok_and(|etag| self.contains_credential(etag))
                })
            {
                return Err(Error::Data);
            }
            let reply = parse(response.status(), response.headers(), body)?;
            if contains_credential(&reply.value, &|text| self.contains_credential(text)) {
                return Err(Error::Data);
            }
            Ok(reply)
        };
        let cancel = async {
            while check(&self.stop).is_ok() {
                tokio::time::sleep(CANCEL_POLL).await;
            }
            // A dropped write request may already have reached GitHub.
            Err(if writing {
                Error::Network
            } else {
                Error::Cancel
            })
        };
        self.runtime.as_ref().ok_or(Error::Data)?.block_on(async {
            tokio::select! {
                result = exchange => result,
                result = cancel => result,
                _ = tokio::time::sleep_until(deadline.into()) => Err(Error::Network),
            }
        })
    }
}

pub fn ping(stop: &Stop) -> Result<()> {
    Native::new(None, stop.clone())?
        .send("GET", "/rate_limit", None, None, Instant::now() + DEADLINE)
        .map(|_| ())
}

pub struct Api {
    transport: Box<dyn Transport>,
    pub user: J,
    pub source: &'static str,
    pub stop: Stop,
    blocked: u64,
    last: Option<Instant>,
    pub requests: usize,
    pub budget: Option<(usize, Instant)>,
}
impl Api {
    pub fn check_sensitive_text(&self, text: &str) -> Result<()> {
        ensure(
            !self.transport.contains_credential(text)
                && !matches_environment_credential(|token| text.contains(token)),
            "The text contains a configured GitHub credential.",
        )
    }

    pub fn check_sensitive_data(&self, value: &J) -> Result<()> {
        check_environment_credentials(value)?;
        ensure(
            !contains_credential(value, &|text| self.transport.contains_credential(text)),
            "The data contains the active GitHub credential.",
        )
    }

    pub fn open(stop: Stop) -> Result<Self> {
        let (token, source) = find_credential(&stop)?;
        Self::connect(
            Box::new(Native::new(Some(token), stop.clone())?),
            source,
            stop,
        )
    }
    pub fn connect(
        transport: Box<dyn Transport>,
        source: &'static str,
        stop: Stop,
    ) -> Result<Self> {
        let mut api = Self {
            transport,
            source,
            user: J::Null,
            stop,
            blocked: 0,
            last: None,
            requests: 0,
            budget: None,
        };
        api.user = api.identity()?;
        Ok(api)
    }
    pub fn identity(&mut self) -> Result<J> {
        let v = self.get("/user")?;
        let login = v["login"].s()?;
        if !name(login) || risky(login) || v["id"].num()? == 0 {
            return Err(Error::Data);
        }
        Ok(obj!("id" => &v["id"], "login" => login))
    }
    pub fn get(&mut self, path: &str) -> Result<J> {
        Ok(self.request("GET", path, None, None)?.value)
    }
    pub fn pace_write(&self) -> Result<()> {
        if let Some(last) = self.last {
            while last.elapsed() < Duration::from_secs(1) {
                check(&self.stop)?;
                std::thread::sleep(Duration::from_millis(25))
            }
        }
        check(&self.stop)
    }
    pub fn request(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&J>,
        etag: Option<&str>,
    ) -> Result<Reply> {
        let write = method != "GET";
        for attempt in 0..3 {
            check(&self.stop)?;
            if self
                .budget
                .is_some_and(|(requests, end)| self.requests >= requests || Instant::now() >= end)
            {
                return Err(Error::Other("Scan request or time budget reached."));
            }
            if self.blocked > now() {
                return Err(Error::Rate(self.blocked.saturating_sub(now()).max(1)));
            }
            if write {
                self.last = Some(Instant::now());
            }
            self.requests += 1;
            let deadline = self.budget.map_or_else(
                || Instant::now() + DEADLINE,
                |(_, end)| end.min(Instant::now() + DEADLINE),
            );
            match self.transport.send(method, path, body, etag, deadline) {
                Err(Error::Network) if !write && attempt < 2 => {
                    let ms = 250 * (1 << attempt) + (OffsetDateTime::now_utc().nanosecond() % 91);
                    let retry = Instant::now() + Duration::from_millis(ms as u64);
                    let retry = self.budget.map_or(retry, |(_, end)| end.min(retry));
                    while let Some(left) = retry.checked_duration_since(Instant::now()) {
                        check(&self.stop)?;
                        std::thread::sleep(left.min(CANCEL_POLL));
                    }
                }
                Err(Error::Rate(s)) => {
                    self.blocked = now().saturating_add(s);
                    return Err(Error::Rate(s));
                }
                Ok(r) => {
                    if r.cached && etag.is_none() {
                        return Err(Error::Data);
                    }
                    if r.pause > 0 {
                        self.blocked = now().saturating_add(r.pause)
                    }
                    return Ok(r);
                }
                Err(e) => return Err(e),
            }
        }
        Err(Error::Network)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials() {
        assert_eq!(
            credential(|s| Some(s.into()), || None).unwrap().1,
            "GH_TOKEN"
        );
        assert_eq!(
            credential(
                |s| (s == "GITHUB_TOKEN")
                    .then(String::new)
                    .map(|_| "test".into()),
                || None
            )
            .unwrap()
            .1,
            "GITHUB_TOKEN"
        );
        assert!(credential(|_| None, || None).is_err());
        assert_eq!(
            credential(|_| None, || Some("synthetic".into())).unwrap().1,
            "gh"
        )
    }
    #[test]
    fn responses() {
        for code in [301, 400, 401, 403, 404, 409, 422, 429, 500, 503] {
            assert!(parse(StatusCode::from_u16(code).unwrap(), &HeaderMap::new(), "{}").is_err());
        }
        let mut headers =
            HeaderMap::from_iter([(header::RETRY_AFTER, HeaderValue::from_static("12"))]);
        assert!(matches!(
            parse(StatusCode::FORBIDDEN, &headers, ""),
            Err(Error::Rate(12))
        ));
        headers.insert(
            header::RETRY_AFTER,
            HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
        );
        assert!(matches!(
            parse(StatusCode::TOO_MANY_REQUESTS, &headers, ""),
            Err(Error::Rate(1))
        ));
        headers.insert(
            header::LINK,
            HeaderValue::from_static("<https://invalid.example/>; rel=\"next\""),
        );
        assert!(parse(StatusCode::OK, &headers, "[]").unwrap().next);
        assert!(parse(StatusCode::NO_CONTENT, &HeaderMap::new(), "").is_ok());
        assert!(parse(StatusCode::OK, &HeaderMap::new(), "").is_err());
    }

    #[test]
    fn only_original_https_origin() {
        let native = Native::new(None, Stop::default()).unwrap();
        for path in [
            "/../user",
            "//other.example/user",
            "/%2e/user",
            "/user#fragment",
            "/user\\other",
            "https://api.github.com/user",
        ] {
            assert!(native.url(path).is_err(), "{path}");
        }
        assert_eq!(
            native
                .url("/repos/demo/alpha/branches/dev%2Ffix")
                .unwrap()
                .host_str(),
            Some(HOST)
        );
    }
}

#[cfg(test)]
mod scheduling {
    use super::*;
    use std::collections::VecDeque;
    struct Responses(VecDeque<Result<Reply>>);
    impl Transport for Responses {
        fn send(
            &mut self,
            _: &str,
            _: &str,
            _: Option<&J>,
            _: Option<&str>,
            _: Instant,
        ) -> Result<Reply> {
            self.0.pop_front().expect("unexpected request")
        }
    }
    fn client(responses: Vec<Result<Reply>>) -> Api {
        let mut queue = VecDeque::from(responses);
        queue.push_front(Ok(obj!("login" => "demo","id" => 7u64).into()));
        Api::connect(Box::new(Responses(queue)), "mock", Stop::default()).unwrap()
    }
    #[test]
    fn retry_bounds_and_cancellation() {
        let mut api = client(vec![
            Err(Error::Network),
            Err(Error::Network),
            Err(Error::Network),
        ]);
        assert!(matches!(api.get("/user"), Err(Error::Network)));
        assert_eq!(api.requests, 4);
        api.stop.store(true, Ordering::Relaxed);
        assert!(matches!(api.get("/user"), Err(Error::Cancel)));
        assert_eq!(api.requests, 4);
    }
    #[test]
    fn rate_and_budget_stop_before_sending() {
        let mut api = client(vec![Err(Error::Rate(30))]);
        for _ in 0..2 {
            assert!(matches!(api.get("/user"), Err(Error::Rate(_))))
        }
        assert_eq!(api.requests, 2);
        let mut api = client(vec![]);
        api.budget = Some((1, Instant::now() + Duration::from_secs(10)));
        assert!(api.get("/user").is_err());
        assert_eq!(api.requests, 1);
    }
}
