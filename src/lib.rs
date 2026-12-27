#![forbid(unsafe_code)]

#[macro_use]
mod json;
use json::J;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use thiserror::Error;
use time::OffsetDateTime;

#[derive(Error, Debug)]
enum Error {
    #[error("Invalid input. {0}")]
    Invalid(&'static str),
    #[error("Invalid or incomplete data. Refresh or recreate the file.")]
    Data,
    #[error("File operation failed ({0:?}). Check the path and permissions.")]
    File(std::io::ErrorKind),
    #[error(
        "GitHub credentials unavailable or rejected. Check GH_TOKEN and GITHUB_TOKEN, or run reporapi auth login."
    )]
    Auth,
    #[error("Access denied. Check repository access, endpoint permissions and SSO.")]
    Denied,
    #[error("Not found or inaccessible. Verify the repository and token access.")]
    Missing,
    #[error("Conflict. Refresh and preview the change again.")]
    Conflict,
    #[error("GitHub rejected the request. Check values and branch rules.")]
    Rejected,
    #[error("GitHub rate limit. Retry in {0} seconds.")]
    Rate(u64),
    #[error("Connection unavailable. Check your network and GitHub status.")]
    Network,
    #[error("Cancelled. Check history for any completed requests.")]
    Cancel,
    #[error("{0}")]
    Other(&'static str),
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::File(e.kind())
    }
}
type Result<T> = std::result::Result<T, Error>;
fn ensure(ok: bool, why: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::Invalid(why)) }
}
fn now() -> u64 {
    OffsetDateTime::now_utc().unix_timestamp().max(0) as u64
}
fn utc(s: u64) -> String {
    let Ok(t) = OffsetDateTime::from_unix_timestamp(s as i64) else {
        return "unknown".into();
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        t.year(),
        t.month() as u8,
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}
#[derive(Clone, Default)]
struct Stop {
    cancel: Arc<AtomicBool>,
    progress: Arc<std::sync::atomic::AtomicUsize>,
    total: Arc<std::sync::atomic::AtomicUsize>,
}
impl Stop {
    fn advance(&self, index: usize, count: usize) {
        self.total.store(count, Ordering::Relaxed);
        self.progress.store(index, Ordering::Relaxed);
    }
}
impl std::ops::Deref for Stop {
    type Target = AtomicBool;
    fn deref(&self) -> &AtomicBool {
        &self.cancel
    }
}
fn check(stop: &Stop) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        Err(Error::Cancel)
    } else {
        Ok(())
    }
}
mod api;
mod cli;
mod doctor;
mod report;
mod security;
mod store;
use api::Api;
use cli::*;
use report::Report;
mod explorer;
mod filter;
mod insights;
mod plan;
mod readme;
mod scan;
mod service;

use clap::{CommandFactory, Parser};
use std::io::{IsTerminal, Write};
fn entry(cli: Cli) -> Result<u8> {
    let stop = Stop::default();
    #[cfg(unix)]
    for sig in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(sig, stop.cancel.clone())?;
    }
    if cli.op.is_none() {
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            Cli::command().print_help()?;
            return Ok(0);
        }
        return tui::start(cli, stop);
    }
    if let Some(Op::Completions { shell }) = cli.op {
        let mut script = Vec::new();
        clap_complete::generate(shell, &mut Cli::command(), "reporapi", &mut script);
        if let Some(path) = &cli.output {
            let text = std::str::from_utf8(&script).map_err(|_| Error::Data)?;
            store::save(path, text, false)?;
        } else {
            std::io::stdout().write_all(&script)?;
        }
        return Ok(0);
    }
    match &cli.op {
        Some(
            Op::Topics { targets, .. }
            | Op::Metadata(Metadata::Set { targets, .. })
            | Op::Audit { targets, .. }
            | Op::Export { targets, .. }
            | Op::Scan {
                local: None,
                targets,
                ..
            },
        ) if !targets.all && targets.repos.is_empty() => {
            return Err(Error::Invalid("Supply --repo OWNER/REPO or --all."));
        }
        _ => {}
    }
    if matches!(cli.op, Some(Op::Export { .. })) {
        ensure(cli.output.is_some(), "Export needs --output FILE.")?
    }
    if matches!(cli.op, Some(Op::Readme(_))) {
        ensure(
            matches!(cli.format, Format::Json | Format::Text),
            "Use text or JSON for README content.",
        )?
    }
    if matches!(
        cli.op,
        Some(Op::Apply { .. } | Op::History(History::Clear { .. }))
    ) {
        ensure(
            cli.output.is_none(),
            "Redirect stdout to save the result of an apply or history clear.",
        )?
    }
    if cli.scope.visibility != Visibility::Public {
        eprintln!(
            "Private metadata may appear in output, plans and history. Keep these files private."
        )
    }
    let view = match &cli.op {
        Some(Op::Doctor) => doctor::run(store::root(), cli.offline, &stop)?.into(),
        Some(Op::Plan(
            Plan::Show { file }
            | Plan::Check {
                file,
                online: false,
            },
        )) => service::inspect_plan(file)?.into(),
        _ => service::operate(&cli, &store::root()?, stop, None)?,
    };
    let data = view.render(cli.format);
    if let Some(path) = cli.output {
        store::save(&path, &data, false)?
    } else {
        std::io::stdout().write_all(data.as_bytes())?
    }
    Ok(view.report.code)
}
pub fn launch() -> u8 {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) if e.use_stderr() => {
            eprintln!("Invalid arguments. Use reporapi --help or COMMAND --help.");
            return 2;
        }
        Err(e) => {
            let _ = e.print();
            return 0;
        }
    };
    match entry(cli) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("reporapi: {e}");
            match e {
                Error::Cancel => 5,
                Error::Invalid(_) => 2,
                Error::Conflict => 3,
                _ => 1,
            }
        }
    }
}

mod tui;
