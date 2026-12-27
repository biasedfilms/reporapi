use crate::*;
use clap::{Args, Parser, Subcommand, ValueEnum};
#[derive(Parser, Clone)]
#[command(
    name = "reporapi",
    version,
    about = "Manage GitHub repositories from one terminal.",
    after_help = "No command opens the keyboard workspace. Changes are previews until apply.\nScope defaults to your public, active, non-fork repositories."
)]
pub struct Cli {
    #[command(flatten)]
    pub scope: Scope,
    #[arg(long, global = true, value_enum, default_value = "text")]
    pub format: Format,
    /// Write a new file. Existing files are never replaced.
    #[arg(long, global = true)]
    pub output: Option<PathBuf>,
    /// Use cached public metadata only. Supply the cached login with --account.
    #[arg(long, global = true)]
    pub offline: bool,
    #[arg(long, global = true, requires = "offline")]
    pub account: Option<String>,
    #[command(subcommand)]
    pub op: Option<Op>,
}
#[derive(Args, Clone, Default)]
pub struct Scope {
    /// Include only this accessible owner.
    #[arg(long, global = true)]
    pub owner: Option<String>,
    #[arg(long, global = true, value_enum, default_value = "public")]
    pub visibility: Visibility,
    #[arg(long, global = true)]
    pub include_forks: bool,
    #[arg(long, global = true)]
    pub include_archived: bool,
}
#[derive(Clone, Copy, ValueEnum, Default, PartialEq, Debug)]
pub enum Visibility {
    #[default]
    Public,
    Private,
    Internal,
    All,
}
#[derive(Clone, Copy, ValueEnum, Default, PartialEq, Debug)]
pub enum Sort {
    #[default]
    Name,
    Pushed,
    Stars,
    Language,
}
#[derive(Clone, Copy, ValueEnum, Default, PartialEq)]
pub enum Format {
    #[default]
    Text,
    Json,
    Csv,
    Markdown,
}
#[derive(Clone, Copy, ValueEnum, PartialEq)]
pub enum Kind {
    Repos,
    Audit,
    Traffic,
    Scan,
}
#[derive(Clone, Copy, ValueEnum, PartialEq)]
pub enum Topic {
    Add,
    Remove,
    Replace,
}
#[derive(Clone, Copy, ValueEnum, PartialEq, Default)]
pub enum Period {
    #[default]
    Day,
    Week,
}
#[derive(Clone, Copy, ValueEnum, PartialEq)]
pub enum Grade {
    Info,
    Warning,
    Error,
}
#[derive(Args, Clone, Default)]
pub struct Filter {
    #[arg(long, value_enum, default_value = "name")]
    pub sort: Sort,
    #[arg(long, default_value = "")]
    pub search: String,
    #[arg(long)]
    pub language: Option<String>,
    /// Match repositories with an explicitly empty topic list.
    #[arg(long)]
    pub missing_topics: bool,
    #[arg(long)]
    pub missing_description: bool,
    /// Match repositories without a detected SPDX license.
    #[arg(long)]
    pub missing_license: bool,
    #[arg(long)]
    pub missing_homepage: bool,
    #[arg(long)]
    pub min_stars: Option<u64>,
    #[arg(long)]
    pub max_stars: Option<u64>,
    /// Match repositories last pushed to at least this many days ago.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=36_500))]
    pub inactive_days: Option<u64>,
    /// Match a fork state. Use --include-forks to broaden scope.
    #[arg(long, value_enum)]
    pub fork: Option<BoolFilter>,
    /// Match an archive state. Use --include-archived to broaden scope.
    #[arg(long, value_enum)]
    pub archived: Option<BoolFilter>,
    /// Run audit checks and show repositories with this status.
    #[arg(long,value_parser=["pass","fail","unknown"])]
    pub audit_result: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum BoolFilter {
    Yes,
    No,
}
#[derive(Args, Clone, Default)]
pub struct Targets {
    /// Repeat for each target. Bare names require --owner.
    #[arg(long = "repo", conflicts_with = "all")]
    pub repos: Vec<String>,
    /// Select the full current scope.
    #[arg(long)]
    pub all: bool,
}
#[derive(Args, Clone, Default)]
pub struct Preview {
    /// Preview only (the default).
    #[arg(long)]
    pub dry_run: bool,
    /// Save a change set for a later apply.
    #[arg(long)]
    pub save_plan: Option<PathBuf>,
}
#[derive(Args, Clone, Default)]
pub struct Fields {
    #[arg(long, conflicts_with = "clear_description")]
    pub description: Option<String>,
    #[arg(long)]
    pub clear_description: bool,
    #[arg(long, conflicts_with = "clear_homepage")]
    pub homepage: Option<String>,
    #[arg(long)]
    pub clear_homepage: bool,
}
#[derive(Subcommand, Clone)]
pub enum Op {
    /// Check the active identity or sign in via GitHub CLI.
    #[command(subcommand)]
    Auth(Auth),
    /// Browse repositories in scope.
    List(#[command(flatten)] Filter),
    /// Summarize repository list metadata for the selected scope.
    Summary,
    /// Check local installation, credential providers and API connectivity.
    Doctor,
    /// Write a shell completion script to stdout.
    Completions { shell: clap_complete::Shell },
    /// Display repository metadata and known permissions.
    Inspect { repo: String },
    /// Compare two repositories and their traffic totals.
    Compare { first: String, second: String },
    /// Preview a topic union, subtraction or complete replacement.
    Topics {
        action: Topic,
        #[arg(required = true)]
        topics: Vec<String>,
        #[command(flatten)]
        targets: Targets,
        #[command(flatten)]
        preview: Preview,
    },
    /// Preview description and homepage edits.
    #[command(subcommand)]
    Metadata(Metadata),
    /// Read or preview a README change.
    #[command(subcommand)]
    Readme(Readme),
    /// Check repository metadata and documentation.
    Audit {
        #[command(flatten)]
        targets: Targets,
        #[arg(long)]
        fail_on: Option<Grade>,
    },
    /// Inspect a committed snapshot for possible secrets.
    Scan {
        #[command(flatten)]
        targets: Targets,
        #[arg(long,conflicts_with_all=["repos","all"])]
        local: Option<PathBuf>,
        #[arg(long)]
        fail_on: Option<Grade>,
    },
    /// Show the available 14-day UTC traffic window.
    Traffic {
        repo: String,
        #[arg(long, default_value = "day")]
        per: Period,
    },
    /// Show recent commits and releases.
    Activity { repo: String },
    /// Save a report to a new file using --output.
    Export {
        kind: Kind,
        #[command(flatten)]
        targets: Targets,
        #[arg(long, default_value = "day")]
        per: Period,
    },
    /// Revalidate and execute a saved plan. Requires approval.
    Apply {
        plan: PathBuf,
        #[arg(long)]
        yes: bool,
        /// Explicitly select the local README source for a README plan.
        #[arg(long)]
        source: Option<PathBuf>,
    },
    /// Inspect a saved plan without making any changes.
    #[command(subcommand)]
    Plan(Plan),
    /// Inspect runs or prepare a reversal.
    #[command(subcommand)]
    History(History),
    /// Inspect or remove cached public metadata.
    #[command(subcommand)]
    Cache(Cache),
}
#[derive(Subcommand, Clone)]
pub enum Plan {
    /// Show exact saved changes, timestamps and local integrity status.
    Show { file: PathBuf },
    /// Validate a saved plan locally or check current GitHub state.
    Check {
        file: PathBuf,
        /// Check authenticated account, scope and remote state.
        #[arg(long, conflicts_with = "offline")]
        online: bool,
    },
}
#[derive(Subcommand, Clone)]
pub enum Auth {
    /// Check identity without changing credentials.
    Status,
    /// Open GitHub CLI login for github.com.
    Login,
}
#[derive(Subcommand, Clone)]
pub enum Metadata {
    /// Set or explicitly clear fields.
    Set {
        #[command(flatten)]
        fields: Fields,
        #[command(flatten)]
        targets: Targets,
        #[command(flatten)]
        preview: Preview,
    },
}
#[derive(Subcommand, Clone)]
pub enum Readme {
    /// Print the default README as safe text.
    Show { repo: String },
    /// Diff a local UTF-8 file. Use --create with --path only for a missing README.
    Update {
        repo: String,
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        message: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, requires = "path")]
        create: bool,
        #[arg(long, requires = "create")]
        path: Option<String>,
        #[command(flatten)]
        preview: Preview,
    },
}
#[derive(Subcommand, Clone)]
pub enum History {
    /// Summarize recent runs for this account.
    List,
    /// Inspect outcomes and reconcile incomplete records.
    Show { id: String },
    /// Show storage and retention for the authenticated account.
    Status,
    /// Remove local history for the authenticated account. Requires --yes.
    Clear {
        #[arg(long)]
        yes: bool,
        /// Also discard interrupted and uncertain runs and their recovery records.
        #[arg(long, requires = "yes")]
        include_unresolved: bool,
    },
    /// Preview reversal of successfully applied topics or metadata.
    Revert {
        id: String,
        #[command(flatten)]
        preview: Preview,
    },
}
#[derive(Subcommand, Clone)]
pub enum Cache {
    /// Show public snapshot age and identity.
    Status,
    /// Remove public snapshots for all cached accounts.
    Clear,
}
