use crate::{security::*, *};
use std::{collections::HashSet, fs};
impl Scope {
    pub fn label(&self, user: &J) -> J {
        obj!(
            "account" => user,
            "owner" => self.owner.as_deref().unwrap_or(user["login"].text()),
            "visibility" => format!("{:?}",self.visibility).to_lowercase(),
            "forks" => self.include_forks,
            "archived" => self.include_archived)
    }
    pub fn full(&self, s: &str) -> Result<String> {
        let full = if s.contains('/') {
            s.to_owned()
        } else {
            format!(
                "{}/{s}",
                self.owner
                    .as_deref()
                    .ok_or(Error::Invalid("Use OWNER/REPO or specify --owner."))?
            )
        };
        ensure(repo(&full) && !risky(&full), "Invalid repository name.")?;
        Ok(full)
    }
    pub fn accepts(&self, user: &J, r: &J) -> Result<bool> {
        let owner = r["repo"].s()?.split_once('/').ok_or(Error::Data)?.0;
        Ok(
            owner.eq_ignore_ascii_case(self.owner.as_deref().unwrap_or(user["login"].s()?))
                && (self.owner.is_some() || r["owner_id"].num()? == user["id"].num()?)
                && (self.visibility == Visibility::All
                    || r["visibility"]
                        .s()?
                        .eq_ignore_ascii_case(&format!("{:?}", self.visibility)))
                && (self.include_forks || !r["fork"].flag()?)
                && (self.include_archived || !r["archived"].flag()?),
        )
    }
}
pub fn metadata(v: &J) -> Result<J> {
    let full = v["full_name"].s()?;
    if !repo(full)
        || risky(full)
        || v["id"].num()? == 0
        || v["owner"]["id"].num()? == 0
        || !matches!(v["visibility"].s()?, "public" | "private" | "internal")
    {
        return Err(Error::Data);
    }
    let permissions = obj!(
        "admin" => &v["permissions"]["admin"],
        "push" => &v["permissions"]["push"],
        "pull" => &v["permissions"]["pull"],
    );
    let mut r = obj!(
        "repo" => full,
        "id" => &v["id"],
        "owner_id" => &v["owner"]["id"],
        "fork" => v["fork"].flag()?,
        "archived" => v["archived"].flag()?,
        "visibility" => &v["visibility"],
        "stars" => &v["stargazers_count"],
        "forks" => &v["forks_count"],
        "open_issues_including_prs" => &v["open_issues_count"],
        "license" => &v["license"]["spdx_id"],
        "license_known" => v.map()?.get("license").is_some_and(|license|
            *license == J::Null || license["spdx_id"].s().is_ok_and(|text| !text.trim().is_empty())),
        "permissions" => permissions,
    );
    for k in [
        "description",
        "homepage",
        "topics",
        "language",
        "default_branch",
        "pushed_at",
        "updated_at",
    ] {
        if v.map()?.contains_key(k) {
            r.put(k, &v[k])
        }
    }
    Ok(r)
}
pub fn inspect(api: &mut Api, scope: &Scope, s: &str) -> Result<J> {
    let full = scope.full(s)?;
    let r = metadata(&api.get(&format!("/repos/{full}"))?)?;
    if !full.eq_ignore_ascii_case(r["repo"].s()?) || !scope.accepts(&api.user, &r)? {
        return Err(Error::Other(
            "Outside scope. Check --owner, --visibility, --include-forks and --include-archived.",
        ));
    }
    Ok(r)
}
pub fn matches_filter(item: &J, filter: &Filter, query: &str, timestamp: u64) -> bool {
    filter.matches_metadata(item, timestamp)
        && filter
            .language
            .as_ref()
            .is_none_or(|language| item["language"].text().eq_ignore_ascii_case(language))
        && (query.is_empty()
            || ["repo", "description", "language", "topics"]
                .iter()
                .any(|key| item[key].display().to_lowercase().contains(query)))
}

pub fn sort_key(
    item: &J,
    sort: Sort,
) -> (
    String,
    std::cmp::Reverse<Option<u64>>,
    std::cmp::Reverse<String>,
    String,
) {
    (
        if sort == Sort::Language {
            item["language"].text().to_lowercase()
        } else {
            String::new()
        },
        std::cmp::Reverse(if sort == Sort::Stars {
            item["stars"].num().ok()
        } else {
            None
        }),
        std::cmp::Reverse(if sort == Sort::Pushed {
            item["pushed_at"].text().to_owned()
        } else {
            String::new()
        }),
        item["repo"].text().to_lowercase(),
    )
}

pub fn filter(items: &mut Vec<J>, f: &Filter) {
    let query = f.search.to_lowercase();
    let timestamp = now();
    items.retain(|item| matches_filter(item, f, &query, timestamp));
    items.sort_by_cached_key(|item| sort_key(item, f.sort));
}
const CACHE_SCHEMA: u64 = 2;
const CACHE_MAX: u64 = 32 << 20;
const CACHE_AGE: u64 = 7 * 86400;

fn public_row(item: &J) -> Result<J> {
    let full = item["repo"].s()?;
    if item["visibility"].s()? != "public" || !repo(full) || risky(full) {
        return Err(Error::Data);
    }
    let mut row = obj!(
        "repo" => full,
        "id" => item["id"].num()?,
        "owner_id" => item["owner_id"].num()?,
        "visibility" => "public",
        "fork" => item["fork"].flag()?,
        "archived" => item["archived"].flag()?,
    );
    for key in ["stars", "forks", "open_issues_including_prs"] {
        if let Ok(value) = item[key].num() {
            row.put(key, value);
        }
    }
    for key in [
        "description",
        "homepage",
        "language",
        "default_branch",
        "pushed_at",
        "updated_at",
        "license",
    ] {
        if let Some(value) = item.map()?.get(key) {
            match value {
                J::Null => row.put(key, J::Null),
                J::Str(text) => row.put(key, protect(text)),
                _ => {}
            }
        }
    }
    if let Ok(known) = item["license_known"].flag() {
        row.put("license_known", known);
    }
    if let Ok(topics) = item["topics"].list()
        && topics.iter().all(|topic| topic.s().is_ok())
    {
        row.put(
            "topics",
            topics
                .iter()
                .map(|topic| protect(topic.text()))
                .collect::<Vec<_>>(),
        );
    }
    Ok(row)
}

fn cache_filename(id: u64, owner: &str, scope: &Scope) -> String {
    let query = if scope.owner.is_some() {
        "explicit"
    } else {
        "owned"
    };
    format!(
        "v2-{query}-{id}-{}-{}-{}.json",
        owner.to_ascii_lowercase(),
        scope.include_forks,
        scope.include_archived
    )
}

fn cache_kind(path: &Path) -> Option<bool> {
    let stem = path.file_name()?.to_str()?.strip_suffix(".json")?;
    let (stem, current) = stem
        .strip_prefix("v2-explicit-")
        .or_else(|| stem.strip_prefix("v2-owned-"))
        .map_or((stem, false), |s| (s, true));
    let (stem, archived) = stem.rsplit_once('-')?;
    let (stem, forks) = stem.rsplit_once('-')?;
    let (id, owner) = stem.split_once('-')?;
    (id.parse::<u64>().is_ok()
        && name(owner)
        && matches!(archived, "true" | "false")
        && matches!(forks, "true" | "false"))
    .then_some(current)
}

fn stale_temporary(path: &Path) -> bool {
    let Some(stem) = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix(".reporapi-"))
    else {
        return false;
    };
    let mut parts = stem.split('-');
    parts.clone().count() == 3 && parts.all(|part| part.parse::<u64>().is_ok())
}

fn caches(root: &Path, current: bool) -> Result<Vec<PathBuf>> {
    store::check_dir(root)?;
    let p = root.join("cache");
    if !store::check_dir(&p)? {
        return Ok(vec![]);
    }
    let mut paths = vec![];
    for entry in fs::read_dir(p)? {
        let entry = entry?;
        let path = entry.path();
        let owned = if current {
            cache_kind(&path) == Some(true)
        } else {
            cache_kind(&path) == Some(false) || stale_temporary(&path)
        };
        if entry.file_type()?.is_file() && owned {
            paths.push(path);
        }
    }
    paths.sort_by_cached_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
    Ok(paths)
}

fn invalidate_legacy(root: &Path) -> Result<()> {
    if !caches(root, false)?.is_empty() {
        let _lock = store::lock(root)?;
        for p in caches(root, false)? {
            fs::remove_file(p)?;
        }
    }
    Ok(())
}

fn snapshot(path: &Path) -> Result<J> {
    let v = store::load(path, CACHE_MAX).map_err(|_| {
        Error::Other("Cannot read public cache. Run reporapi cache clear and refresh.")
    })?;
    if v["schema"].num().ok() != Some(CACHE_SCHEMA) {
        return Err(Error::Other(
            "Unsupported public cache. Run reporapi cache clear and refresh.",
        ));
    }
    Ok(v)
}

pub fn cache(root: &Path, clear: bool) -> Result<Report> {
    invalidate_legacy(root)?;
    let _lock = store::lock(root)?;
    let mut report = Report::new("Public metadata".into());
    for p in caches(root, true)? {
        if clear {
            fs::remove_file(p)?;
            continue;
        }
        let v = snapshot(&p)?;
        report.items.push(obj!(
            "scope" => &v["scope"],
            "cached" => utc(v["time"].num()?),
            "repositories" => v["items"].list()?.len()))
    }
    if clear {
        report.note = "Public metadata cache cleared.".into()
    }
    Ok(report)
}

pub fn offline(root: &Path, scope: &Scope, login: Option<&str>) -> Result<Report> {
    let login = login.ok_or(Error::Invalid("Choose --account LOGIN from cache status."))?;
    ensure(
        scope.visibility == Visibility::Public,
        "Only public metadata is cached.",
    )?;
    invalidate_legacy(root)?;
    let mut found = None;
    let owner = scope.owner.as_deref().unwrap_or(login);
    let template = cache_filename(0, owner, scope);
    let (prefix, suffix) = template.split_once("-0-").ok_or(Error::Data)?;
    for p in caches(root, true)? {
        let filename = p.file_name().and_then(|n| n.to_str()).ok_or(Error::Data)?;
        if filename
            .strip_prefix(prefix)
            .and_then(|s| s.strip_prefix('-'))
            .and_then(|s| s.split_once('-'))
            .is_none_or(|(_, query)| query != suffix)
        {
            continue;
        }
        let v = snapshot(&p)?;
        let user = &v["scope"]["account"];
        if !login.eq_ignore_ascii_case(user["login"].text()) {
            continue;
        }
        let expected = scope.label(user);
        if !v["scope"]["owner"]
            .text()
            .eq_ignore_ascii_case(expected["owner"].text())
            || ["visibility", "forks", "archived"]
                .iter()
                .any(|k| v["scope"][k] != expected[k])
            || p.file_name().and_then(|n| n.to_str())
                != Some(cache_filename(user["id"].num()?, expected["owner"].s()?, scope).as_str())
        {
            continue;
        }
        let age = now().checked_sub(v["time"].num()?).ok_or(Error::Data)?;
        if age > CACHE_AGE {
            continue;
        }
        if found.is_some() {
            return Err(Error::Other(
                "Account changed. Clear the cache and refresh online.",
            ));
        }
        let mut r = Report::new(expected);
        r.at = v["time"].num()?;
        r.note = format!(
            "Offline   {}   {}",
            utc(r.at),
            if age > 300 { "stale" } else { "cached" }
        );
        for item in v["items"].list()? {
            if !scope.accepts(user, item)? {
                return Err(Error::Data);
            }
            r.items.push(public_row(item)?);
        }
        found = Some(r)
    }
    found.ok_or(Error::Other(
        "No matching public snapshot within seven days. Run list online.",
    ))
}
pub fn browse(api: &mut Api, scope: &Scope, root: &Path) -> Result<Report> {
    let mut r = Report::new(scope.label(&api.user));
    let cacheable = scope.visibility == Visibility::Public;
    if cacheable {
        invalidate_legacy(root)?;
    }
    let cache_dir = root.join("cache");
    let path = cache_dir.join(cache_filename(
        api.user["id"].num()?,
        r.scope["owner"].s()?,
        scope,
    ));
    let prev = if cacheable && store::check_dir(&cache_dir)? {
        snapshot(&path)
            .ok()
            .filter(|v| v["scope"] == r.scope)
            .unwrap_or_default()
    } else {
        J::Null
    };
    let mut pages = vec![];
    let mut ids = HashSet::new();
    let aff = if scope.owner.is_none() {
        "owner"
    } else {
        "owner,collaborator,organization_member"
    };
    let vis = match scope.visibility {
        Visibility::Public => "public",
        Visibility::Private => "private",
        _ => "all",
    };
    for n in 1..=100 {
        api.stop.advance(n, 0);
        let url = format!(
            "/user/repos?visibility={vis}&affiliation={aff}&sort=full_name&direction=asc&per_page=100&page={n}"
        );
        let old = prev["pages"]
            .list()
            .ok()
            .and_then(|a| a.get(n - 1))
            .unwrap_or(&J::Null);
        let response = match api.request("GET", &url, None, old["etag"].s().ok()) {
            Ok(x) => x,
            Err(e) if n > 1 => {
                r.fail("pagination", &e);
                break;
            }
            Err(e) => return Err(e),
        };
        let start = r.items.len();
        let next = if response.cached {
            let range = old["start"].num()? as usize..old["end"].num()? as usize;
            for item in prev["items"].list()?.get(range).ok_or(Error::Data)? {
                r.items.push(public_row(item)?);
            }
            old["next"].flag()?
        } else {
            for v in response.value.list()? {
                let item = metadata(v)?;
                if scope.accepts(&api.user, &item)? {
                    r.items.push(sanitize(&item))
                }
            }
            response.next
        };
        for item in &r.items[start..] {
            if !repo(item["repo"].s()?)
                || !scope.accepts(&api.user, item)?
                || !ids.insert(item["id"].num()?)
            {
                return Err(Error::Data);
            }
        }
        pages.push(obj!(
            "etag" => response.etag.or_else(||if response.cached{old["etag"].s().ok().map(str::to_owned)}else{None}),
            "start" => start,
            "end" => r.items.len(),
            "next" => next));
        if !next {
            break;
        }
        if n == 100 {
            r.fail("pagination", &Error::Other("Reached 100 pages."))
        }
    }
    if scope.owner.is_some() && r.items.is_empty() {
        return Err(Error::Other(
            "No accessible repositories in this owner scope. Check permissions and filters.",
        ));
    }
    if cacheable && r.code == 0 {
        let _guard = store::lock(root)?;
        store::dir(&root.join("cache"))?;
        let records = r.items.iter().map(public_row).collect::<Result<Vec<_>>>()?;
        let data = obj!(
            "schema" => CACHE_SCHEMA,
            "time" => r.at,
            "scope" => &r.scope,
            "pages" => pages,
            "items" => records)
        .to_string();
        if data.len() as u64 <= CACHE_MAX {
            store::save(&path, &data, true)?
        }
        for (i, p) in caches(root, true)?.iter().enumerate() {
            if i >= 16
                || p.metadata()?
                    .modified()?
                    .elapsed()
                    .is_ok_and(|d| d.as_secs() > CACHE_AGE)
            {
                fs::remove_file(p)?
            }
        }
    }
    r.note = format!("{} repositories   synced {}", r.items.len(), utc(r.at));
    Ok(r)
}
pub fn targets(api: &mut Api, s: &Scope, t: &Targets, root: &Path) -> Result<Report> {
    if t.all {
        return browse(api, s, root);
    }
    ensure(
        !t.repos.is_empty() && t.repos.len() <= 500,
        "Select 1 to 500 repositories with --repo or choose --all.",
    )?;
    let mut r = Report::new(s.label(&api.user));
    let mut ids = HashSet::new();
    for (index, name) in t.repos.iter().enumerate() {
        api.stop.advance(index + 1, t.repos.len());
        check(&api.stop)?;
        match inspect(api, s, name) {
            Ok(item) => {
                ensure(ids.insert(item["id"].num()?), "Duplicate repository.")?;
                r.items.push(item)
            }
            Err(e) => r.fail(name, &e),
        }
    }
    Ok(r)
}
