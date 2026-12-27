use crate::{explorer::*, security::*, *};
use std::collections::{BTreeSet, HashSet};
const DAY: u64 = 86400;
fn topics(j: &J) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for x in j.list()? {
        let s = x.s()?;
        ensure(
            s.len() <= 50
                && s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !risky(s),
            "Use lowercase topics of 1 to 50 letters, digits or hyphens.",
        )?;
        out.insert(s.to_owned());
    }
    ensure(out.len() <= 20, "GitHub allows up to 20 topics.")?;
    Ok(out)
}
fn topic_edit(old: &J, mode: Topic, names: &[String]) -> Result<J> {
    let existing = topics(old)?;
    let values = topics(&J::from(
        names.iter().map(|s| s.to_lowercase()).collect::<Vec<_>>(),
    ))?;
    let next = match mode {
        Topic::Replace => values,
        Topic::Add => &existing | &values,
        Topic::Remove => &existing - &values,
    };
    let result = J::from(next.into_iter().collect::<Vec<_>>());
    topics(&result)?;
    Ok(result)
}
fn validate_fields(v: &J) -> Result<()> {
    ensure(
        !v.map()?.is_empty(),
        "Choose a description or homepage field.",
    )?;
    for (k, val) in v.map()? {
        let s = val.s()?;
        plain(s)?;
        match k.as_str() {
            "description" => ensure(
                s.chars().count() <= 350,
                "Description exceeds 350 characters.",
            )?,
            "homepage" => {
                if !s.is_empty() {
                    ensure(
                        s.len() <= 2048 && web_url(s),
                        "Use an HTTP or HTTPS homepage with a hostname and no credentials.",
                    )?
                }
            }
            _ => return Err(Error::Data),
        }
    }
    Ok(())
}
fn fields(f: &Fields) -> Result<J> {
    let mut out = obj!();
    for (k, v, clear) in [
        ("description", &f.description, f.clear_description),
        ("homepage", &f.homepage, f.clear_homepage),
    ] {
        if clear {
            out.put(k, "")
        } else if let Some(s) = v {
            ensure(
                !s.trim().is_empty(),
                "Use --clear-description or --clear-homepage to clear a field.",
            )?;
            out.put(k, s.as_str())
        }
    }
    validate_fields(&out)?;
    Ok(out)
}
fn state(api: &mut Api, r: &J, kind: &str, after: &J) -> Result<J> {
    match kind {
        "topics" => {
            let j = api.get(&format!("/repos/{}/topics", r["repo"].s()?))?;
            Ok(J::from(
                topics(&j["names"])?.into_iter().collect::<Vec<_>>(),
            ))
        }
        "metadata" => {
            validate_fields(after)?;
            let mut out = obj!();
            for k in after.map()?.keys() {
                let v = r.map()?.get(k).ok_or(Error::Data)?;
                out.put(k, if *v == J::Null { "" } else { v.s()? })
            }
            validate_fields(&out)?;
            Ok(out)
        }
        _ => Err(Error::Data),
    }
}
fn writable(r: &J, op: &str) -> Result<()> {
    if r["archived"].flag()?
        || r["permissions"][if op == "readme" { "push" } else { "admin" }]
            .flag()
            .ok()
            != Some(true)
    {
        return Err(Error::Denied);
    }
    Ok(())
}
const SCHEMA: u64 = 2;
const IDENTITY_FIELDS: [&str; 5] = ["id", "repo", "owner_id", "visibility", "fork"];
const TARGET_FIELDS: [&str; 2] = ["default_branch", "permissions"];

fn shape(a: &J, legacy: bool) -> Result<()> {
    let base = ["action_id", "operation", "before", "after"];
    let fields = base
        .into_iter()
        .chain(IDENTITY_FIELDS)
        .chain(TARGET_FIELDS.into_iter().filter(|_| !legacy))
        .collect::<Vec<_>>();
    a.keys(&fields)?;
    if !repo(a["repo"].s()?)
        || a["id"].num()? == 0
        || a["owner_id"].num()? == 0
        || a["before"] == a["after"]
        || !matches!(a["visibility"].s()?, "public" | "private" | "internal")
        || sanitize(a) != *a
    {
        return Err(Error::Data);
    }
    a["fork"].flag()?;
    if !legacy {
        readme::branch(a["default_branch"].s()?)?;
        let permissions = &a["permissions"];
        permissions.keys(&["admin", "push", "pull"])?;
        for value in permissions.map()?.values() {
            if *value != J::Null {
                value.flag()?;
            }
        }
        let required = if a["operation"].text() == "readme" {
            "push"
        } else {
            "admin"
        };
        if !permissions[required].flag()? {
            return Err(Error::Data);
        }
    }
    match a["operation"].s()? {
        "topics" => {
            for k in ["before", "after"] {
                if J::from(topics(&a[k])?.into_iter().collect::<Vec<_>>()) != a[k] {
                    return Err(Error::Data);
                }
            }
        }
        "metadata" => {
            validate_fields(&a["before"])?;
            validate_fields(&a["after"])?;
            if !a["before"].map()?.keys().eq(a["after"].map()?.keys()) {
                return Err(Error::Data);
            }
        }
        "readme" => readme::shape(a, legacy)?,
        _ => return Err(Error::Data),
    }
    Ok(())
}

fn action(index: usize, repo: &J, kind: &str, before: J, after: J) -> J {
    let mut a =
        obj!("action_id" => index, "operation" => kind, "before" => before, "after" => after);
    for field in IDENTITY_FIELDS.into_iter().chain(TARGET_FIELDS) {
        a.put(field, &repo[field]);
    }
    a
}

pub fn build(api: &mut Api, s: &Scope, op: &Op, root: &Path) -> Result<J> {
    let (kind, set, all) = match op {
        Op::Topics { targets: t, .. } => ("topics", targets(api, s, t, root)?, t.all),
        Op::Metadata(Metadata::Set { targets: t, .. }) => {
            ("metadata", targets(api, s, t, root)?, t.all)
        }
        Op::Readme(Readme::Update { repo, .. }) => (
            "readme",
            Report::one(explorer::inspect(api, s, repo)?),
            false,
        ),
        Op::History(History::Revert { id, .. }) => return inverse(api, s, root, id),
        _ => return Err(Error::Data),
    };
    if all && set.code != 0 {
        return Err(Error::Other(
            "Selection is incomplete. Retry the list or supply individual repositories.",
        ));
    }
    let count = set.items.len() + set.failures.len();
    ensure(count <= 100, "Select up to 100 repositories per plan.")?;
    let mut omitted = vec![];
    for error in set.failures {
        omitted.push(obj!(
            "repo" => s.full(error["target"].s()?)?,
            "status" => "skipped",
            "reason" => &error["error"],
        ));
    }
    let mut actions = vec![];
    for (i, mut r) in set.items.into_iter().enumerate() {
        api.stop.advance(i + 1, count);
        check(&api.stop)?;
        if all && r["permissions"]["admin"] == J::Null {
            // Conditional list responses reuse only public metadata.
            let live = explorer::inspect(api, s, r["repo"].s()?)?;
            if IDENTITY_FIELDS.iter().any(|&k| r[k] != live[k]) {
                return Err(Error::Conflict);
            }
            r = live;
        }
        if let Err(e) = writable(&r, kind) {
            if count <= 1 {
                return Err(e);
            }
            omitted.push(obj!(
                "repo" => &r["repo"],
                "status" => "skipped",
                "reason" => e.to_string(),
            ));
            continue;
        }
        let (before, after) = match op {
            Op::Topics { action, topics, .. } => {
                let old = state(api, &r, kind, &J::Null)?;
                let next = topic_edit(&old, *action, topics)?;
                (old, next)
            }
            Op::Metadata(Metadata::Set { fields: f, .. }) => {
                let next = fields(f)?;
                (state(api, &r, kind, &next)?, next)
            }
            Op::Readme(cmd) => readme::prepare(api, &r, cmd)?,
            _ => return Err(Error::Data),
        };
        if before == after {
            omitted.push(obj!(
                "repo" => &r["repo"],
                "status" => "no-op",
                "reason" => "Already matches the proposed state.",
            ));
        } else {
            actions.push(action(actions.len() + 1, &r, kind, before, after));
        }
    }
    seal(s.label(&api.user), actions, omitted)
}

fn seal(scope: J, actions: Vec<J>, omitted: Vec<J>) -> Result<J> {
    let t = now();
    let data = obj!(
        "schema" => SCHEMA,
        "host" => api::HOST,
        "created" => t,
        "expires" => t + DAY,
        "scope" => scope,
        "actions" => actions,
        "omitted" => omitted,
    );
    let doc = data.to_string();
    ensure(doc.len() <= 1_000_000, "Plan exceeds 1 MB.")?;
    let p = obj!("plan" => data, "digest" => hash(doc.as_bytes())?);
    validate_payload(&p)?;
    Ok(p)
}

fn validate_payload(p: &J) -> Result<u64> {
    p.keys(&["plan", "digest"])?;
    let d = &p["plan"];
    let schema = d["schema"].num()?;
    let legacy = schema == 1;
    match schema {
        1 => d.keys(&["schema", "host", "created", "expires", "scope", "actions"])?,
        SCHEMA => d.keys(&[
            "schema", "host", "created", "expires", "scope", "actions", "omitted",
        ])?,
        _ => return Err(Error::Conflict),
    }
    let created = d["created"].num()?;
    let doc = d.to_string();
    if d["host"].s()? != api::HOST
        || created > now()
        || created.checked_add(DAY) != Some(d["expires"].num()?)
        || doc.len() > 1_000_000
        || p["digest"].s()? != hash(doc.as_bytes())?
    {
        return Err(Error::Conflict);
    }
    let scope = &d["scope"];
    scope.keys(&["account", "owner", "visibility", "forks", "archived"])?;
    scope["account"].keys(&["id", "login"])?;
    if scope["account"]["id"].num()? == 0
        || !name(scope["account"]["login"].s()?)
        || !name(scope["owner"].s()?)
        || !matches!(
            scope["visibility"].s()?,
            "public" | "private" | "internal" | "all"
        )
        || sanitize(scope) != *scope
    {
        return Err(Error::Data);
    }
    let list = d["actions"].list()?;
    let omitted = if legacy { &[] } else { d["omitted"].list()? };
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    if list.len() + omitted.len() > 100 {
        return Err(Error::Data);
    }
    for (i, a) in list.iter().enumerate() {
        shape(a, legacy)?;
        let repo = a["repo"].s()?.split_once('/').ok_or(Error::Data)?.0;
        if a["action_id"].num()? != i as u64 + 1
            || !ids.insert(a["id"].num()?)
            || !names.insert(a["repo"].s()?.to_ascii_lowercase())
            || !repo.eq_ignore_ascii_case(scope["owner"].s()?)
            || (scope["visibility"].text() != "all" && a["visibility"] != scope["visibility"])
            || (a["fork"].flag()? && !scope["forks"].flag()?)
            || a["operation"] != list[0]["operation"]
            || (a["operation"].text() == "readme" && list.len() != 1)
        {
            return Err(Error::Data);
        }
    }
    scope["forks"].flag()?;
    scope["archived"].flag()?;
    for item in omitted {
        item.keys(&["repo", "status", "reason"])?;
        let target = item["repo"].s()?;
        let reason = item["reason"].s()?;
        if !repo(target)
            || !names.insert(target.to_ascii_lowercase())
            || !matches!(item["status"].s()?, "skipped" | "no-op")
            || reason.is_empty()
            || reason.len() > 256
            || sanitize(item) != *item
        {
            return Err(Error::Data);
        }
    }
    Ok(schema)
}

fn validate(api: &Api, s: &Scope, p: &J) -> Result<()> {
    api.check_sensitive_data(p)?;
    if validate_payload(p)? != SCHEMA {
        return Err(Error::Other(
            "This plan predates target state binding. Create a fresh preview.",
        ));
    }
    if now() >= p["plan"]["expires"].num()? {
        return Err(Error::Conflict);
    }
    if p["plan"]["scope"] != s.label(&api.user) {
        return Err(Error::Other(
            "Account or scope mismatch. Use the original account and scope flags.",
        ));
    }
    Ok(())
}
fn target_identity(api: &mut Api, s: &Scope, a: &J) -> Result<J> {
    let r = explorer::inspect(api, s, a["repo"].s()?)?;
    if IDENTITY_FIELDS.iter().any(|&k| r[k] != a[k]) {
        return Err(Error::Conflict);
    }
    Ok(r)
}

fn target(api: &mut Api, s: &Scope, a: &J) -> Result<J> {
    let r = target_identity(api, s, a)?;
    if TARGET_FIELDS.iter().any(|&k| r[k] != a[k]) {
        return Err(Error::Conflict);
    }
    writable(&r, a["operation"].s()?)?;
    Ok(r)
}

fn plan_report(p: &J, schema: u64, validation: &str) -> Result<Report> {
    let d = &p["plan"];
    let mut r = Report::new(d["scope"].clone());
    r.items = d["actions"].list()?.to_vec();
    let created = utc(d["created"].num()?);
    let expires = utc(d["expires"].num()?);
    let expired = now() >= d["expires"].num()?;
    let omitted = if schema == SCHEMA {
        d["omitted"].list()?
    } else {
        &[]
    };
    let mut noops = 0usize;
    for item in omitted {
        if item["status"].text() == "skipped" {
            r.failures.push(
                obj!("target" => &item["repo"], "status" => "skipped", "error" => &item["reason"]),
            );
        } else {
            noops += 1;
        }
    }
    let mut warnings = vec![];
    if schema != SCHEMA {
        warnings.push("Older format. Create a fresh preview before applying.");
    }
    if expired {
        warnings.push("Expired. Create a fresh preview.");
    }
    let readme = r.items.iter().any(|a| a["operation"].text() == "readme");
    if readme {
        warnings
            .push("README source requires explicit selection. Review the diff before applying.");
    } else if !r.items.is_empty() {
        warnings.push("Metadata and topic writes are non-atomic.");
    }
    if expired || schema != SCHEMA || !r.failures.is_empty() {
        r.code = 3;
    }
    r.scope.put(
        "plan",
        obj!(
            "created" => created.as_str(),
            "expires" => expires.as_str(),
            "integrity" => "digest verified",
            "validation" => validation,
            "expired" => expired,
            "no_ops" => noops,
            "skipped" => r.failures.len(),
            "warnings" => warnings.clone(),
        ),
    );
    r.note = format!(
        "{} changes   {} skipped   {noops} no-op
Created {created}   Expires {expires}
Digest verified. {validation}. {}",
        r.items.len(),
        r.failures.len(),
        warnings.join(" "),
    );
    if r.items.is_empty() {
        r.note.push_str(" No changes.");
    }
    Ok(r)
}

pub fn inspect(p: &J) -> Result<Report> {
    api::check_environment_credentials(p)?;
    let schema = validate_payload(p)?;
    plan_report(p, schema, "Local validation only")
}

pub fn check_online(api: &mut Api, s: &Scope, p: &J) -> Result<Report> {
    validate(api, s, p)?;
    let mut r = plan_report(p, SCHEMA, "Online validation completed")?;
    for a in &r.items {
        let name = a["repo"].s()?;
        let result = (|| {
            let repo = target(api, s, a)?;
            let kind = a["operation"].s()?;
            if kind == "readme" {
                readme::verify_online(api, a)?;
            } else if state(api, &repo, kind, &a["after"])? != a["before"] {
                return Err(Error::Conflict);
            }
            Ok(())
        })();
        if let Err(e) = result {
            r.failures
                .push(obj!("target" => name, "error" => e.to_string()));
            r.code = 3;
        }
    }
    Ok(r)
}

fn readme_source<'a>(p: &J, source: Option<&'a Path>) -> Result<Option<&'a Path>> {
    let readme = p["plan"]["actions"]
        .list()?
        .first()
        .is_some_and(|a| a["operation"].text() == "readme");
    match (readme, source) {
        (true, None) => Err(Error::Invalid(
            "Select the reviewed README with --source FILE.",
        )),
        (false, Some(_)) if !p["plan"]["actions"].list()?.is_empty() => {
            Err(Error::Invalid("--source is only for README plans."))
        }
        _ => Ok(source),
    }
}

pub fn review(api: &mut Api, s: &Scope, p: &J, source: Option<&Path>) -> Result<(Report, String)> {
    validate(api, s, p)?;
    let source = readme_source(p, source)?;
    let r = plan_report(p, SCHEMA, "Review before applying")?;
    let mut diff = String::new();
    for a in &r.items {
        if a["operation"].text() == "readme" {
            let source = source.ok_or(Error::Data)?;
            target(api, s, a)?;
            let (old, new) = readme::verify(api, a, source)?;
            diff = readme::diff(&old, &new, a["after"]["path"].s()?)?;
        }
    }
    Ok((r, diff))
}

fn history_dir(root: &Path, user: &J) -> Result<PathBuf> {
    let base = root.join("history");
    store::dir(&base)?;
    let p = base.join(user["id"].num()?.to_string());
    store::dir(&p)?;
    Ok(p)
}

fn runs(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        if entry.file_type()?.is_file()
            && p.extension().is_some_and(|s| s == "json")
            && p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| hex(s, 64))
        {
            files.push(p)
        }
    }
    files.sort_by_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
    Ok(files)
}

fn load_run(path: &Path, account: u64) -> Result<J> {
    let v = store::load(path, 4 << 20)?;
    v.keys(&["schema", "updated", "run", "results"])?;
    let p = &v["run"];
    validate_payload(p)?;
    let d = &p["plan"];
    if v["schema"].num()? != 1
        || d["scope"]["account"]["id"].num()? != account
        || path.file_stem().and_then(|x| x.to_str()) != Some(p["digest"].s()?)
    {
        return Err(Error::Data);
    }
    v["updated"].num()?;
    let rows = v["results"].list()?;
    let actions = d["actions"].list()?;
    if rows.len() != actions.len() {
        return Err(Error::Data);
    }
    for (a, row) in actions.iter().zip(rows) {
        if a.map()?.iter().any(|(k, val)| row[k] != *val)
            || !matches!(
                row["status"].s()?,
                "pending" | "uncertain" | "applied" | "skipped" | "failed" | "conflict"
            )
            || row.map()?.keys().any(|k| {
                !a.map().is_ok_and(|fields| fields.contains_key(k))
                    && ![
                        "status",
                        "error",
                        "time",
                        "receipt",
                        "post_state_observed",
                        "reconciliation",
                        "observed_at",
                    ]
                    .contains(&k.as_str())
            })
            || sanitize(row) != *row
        {
            return Err(Error::Data);
        }
    }
    Ok(v)
}

fn unresolved(row: &J) -> bool {
    matches!(row["status"].text(), "pending" | "uncertain")
}

fn persist(path: &Path, p: &J, rows: &[J], first: bool) -> Result<()> {
    let j = obj!("schema" => 1u64, "updated" => now(), "run" => p, "results" => rows.to_vec());
    store::save(path, &j.to_string(), !first)
        .map_err(|_| Error::Other("Cannot persist history. Inspect GitHub before retrying."))
}

struct Write {
    method: &'static str,
    path: String,
    body: J,
}

fn prepare_write(
    api: &mut Api,
    s: &Scope,
    a: &J,
    expires: u64,
    source: Option<&Path>,
) -> Result<Write> {
    api.pace_write()?;
    if now() >= expires || api.identity()? != api.user {
        return Err(Error::Conflict);
    }
    let r = target(api, s, a)?;
    let repo = a["repo"].s()?;
    let op = a["operation"].s()?;
    let after = &a["after"];
    if op == "readme" {
        let (_, body) = readme::verify(api, a, source.ok_or(Error::Data)?)?;
        let mut data = obj!(
            "message" => &after["message"],
            "content" => base64(body.as_bytes()),
            "branch" => &after["branch"]);
        if a["before"] != J::Null {
            data.put("sha", &a["before"])
        }
        return Ok(Write {
            method: "PUT",
            path: format!("/repos/{repo}/contents/{}", after["path"].s()?),
            body: data,
        });
    }
    if state(api, &r, op, after)? != a["before"] {
        return Err(Error::Conflict);
    }
    if op == "topics" {
        Ok(Write {
            method: "PUT",
            path: format!("/repos/{repo}/topics"),
            body: obj!("names" => after),
        })
    } else {
        Ok(Write {
            method: "PATCH",
            path: format!("/repos/{repo}"),
            body: after.clone(),
        })
    }
}

fn dispatch(api: &mut Api, a: &J, write: Write, expires: u64) -> Result<J> {
    if now() >= expires {
        return Err(Error::Conflict);
    }
    let response = api
        .request(write.method, &write.path, Some(&write.body), None)?
        .value;
    let after = &a["after"];
    let receipt = (|| {
        match a["operation"].s()? {
            "readme" => {
                let blob = response["content"]["sha"].s()?;
                let commit = response["commit"]["sha"].s()?;
                if hex(blob, 40) && hex(commit, 40) && response["content"]["path"] == after["path"]
                {
                    return Ok(obj!("blob" => blob, "commit" => commit));
                }
            }
            "topics" => {
                if J::from(topics(&response["names"])?.into_iter().collect::<Vec<_>>()) == *after {
                    return Ok(J::Null);
                }
            }
            "metadata"
                if response["id"] == a["id"]
                    && state(api, &response, "metadata", after)? == *after =>
            {
                return Ok(J::Null);
            }
            _ => {}
        }
        Err(Error::Data)
    })();
    receipt.map_err(|_| Error::Data)
}

fn observed(api: &mut Api, a: &J, r: &J) -> Result<&'static str> {
    let kind = a["operation"].s()?;
    let after = &a["after"];
    if kind == "readme" {
        return match readme::fetch(api, a["repo"].s()?, after["branch"].s()?) {
            Ok(doc) if doc.path != after["path"].s()? => Ok("different"),
            Ok(doc) if hash(doc.body.as_bytes())? == after["sha256"].s()? => Ok("after"),
            Ok(doc) if a["before"].text() == doc.sha => Ok("before"),
            Ok(_) => Ok("different"),
            Err(Error::Missing) if a["before"] == J::Null => {
                readme::verify_online(api, a)?;
                Ok("before")
            }
            Err(e) => Err(e),
        };
    }
    let live = state(api, r, kind, after)?;
    if live == *after {
        Ok("after")
    } else if live == a["before"] {
        Ok("before")
    } else {
        Ok("different")
    }
}

fn reconcile(api: &mut Api, s: &Scope, a: &J, row: &mut J) {
    let observed = target_identity(api, s, a)
        .and_then(|r| observed(api, a, &r))
        .ok();
    row.put("status", "uncertain");
    row.put(
        "post_state_observed",
        observed.map(|state| state == "after"),
    );
    row.put("reconciliation", observed.unwrap_or("unknown"));
    row.put("observed_at", utc(now()));
}

fn summarize(r: &mut Report, id: &str) {
    let applied = r
        .items
        .iter()
        .filter(|v| v["status"].text() == "applied")
        .count();
    let other = r.items.len() - applied;
    r.note = format!("Run {id}   {applied} applied   {other} incomplete");
    if other > 0 {
        r.code = 3;
    }
    if r.items.iter().any(unresolved) {
        r.note += "
Inspect this run with reporapi history show RUN_ID. Do not retry an uncertain write.";
    }
}

fn prune(dir: &Path, account: u64) -> Result<()> {
    for (i, f) in runs(dir)?.iter().enumerate() {
        if (i >= 100
            || f.metadata()?
                .modified()?
                .elapsed()
                .is_ok_and(|t| t.as_secs() > 30 * DAY))
            && let Ok(run) = load_run(f, account)
            && now() >= run["run"]["plan"]["expires"].num()?
            && !run["results"].list()?.iter().any(unresolved)
        {
            std::fs::remove_file(f)?;
        }
    }
    Ok(())
}

pub fn execute(
    api: &mut Api,
    s: &Scope,
    p: &J,
    root: &Path,
    source: Option<&Path>,
) -> Result<Report> {
    validate(api, s, p)?;
    let actions = p["plan"]["actions"].list()?;
    let source = readme_source(p, source)?;
    ensure(!actions.is_empty(), "Nothing to apply.")?;
    check(&api.stop)?;
    let dir = history_dir(root, &api.user)?;
    let _lock = store::lock(&dir)?;
    let id = p["digest"].s()?;
    let path = dir.join(format!("{id}.json"));
    if path.try_exists()? {
        return Err(Error::Other(
            "This plan was already attempted. Check history and make a new plan.",
        ));
    }
    let plan_review = plan_report(p, SCHEMA, "Reviewed")?;
    let mut r = Report::new(s.label(&api.user));
    r.scope.put("plan", &plan_review.scope["plan"]);
    r.failures = plan_review.failures;
    r.code = plan_review.code;
    for a in actions {
        let mut row = a.clone();
        row.put("status", "skipped");
        r.items.push(row)
    }
    let expires = p["plan"]["expires"].num()?;
    persist(&path, p, &r.items, true)?;
    let mut attempted = false;
    for (i, a) in actions.iter().enumerate() {
        api.stop.advance(i + 1, actions.len());
        let result = prepare_write(api, s, a, expires, source);
        let requests = api.requests;
        let result = match result {
            Ok(write) => {
                r.items[i].put("status", "pending");
                persist(&path, p, &r.items, false)?;
                dispatch(api, a, write, expires)
            }
            Err(e) => Err(e),
        };
        let dispatched = api.requests > requests;
        attempted |= dispatched;
        let mut stop = false;
        let mut cancelled = false;
        match result {
            Ok(receipt) => {
                r.items[i].put("status", "applied");
                if receipt != J::Null {
                    r.items[i].put("receipt", receipt)
                }
            }
            Err(e) => {
                let status = match e {
                    Error::Conflict => "conflict",
                    Error::Auth | Error::Rate(_) => {
                        stop = true;
                        "failed"
                    }
                    Error::Denied | Error::Missing | Error::Rejected => "failed",
                    _ if dispatched => {
                        stop = true;
                        reconcile(api, s, a, &mut r.items[i]);
                        "uncertain"
                    }
                    Error::Cancel => {
                        stop = true;
                        cancelled = true;
                        "skipped"
                    }
                    Error::Network | Error::Data => {
                        stop = true;
                        "failed"
                    }
                    _ => "failed",
                };
                r.items[i].put("status", status);
                r.items[i].put("error", e.to_string())
            }
        }
        r.items[i].put("time", utc(now()));
        persist(&path, p, &r.items, false)?;
        if stop {
            if cancelled && !attempted {
                return Err(Error::Cancel);
            }
            break;
        }
    }
    prune(&dir, api.user["id"].num()?)?;
    summarize(&mut r, id);
    Ok(r)
}

pub fn history(api: &mut Api, s: &Scope, root: &Path, id: Option<&str>) -> Result<Report> {
    let dir = history_dir(root, &api.user)?;
    let _guard = store::lock(&dir)?;
    let mut r = Report::new(s.label(&api.user));
    let paths = if let Some(id) = id {
        ensure(hex(id, 64), "Supply the complete run ID.")?;
        vec![dir.join(format!("{id}.json"))]
    } else {
        runs(&dir)?
    };
    for path in paths {
        let v = load_run(&path, api.user["id"].num()?)?;
        let p = &v["run"];
        let d = &p["plan"];
        if d["scope"] != r.scope {
            if id.is_some() {
                return Err(Error::Denied);
            }
            continue;
        }
        let rows = v["results"].list()?;
        if let Some(id) = id {
            api.check_sensitive_data(&v)?;
            r.items = rows.to_vec();
            let mut changed = false;
            for (a, row) in d["actions"].list()?.iter().zip(&mut r.items) {
                if unresolved(row) {
                    reconcile(api, s, a, row);
                    changed = true;
                }
            }
            if changed {
                persist(&path, p, &r.items, false)?;
            }
            summarize(&mut r, id);
        } else {
            r.items.push(obj!(
                "run_id" => &p["digest"],
                "updated" => utc(v["updated"].num()?),
                "targets" => rows.len(),
                "applied" => rows.iter().filter(|v| v["status"].text() == "applied").count(),
                "uncertain" => rows.iter().filter(|row| unresolved(row)).count(),
            ))
        }
    }
    Ok(r)
}

pub fn history_status(api: &Api, root: &Path) -> Result<Report> {
    let dir = history_dir(root, &api.user)?;
    let _guard = store::lock(&dir)?;
    let mut count = 0usize;
    let mut oldest = None::<u64>;
    let mut bytes = 0u64;
    let mut kept = 0usize;
    let mut unreadable = 0usize;
    for path in runs(&dir)? {
        bytes = bytes.saturating_add(path.metadata()?.len());
        count += 1;
        match load_run(&path, api.user["id"].num()?) {
            Ok(run) => {
                let created = run["run"]["plan"]["created"].num()?;
                oldest = Some(oldest.map_or(created, |t| t.min(created)));
                kept += usize::from(run["results"].list()?.iter().any(unresolved));
            }
            Err(_) => unreadable += 1,
        }
    }
    let mut r = Report::one(obj!(
        "account" => &api.user["login"],
        "runs" => count,
        "oldest" => oldest.map(utc),
        "bytes" => bytes,
        "unresolved_runs" => kept,
        "unreadable_runs" => unreadable,
    ));
    r.note = "Completed runs are pruned after 30 days or beyond the 100 most recent runs once the plan expires. Unresolved and unreadable runs are kept.".into();
    if unreadable > 0 {
        r.code = 3;
    }
    Ok(r)
}

pub fn history_clear(api: &Api, root: &Path, include_unresolved: bool) -> Result<Report> {
    let dir = history_dir(root, &api.user)?;
    let _guard = store::lock(&dir)?;
    let mut removed = 0usize;
    let mut kept = 0usize;
    let mut unreadable = 0usize;
    let mut failed = 0usize;
    for path in runs(&dir)? {
        let Ok(run) = load_run(&path, api.user["id"].num()?) else {
            unreadable += 1;
            continue;
        };
        if !include_unresolved && run["results"].list()?.iter().any(unresolved) {
            kept += 1;
        } else if std::fs::remove_file(path).is_ok() {
            removed += 1;
        } else {
            failed += 1;
        }
    }
    let mut r = Report::one(obj!(
        "account" => &api.user["login"],
        "removed_runs" => removed,
        "retained_unresolved_runs" => kept,
        "retained_unreadable_runs" => unreadable,
        "removal_failures" => failed,
    ));
    if kept + unreadable + failed > 0 {
        r.code = 3;
        r.note = "Some runs were kept. Inspect history status before trying again.".into();
    }
    Ok(r)
}

fn inverse(api: &mut Api, s: &Scope, root: &Path, id: &str) -> Result<J> {
    let mut actions = vec![];
    for row in history(api, s, root, Some(id))?.items {
        if row["status"].text() != "applied" || row["operation"].text() == "readme" {
            continue;
        }
        let r = target_identity(api, s, &row)?;
        let kind = row["operation"].s()?;
        if row["default_branch"] != J::Null && r["default_branch"] != row["default_branch"] {
            return Err(Error::Conflict);
        }
        writable(&r, kind)?;
        if observed(api, &row, &r)? != "after" {
            return Err(Error::Conflict);
        }
        actions.push(action(
            actions.len() + 1,
            &r,
            kind,
            row["after"].clone(),
            row["before"].clone(),
        ));
    }
    ensure(
        !actions.is_empty(),
        "No eligible metadata or topic changes.",
    )?;
    seal(s.label(&api.user), actions, vec![])
}
#[test]
fn topic_rules() {
    let j = J::from(vec!["rust"]);
    let a = vec!["CLI".into()];
    assert_eq!(
        topic_edit(&j, Topic::Add, &a).unwrap().display(),
        "cli, rust"
    );
    assert_eq!(topic_edit(&j, Topic::Remove, &a).unwrap(), j);
    assert_eq!(topic_edit(&j, Topic::Replace, &a).unwrap().display(), "cli");
    assert!(topics(&J::from(vec!["a b"])).is_err());
    assert!(topics(&J::from((0..21).map(|i| i.to_string()).collect::<Vec<_>>())).is_err())
}
