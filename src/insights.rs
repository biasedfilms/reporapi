use crate::{security::*, store::Config, *};
fn date(s: &str) -> Option<u64> {
    let mut parts = s.split('T').next()?.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = time::Month::try_from(parts.next()?.parse::<u8>().ok()?).ok()?;
    let day = parts.next()?.parse().ok()?;
    Some(
        time::Date::from_calendar_date(year, month, day)
            .ok()?
            .midnight()
            .assume_utc()
            .unix_timestamp()
            .max(0) as u64,
    )
}
pub fn audit(api: &mut Api, r: &mut Report, v: &J, cfg: &Config) -> Result<()> {
    let name = v["repo"].s()?;
    let enabled = |key: &str| !cfg.disabled.iter().any(|k| k.text() == key);
    let mut add = |key: &str, severity: &str, status: &str, evidence: &str, fix: &str| {
        if !enabled(key) {
            return;
        }
        if status == "unknown" {
            r.code = 3
        }
        r.items.push(obj!(
            "repo" => name,
            "check" => key,
            "severity" => severity,
            "status" => status,
            "evidence" => evidence,
            "fix" => if status=="pass"{""}else{fix}))
    };
    for (k, fix) in [
        ("description", "Add a short description."),
        ("topics", "Add relevant topics."),
        ("homepage", "Add a project URL if useful."),
        ("default_branch", "Create or select a default branch."),
        ("license", "Review the license file and its detection."),
    ] {
        let known = if k == "license" {
            v["license_known"].flag().unwrap_or(false)
        } else if k == "topics" {
            v[k].list().is_ok()
        } else {
            v.map()?
                .get(k)
                .is_some_and(|val| *val == J::Null || val.s().is_ok())
        };
        let present = if k == "topics" {
            v[k].list().is_ok_and(|a| !a.is_empty())
        } else {
            !v[k].text().trim().is_empty()
        };
        let (status, evidence) = if !known {
            ("unknown", "No reliable API value")
        } else if k == "license" && v[k].text() == "NOASSERTION" {
            ("fail", "GitHub did not identify the license")
        } else if present {
            ("pass", "Present")
        } else {
            ("fail", "Missing or empty")
        };
        add(
            k,
            if k == "homepage" { "info" } else { "warning" },
            status,
            evidence,
            fix,
        )
    }
    let age = crate::filter::pushed_at(v)
        .and_then(|t| now().checked_sub(t))
        .map(|s| s / 86400);
    add(
        "inactivity",
        "info",
        match age {
            None => "unknown",
            Some(n) if n >= cfg.days => "fail",
            _ => "pass",
        },
        &age.map_or("No push date".into(), |d| {
            format!("{d} days since push, threshold {} days", cfg.days)
        }),
        "Review maintenance plans if relevant.",
    );
    if enabled("readme") {
        let branch = v["default_branch"].text();
        let (status, detail) = if branch.is_empty() {
            ("unknown", "Default branch unavailable")
        } else {
            match readme::fetch(api, name, branch) {
                Ok(d) if d.body.trim().is_empty() => ("fail", "Empty README"),
                Ok(_) => ("pass", "README found"),
                Err(Error::Missing) => {
                    match api.get(&format!("/repos/{name}/contents?ref={}", encode(branch))) {
                        Ok(j) if j.list().is_ok() => {
                            ("fail", "No preferred README returned on accessible branch")
                        }
                        _ => ("unknown", "Branch inaccessible"),
                    }
                }
                Err(_) => ("unknown", "README unavailable"),
            }
        };
        add(
            "readme",
            "warning",
            status,
            detail,
            "Check Contents access and README location.",
        )
    }
    Ok(())
}
pub fn traffic(api: &mut Api, r: &mut Report, name: &str, per: Period) -> Result<()> {
    let per = if per == Period::Day { "day" } else { "week" };
    for k in ["views", "clones"] {
        let data = match api.get(&format!("/repos/{name}/traffic/{k}?per={per}")) {
            Ok(x) => x,
            Err(e) => {
                r.fail(&format!("{name} {k}"), &e);
                continue;
            }
        };
        let row = |v: &J, date: &str| -> Result<J> {
            Ok(obj!(
                    "repo" => name,
                    "metric" => k,
                    "utc" => date,
                    "per" => per,
                    "count" => v["count"].num()?,
                    "uniques" => v["uniques"].num()?))
        };
        r.items.push(row(&data, "14-day total")?);
        for b in data[k].list()? {
            let t = b["timestamp"].s()?;
            if !t.ends_with('Z') || date(t).is_none() {
                return Err(Error::Data);
            }
            r.items.push(row(b, t)?)
        }
    }
    r.note = format!("UTC   as of {}   Uniques are per window.", utc(r.at));
    Ok(())
}
pub fn compare(api: &mut Api, s: &Scope, left: &str, right: &str) -> Result<Report> {
    let mut rows = vec![];
    let mut r = Report::new(s.label(&api.user));
    for name in [left, right] {
        let mut item = explorer::inspect(api, s, name)?;
        let mut t = Report::new(J::Null);
        traffic(api, &mut t, item["repo"].s()?, Period::Day)?;
        if t.code != 0 {
            r.code = 3;
            r.failures.extend(t.failures)
        }
        for b in t.items.iter().filter(|v| v["utc"].text() == "14-day total") {
            for k in ["count", "uniques"] {
                item.put(&format!("{}_{}", b["metric"].text(), k), &b[k])
            }
        }
        rows.push(item)
    }
    ensure(
        rows[0]["id"] != rows[1]["id"],
        "Choose two different repositories.",
    )?;
    for k in [
        "repo",
        "language",
        "stars",
        "forks",
        "open_issues_including_prs",
        "pushed_at",
        "license",
        "topics",
        "views_count",
        "views_uniques",
        "clones_count",
        "clones_uniques",
    ] {
        r.items
            .push(obj!("metric" => k, "left" => &rows[0][k], "right" => &rows[1][k]))
    }
    r.note = format!("Traffic over 14 days   {}", utc(r.at));
    Ok(r)
}
pub fn activity(api: &mut Api, r: &mut Report, v: &J) -> Result<()> {
    let name = v["repo"].s()?;
    r.items.push(sanitize(v));
    for k in ["commits", "releases"] {
        for page in 1..=2 {
            let res = match api.request(
                "GET",
                &format!("/repos/{name}/{k}?per_page=10&page={page}"),
                None,
                None,
            ) {
                Ok(x) => x,
                Err(e) => {
                    r.fail(k, &e);
                    break;
                }
            };
            let list = res.value.list()?;
            if list.is_empty() && page == 1 {
                r.items
                    .push(obj!("repo" => name, "type" => k, "status" => "none"))
            }
            for row in list {
                r.items.push(if k == "commits" {
                    obj!(
                        "repo" => name,
                        "commit" => row["sha"].s()?,
                        "date" => &row["commit"]["committer"]["date"])
                } else {
                    obj!(
                        "repo" => name,
                        "release" => protect(row["tag_name"].s()?),
                        "date" => &row["published_at"])
                })
            }
            if !res.next {
                break;
            }
        }
    }
    r.note = "Latest 20 commits and 20 releases at most.".into();
    Ok(())
}
