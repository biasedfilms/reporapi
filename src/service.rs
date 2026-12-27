use crate::{explorer::*, store::Config, *};
use std::{
    io::{BufRead, IsTerminal, Read, Write},
    sync::mpsc,
};
#[derive(Default)]
pub struct View {
    pub report: Report,
    pub detail: String,
    pub plan: Option<J>,
}
impl From<Report> for View {
    fn from(report: Report) -> Self {
        Self {
            report,
            ..Self::default()
        }
    }
}
impl View {
    pub fn render(&self, f: Format) -> String {
        if f == Format::Text && !self.detail.is_empty() && self.plan.is_none() {
            return self.detail.clone();
        }
        if !self.detail.is_empty() && f == Format::Json {
            let mut j = security::sanitize(&self.report.json());
            j.put("text", self.detail.as_str());
            return format!("{j}\n");
        }
        let mut out = self.report.render(f);
        if f == Format::Text {
            out += &self.detail
        }
        out
    }
}
fn bundle(
    api: &mut Api,
    s: &Scope,
    t: &Targets,
    k: Kind,
    per: Period,
    root: &Path,
    cfg: &Config,
) -> Result<Report> {
    let mut r = targets(api, s, t, root)?;
    if k == Kind::Repos {
        return Ok(r);
    }
    let targets = std::mem::take(&mut r.items);
    let count = targets.len();
    for (i, v) in targets.into_iter().enumerate() {
        api.stop.advance(i + 1, count);
        let name = v["repo"].s()?;
        if check(&api.stop).is_err() {
            r.fail(name, &Error::Cancel);
            break;
        }
        let res = match k {
            Kind::Audit => insights::audit(api, &mut r, &v, cfg),
            Kind::Scan => scan::remote(api, s, &mut r, &v, cfg),
            Kind::Traffic => insights::traffic(api, &mut r, name, per),
            Kind::Repos => Ok(()),
        };
        if let Err(e) = res {
            r.fail(name, &e)
        }
    }
    if k == Kind::Audit {
        r.note = format!(
            "{} checks   {} failed   {} unknown",
            r.items.len(),
            r.items
                .iter()
                .filter(|v| v["status"].text() == "fail")
                .count(),
            r.items
                .iter()
                .filter(|v| v["status"].text() == "unknown")
                .count()
        )
    }
    Ok(r)
}
fn list(mut r: Report, mut api: Option<&mut Api>, f: &Filter, cfg: &Config) -> Result<Report> {
    filter(&mut r.items, f);
    if let Some(status) = &f.audit_result {
        let api = api
            .as_mut()
            .ok_or(Error::Other("Audit filtering requires a connection."))?;
        for v in std::mem::take(&mut r.items) {
            check(&api.stop)?;
            let mut checks = Report::default();
            insights::audit(api, &mut checks, &v, cfg)?;
            if checks.code != 0 {
                r.code = 3
            }
            let has = |k: &str| checks.items.iter().any(|v| v["status"].text() == k);
            if has(status) && (status != "pass" || (!has("unknown") && !has("fail"))) {
                r.items.push(v)
            }
        }
    }
    r.compact = true;
    Ok(r)
}
pub fn operate(cli: &Cli, root: &Path, stop: Stop, approved: Option<&J>) -> Result<View> {
    operate_bound(cli, root, stop, approved, None, None)
}
pub fn inspect_plan(path: &Path) -> Result<Report> {
    plan::inspect(&store::load(path, 1 << 20)?)
}
fn account_api(stop: Stop, expected: Option<&J>) -> Result<Api> {
    let api = Api::open(stop)?;
    if expected.is_some_and(|user| *user != api.user) {
        return Err(Error::Other("Account changed. Press R to reload."));
    }
    Ok(api)
}

fn confirm_apply(report: &Report, diff: &str, stop: &Stop) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err(Error::Cancel);
    }
    eprint!(
        "{}{}\nType apply to confirm: ",
        report.render(Format::Text),
        diff
    );
    std::io::stderr().flush()?;
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new().spawn(move || {
        let mut line = String::new();
        let result = std::io::stdin().lock().take(64).read_line(&mut line);
        let _ = send.send(result.map(|_| matches!(line.as_str(), "apply\n" | "apply\r\n")));
    })?;
    loop {
        check(stop)?;
        match receive.recv_timeout(Duration::from_millis(50)) {
            Ok(Ok(true)) => return check(stop),
            Ok(Ok(false)) | Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::Cancel),
            Ok(Err(error)) => return Err(error.into()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}
pub fn operate_bound(
    cli: &Cli,
    root: &Path,
    stop: Stop,
    approved: Option<&J>,
    expected: Option<&J>,
    source: Option<&Path>,
) -> Result<View> {
    let s = &cli.scope;
    let op = cli.op.as_ref().ok_or(Error::Data)?;
    if let Some(owner) = &s.owner {
        ensure(
            security::name(owner) && !security::risky(owner),
            "Invalid owner.",
        )?
    }
    if let Op::Cache(kind) = op {
        return Ok(cache(root, matches!(kind, Cache::Clear))?.into());
    }
    if let Op::List(f) = op {
        f.validate(s)?;
    }
    if !cli.offline {
        match op {
            Op::History(History::Status) => {
                let api = account_api(stop, expected)?;
                return Ok(plan::history_status(&api, root)?.into());
            }
            Op::History(History::Clear {
                yes,
                include_unresolved,
            }) => {
                if !yes {
                    return Err(Error::Cancel);
                }
                let api = account_api(stop, expected)?;
                return Ok(plan::history_clear(&api, root, *include_unresolved)?.into());
            }
            Op::Plan(Plan::Check { file, online: true }) => {
                let p = store::load(file, 1 << 20)?;
                let mut api = account_api(stop, expected)?;
                return Ok(plan::check_online(&mut api, s, &p)?.into());
            }
            _ => {}
        }
    }
    let cfg = Config::read(root)?;
    if cli.offline {
        ensure(approved.is_none(), "Offline mode is read-only.")?;
        if !matches!(
            op,
            Op::List(_)
                | Op::Summary
                | Op::Inspect { .. }
                | Op::Export {
                    kind: Kind::Repos,
                    targets: Targets { all: true, .. },
                    ..
                }
        ) {
            return Err(Error::Other(
                "Offline browsing supports list, summary, inspect and export repos --all.",
            ));
        }
        let mut r = offline(root, s, cli.account.as_deref())?;
        match op {
            Op::List(f) => r = list(r, None, f, &cfg)?,
            Op::Summary => r = filter::summary(r),
            Op::Inspect { repo } => {
                let full = s.full(repo)?;
                r.items
                    .retain(|i| i["repo"].text().eq_ignore_ascii_case(&full));
                if r.items.is_empty() {
                    return Err(Error::Missing);
                }
            }
            Op::Export {
                kind: Kind::Repos,
                targets,
                ..
            } if targets.all => {}
            _ => return Err(Error::Data),
        }
        return Ok(r.into());
    }
    match op {
        Op::Auth(Auth::Login) => {
            api::login()?;
            return Ok(
                Report::one(obj!("status" => "Login finished. Run reporapi auth status.")).into(),
            );
        }
        Op::Scan {
            local: Some(path),
            fail_on,
            ..
        } => {
            let mut r = scan::local(path, &cfg, &stop)?;
            r.policy(*fail_on);
            return Ok(r.into());
        }
        _ => {}
    }
    let mut api = account_api(stop, expected)?;
    if let Some(owner) = &s.owner {
        api.check_sensitive_text(owner)?;
    }
    if let Some(p) = approved {
        return Ok(plan::execute(&mut api, s, p, root, source)?.into());
    }
    online(&mut api, cli, op, root, &cfg)
}
pub fn online(api: &mut Api, cli: &Cli, op: &Op, root: &Path, cfg: &Config) -> Result<View> {
    let s = &cli.scope;
    let r = match op {
        Op::Auth(Auth::Status) => Report::one(obj!(
                "account" => &api.user,
                "source" => api.source,
                "permissions" => "Checked per repository and endpoint")),
        Op::List(f) => list(browse(api, s, root)?, Some(api), f, cfg)?,
        Op::Summary => filter::summary(browse(api, s, root)?),
        Op::Inspect { repo } => Report::one(inspect(api, s, repo)?),
        Op::Compare { first, second } => insights::compare(api, s, first, second)?,
        Op::Topics { preview, .. }
        | Op::Metadata(Metadata::Set { preview, .. })
        | Op::Readme(Readme::Update { preview, .. })
        | Op::History(History::Revert { preview, .. }) => {
            let p = plan::build(api, s, op, root)?;
            let source = match op {
                Op::Readme(Readme::Update { file, .. }) => Some(file.as_path()),
                _ => None,
            };
            let (mut report, detail) = plan::review(api, s, &p, source)?;
            if !report.items.is_empty() {
                let source_flag = if source.is_some() {
                    " --source FILE"
                } else {
                    ""
                };
                if let Some(path) = &preview.save_plan {
                    store::save(path, &p.to_string(), false)?;
                    report.note +=
                        &format!("   Saved. Review with reporapi apply PLAN{source_flag}.");
                } else {
                    report.note += &format!(
                        "   Preview only. Use --save-plan FILE, then reporapi apply PLAN{source_flag}."
                    );
                }
            }
            return Ok(View {
                report,
                detail,
                plan: Some(p),
            });
        }
        Op::Apply {
            plan: path,
            source,
            yes,
        } => {
            let p = store::load(path, 1 << 20)?;
            let (report, diff) = plan::review(api, s, &p, source.as_deref())?;
            if report.items.is_empty() {
                return Ok(report.into());
            }
            if !yes {
                confirm_apply(&report, &diff, &api.stop)?;
            }
            plan::execute(api, s, &p, root, source.as_deref())?
        }
        Op::Readme(Readme::Show { repo }) => {
            let r = inspect(api, s, repo)?;
            let d = readme::fetch(api, r["repo"].s()?, r["default_branch"].s()?)?;
            return Ok(View {
                report: Report::one(obj!("repo" => &r["repo"], "path" => d.path, "sha" => d.sha)),
                detail: readme::safe(&d.body)?,
                plan: None,
            });
        }
        Op::History(History::List) => plan::history(api, s, root, None)?,
        Op::History(History::Show { id }) => plan::history(api, s, root, Some(id))?,
        Op::Audit { targets, fail_on }
        | Op::Scan {
            targets,
            fail_on,
            local: None,
        } => {
            let kind = if matches!(op, Op::Audit { .. }) {
                Kind::Audit
            } else {
                Kind::Scan
            };
            let mut r = bundle(api, s, targets, kind, Period::Day, root, cfg)?;
            r.policy(*fail_on);
            r
        }
        Op::Traffic { repo, per } => {
            let v = inspect(api, s, repo)?;
            let mut r = Report::new(s.label(&api.user));
            insights::traffic(api, &mut r, v["repo"].s()?, *per)?;
            r
        }
        Op::Activity { repo } => {
            let v = inspect(api, s, repo)?;
            let mut r = Report::new(s.label(&api.user));
            insights::activity(api, &mut r, &v)?;
            r
        }
        Op::Export { kind, targets, per } => bundle(api, s, targets, *kind, *per, root, cfg)?,
        _ => return Err(Error::Data),
    };
    Ok(r.into())
}
