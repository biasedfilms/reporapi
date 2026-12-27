use crate::{
    security::{clean, protect},
    service::View,
    *,
};
use crossterm::event::{self, Event, KeyCode as Key, KeyEventKind, KeyModifiers};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};
use std::{
    collections::BTreeSet,
    sync::mpsc::{self, Receiver},
    time::Instant,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
const FILTERS: &str = "Filters
  1 Missing description   2 Missing topics
  3 No detected license   4 Missing homepage
  l Language    m Min stars    M Max stars
  i Inactive days    F Fork state    a Archived state
  s Cycle sort    x Clear filters    Esc Close";
const HELP: &str = "Browse
  j k / arrows   Move     Enter   Details
  Space   Select    b   Review    z   Clear selection
  /   Search    f   Filter and sort    R   Refresh
  a   Audit    s   Scan    c   Compare two selected
  t   Topics    e   Description or homepage
  r   README    u   Update README    v   Traffic
  w   Weekly traffic    d   Recent activity
  h   History    H   Inspect run    U   Preview reversal
  x   Export view    L   GitHub CLI login
  Actions use selected rows or the focused repository.
  README and insights use only the focused repository.
  Scope flags are set at launch. Offline is read-only.

Review
  Scroll with arrows or Page Up / Down. A opens confirmation.
  Esc closes without applying. Ctrl+C stops after any in-flight write.
  q returns to the list or exits. ? opens this guide.";
#[derive(Clone, Copy, PartialEq)]
enum Input {
    Search,
    Language,
    MinStars,
    MaxStars,
    Inactivity,
    Topics,
    AddTopics,
    RemoveTopics,
    ReplaceTopics,
    Edit,
    Description,
    Homepage,
    Doc,
    Check,
    Scan,
    Apply,
    Export,
    Run,
    Revert,
}
impl Input {
    fn label(self) -> &'static str {
        match self {
            Self::Search => "Search",
            Self::Language => "Primary language (empty clears filter)",
            Self::MinStars => "Minimum stars (empty clears filter)",
            Self::MaxStars => "Maximum stars (empty clears filter)",
            Self::Inactivity => "Days since last push (empty clears filter)",
            Self::Topics => "a Add topics   r Remove topics   p Replace topics",
            Self::AddTopics => "Topics to add (space separated)",
            Self::RemoveTopics => "Topics to remove (space separated)",
            Self::ReplaceTopics => "Replacement topics (space separated)",
            Self::Edit => "d Description   h Homepage   Esc Cancel",
            Self::Description => "Description (empty clears field)",
            Self::Homepage => "Homepage URL (empty clears field)",
            Self::Doc => "FILE | MESSAGE [ | CREATE PATH ]",
            Self::Check => "Audit: type selected or entire scope",
            Self::Scan => "Scan: type selected or entire scope",
            Self::Apply => "Confirm by typing apply",
            Self::Export => "New file (.json .csv .md .txt)",
            Self::Run => "Run ID",
            Self::Revert => "Run ID to reverse",
        }
    }
}
struct Job {
    rx: Receiver<Result<(View, String)>>,
    start: Instant,
    browse: bool,
    write: bool,
    export: bool,
    stop: Stop,
}
struct App {
    cli: Cli,
    root: PathBuf,
    base: Arc<Report>,
    rows: Vec<usize>,
    cursor: usize,
    selected: BTreeSet<u64>,
    view: Option<Arc<View>>,
    review_source: Option<PathBuf>,
    review_text: String,
    review_lines: Vec<std::ops::Range<usize>>,
    review_width: usize,
    filter_panel: bool,
    scroll: usize,
    prompt: Option<Input>,
    input: String,
    filter: Filter,
    status: String,
    job: Option<Job>,
    help: bool,
    quit: bool,
    color: bool,
}
fn input_text(text: &str) -> String {
    if ["GH_TOKEN", "GITHUB_TOKEN"]
        .into_iter()
        .any(|key| std::env::var(key).is_ok_and(|token| !token.is_empty() && text.contains(&token)))
    {
        "[redacted]".into()
    } else {
        protect(text)
    }
}
fn clip(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for g in s.graphemes(true) {
        used += g.width();
        if used > width {
            break;
        }
        out += g
    }
    out
}
fn wrap_ranges(text: &str, width: usize) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let mut start = 0;
        let mut columns = 0;
        for (index, grapheme) in body.grapheme_indices(true) {
            let size = grapheme.width();
            if columns + size > width && index > start {
                ranges.push(offset + start..offset + index);
                start = index;
                columns = 0;
            }
            columns += size;
        }
        ranges.push(offset + start..offset + body.len());
        offset += line.len();
    }
    ranges
}
fn details(item: &J) -> String {
    let mut out = String::new();
    if let Ok(m) = item.map() {
        for (k, v) in m {
            out += &format!("{k:<17} {}\n", v.display())
        }
    }
    out
}
impl App {
    fn new(cli: Cli, root: PathBuf) -> Self {
        let sort = store::read(&root.join("sort"), 24)
            .ok()
            .and_then(|s| sort(&s).ok())
            .unwrap_or_default();
        Self {
            cli,
            root,
            base: Arc::default(),
            rows: vec![],
            cursor: 0,
            selected: BTreeSet::new(),
            view: None,
            review_source: None,
            review_text: String::new(),
            review_lines: Vec::new(),
            review_width: 0,
            filter_panel: false,
            scroll: 0,
            prompt: None,
            input: String::new(),
            filter: Filter {
                sort,
                ..Default::default()
            },
            status: String::new(),
            job: None,
            help: false,
            quit: false,
            color: std::env::var_os("NO_COLOR").is_none(),
        }
    }
    fn schedule(&mut self, op: Op, plan: Option<J>) {
        let browse = matches!(op, Op::List(_));
        let write = plan.is_some();
        let source = match &op {
            Op::Readme(Readme::Update { file, .. }) => Some(file.clone()),
            Op::Apply { source, .. } => source.clone(),
            _ => None,
        };
        self.review_source = source.clone();
        let mut cli = self.cli.clone();
        cli.op = Some(op);
        let root = self.root.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let stop = Stop::default();
        let flag = stop.clone();
        let expected = self.base.scope["account"].clone();
        std::thread::spawn(move || {
            let result = service::operate_bound(
                &cli,
                &root,
                flag,
                plan.as_ref(),
                if browse { None } else { Some(&expected) },
                source.as_deref(),
            )
            .map(|v| {
                let text = if browse {
                    String::new()
                } else {
                    v.render(Format::Text)
                };
                (v, text)
            });
            let _ = tx.send(result);
        });
        self.job = Some(Job {
            rx,
            start: Instant::now(),
            browse,
            write,
            export: false,
            stop,
        });
        self.status.clear();
        self.view = None;
        self.scroll = 0
    }
    fn refresh(&mut self) {
        self.schedule(Op::List(Filter::default()), None)
    }
    fn receive(&mut self) -> bool {
        let Some(job) = &self.job else { return false };
        let res = match job.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(_) => Err(Error::Other("Worker stopped. Check history.")),
        };
        let browse = job.browse;
        let write = job.write;
        let export = job.export;
        let cancelled = job.stop.load(Ordering::Relaxed);
        self.job = None;
        if cancelled && !write && res.as_ref().map_or(true, |v| v.0.report.code != 3) {
            self.status = "Cancelled".into();
            return true;
        }
        match res {
            Ok((v, _)) if browse => {
                if self.base.scope != v.report.scope {
                    self.selected.clear()
                }
                self.base = Arc::new(v.report);
                let previous = self.selected.len();
                let ids: BTreeSet<_> = self
                    .base
                    .items
                    .iter()
                    .filter_map(|v| v["id"].num().ok())
                    .collect();
                self.selected.retain(|id| ids.contains(id));
                self.refilter();
                if previous > self.selected.len() {
                    self.status =
                        "Selection reduced by filters or refresh. Press b to review.".into()
                }
                if self.base.code == 3 {
                    self.status = "Partial results. Press ! for errors.".into()
                }
            }
            Ok(_) if export => self.status = "Export saved.".into(),
            Ok((v, text)) => {
                self.status = if write {
                    "Check history. R refreshes the list."
                } else if v.report.code == 3 {
                    "Partial results. See coverage and failures."
                } else {
                    ""
                }
                .into();
                self.set_view(v, text)
            }
            Err(e) => {
                self.status = e.to_string();
                if browse && matches!(e, Error::Auth) {
                    self.base = Arc::default();
                    self.selected.clear();
                    self.refilter()
                }
            }
        }
        true
    }
    fn set_view(&mut self, view: View, text: String) {
        self.view = Some(Arc::new(view));
        self.review_text = text;
        self.review_width = 0;
        self.scroll = 0;
    }
    fn refilter(&mut self) {
        let query = self.filter.search.to_lowercase();
        let timestamp = now();
        self.rows = self
            .base
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| explorer::matches_filter(item, &self.filter, &query, timestamp))
            .map(|(i, _)| i)
            .collect();
        self.rows
            .sort_by_cached_key(|&i| explorer::sort_key(&self.base.items[i], self.filter.sort));
        self.cursor = 0
    }
    fn filter_key(&mut self, key: Key) -> Result<()> {
        let choice = |state| match state {
            None => Some(BoolFilter::No),
            Some(BoolFilter::No) => Some(BoolFilter::Yes),
            Some(BoolFilter::Yes) => None,
        };
        let mut next = self.filter.clone();
        match key {
            Key::Esc | Key::Char('q' | 'f') => {
                self.filter_panel = false;
                self.scroll = 0;
            }
            Key::Char('1') => next.missing_description ^= true,
            Key::Char('2') => next.missing_topics ^= true,
            Key::Char('3') => next.missing_license ^= true,
            Key::Char('4') => next.missing_homepage ^= true,
            Key::Char('F') => {
                next.fork = if !self.cli.scope.include_forks && next.fork.is_some() {
                    None
                } else {
                    choice(next.fork)
                }
            }
            Key::Char('a') => {
                next.archived = if !self.cli.scope.include_archived && next.archived.is_some() {
                    None
                } else {
                    choice(next.archived)
                }
            }
            Key::Char('l') => {
                self.input(Input::Language);
                return Ok(());
            }
            Key::Char('m') => {
                self.input(Input::MinStars);
                return Ok(());
            }
            Key::Char('M') => {
                self.input(Input::MaxStars);
                return Ok(());
            }
            Key::Char('i') => {
                self.input(Input::Inactivity);
                return Ok(());
            }
            Key::Char('s') => {
                next.sort = match next.sort {
                    Sort::Name => Sort::Stars,
                    Sort::Stars => Sort::Pushed,
                    Sort::Pushed => Sort::Language,
                    Sort::Language => Sort::Name,
                };
                store::dir(&self.root)?;
                store::save(
                    &self.root.join("sort"),
                    &format!("{:?}", next.sort).to_lowercase(),
                    true,
                )?;
            }
            Key::Char('x') => {
                next = Filter {
                    search: next.search,
                    sort: next.sort,
                    ..Filter::default()
                }
            }
            _ => {
                self.scroll_key(key);
                return Ok(());
            }
        }
        next.validate(&self.cli.scope)?;
        self.filter = next;
        self.refilter();
        Ok(())
    }
    fn current(&self) -> Result<&J> {
        self.rows
            .get(self.cursor)
            .and_then(|&n| self.base.items.get(n))
            .ok_or(Error::Other(
                "No matching repository. Press / to search or R to refresh.",
            ))
    }
    fn hidden(&self) -> usize {
        self.selected.len().saturating_sub(
            self.rows
                .iter()
                .filter(|&&n| self.marked(&self.base.items[n]))
                .count(),
        )
    }
    fn marked(&self, r: &J) -> bool {
        r["id"].num().is_ok_and(|id| self.selected.contains(&id))
    }
    fn targets(&self) -> Result<Targets> {
        ensure(
            self.hidden() == 0,
            "Hidden selections. Press b to review or z to clear.",
        )?;
        let repos = if self.selected.is_empty() {
            vec![self.current()?["repo"].s()?.into()]
        } else {
            self.base
                .items
                .iter()
                .filter(|r| self.marked(r))
                .map(|v| v["repo"].text().to_owned())
                .collect()
        };
        Ok(Targets { repos, all: false })
    }
    fn input(&mut self, k: Input) {
        self.prompt = Some(k);
        let number = |value: Option<u64>| value.map_or_else(String::new, |n| n.to_string());
        self.input = match k {
            Input::Search => self.filter.search.clone(),
            Input::Language => self.filter.language.clone().unwrap_or_default(),
            Input::MinStars => number(self.filter.min_stars),
            Input::MaxStars => number(self.filter.max_stars),
            Input::Inactivity => number(self.filter.inactive_days),
            _ => String::new(),
        };
        self.status.clear()
    }
    fn submit(&mut self, k: Input) -> Result<()> {
        let raw = std::mem::take(&mut self.input);
        let text = raw.trim();
        self.prompt = None;
        let preview = Preview::default();
        let op = match k {
            Input::Search => {
                self.filter.search = text.into();
                self.refilter();
                return Ok(());
            }
            Input::Language | Input::MinStars | Input::MaxStars | Input::Inactivity => {
                let mut next = self.filter.clone();
                if k == Input::Language {
                    next.language = (!text.is_empty()).then(|| text.to_owned());
                } else {
                    let value = (!text.is_empty())
                        .then(|| text.parse::<u64>())
                        .transpose()
                        .map_err(|_| Error::Invalid("Enter a nonnegative whole number."))?;
                    match k {
                        Input::MinStars => next.min_stars = value,
                        Input::MaxStars => next.max_stars = value,
                        _ => next.inactive_days = value,
                    }
                }
                next.validate(&self.cli.scope)?;
                self.filter = next;
                self.refilter();
                return Ok(());
            }
            Input::Topics => {
                return Err(Error::Invalid(
                    "Press a, r or p to choose a topic operation.",
                ));
            }
            Input::AddTopics | Input::RemoveTopics | Input::ReplaceTopics => {
                let action = match k {
                    Input::AddTopics => Topic::Add,
                    Input::RemoveTopics => Topic::Remove,
                    _ => Topic::Replace,
                };
                let topics = text
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                ensure(!topics.is_empty(), "Supply a topic.")?;
                Op::Topics {
                    action,
                    topics,
                    targets: self.targets()?,
                    preview,
                }
            }
            Input::Edit => return Err(Error::Invalid("Press d or h to choose a field.")),
            Input::Description | Input::Homepage => {
                let mut fields = Fields::default();
                match (k, text.is_empty()) {
                    (Input::Description, true) => fields.clear_description = true,
                    (Input::Description, false) => fields.description = Some(text.into()),
                    (_, true) => fields.clear_homepage = true,
                    (_, false) => fields.homepage = Some(text.into()),
                }
                Op::Metadata(Metadata::Set {
                    fields,
                    targets: self.targets()?,
                    preview,
                })
            }
            Input::Doc => {
                let parts = text.split('|').map(str::trim).collect::<Vec<_>>();
                ensure(
                    (2..=3).contains(&parts.len()),
                    "Use FILE | MESSAGE or FILE | MESSAGE | README.md.",
                )?;
                Op::Readme(Readme::Update {
                    repo: self.current()?["repo"].s()?.into(),
                    file: parts[0].into(),
                    message: parts[1].into(),
                    branch: None,
                    path: parts.get(2).map(|s| s.to_string()),
                    create: parts.len() == 3,
                    preview,
                })
            }
            Input::Check | Input::Scan => {
                let targets = match text {
                    "selected" => self.targets()?,
                    "entire scope" => Targets {
                        all: true,
                        ..Default::default()
                    },
                    _ => return Err(Error::Cancel),
                };
                if k == Input::Scan {
                    Op::Scan {
                        targets,
                        local: None,
                        fail_on: None,
                    }
                } else {
                    Op::Audit {
                        targets,
                        fail_on: None,
                    }
                }
            }
            Input::Apply => {
                if text != "apply" {
                    return Err(Error::Cancel);
                }
                let plan = self
                    .view
                    .as_ref()
                    .and_then(|v| v.plan.clone())
                    .ok_or(Error::Data)?;
                self.schedule(
                    Op::Apply {
                        plan: PathBuf::new(),
                        source: self.review_source.clone(),
                        yes: false,
                    },
                    Some(plan),
                );
                return Ok(());
            }
            Input::Export => {
                let format = match Path::new(text).extension().and_then(|v| v.to_str()) {
                    Some("json") => Format::Json,
                    Some("csv") => Format::Csv,
                    Some("md") => Format::Markdown,
                    Some("txt") => Format::Text,
                    _ => return Err(Error::Invalid("Choose .json, .csv, .md or .txt.")),
                };
                let path = PathBuf::from(text);
                let view = self.view.clone();
                let base = Arc::clone(&self.base);
                let rows = self.rows.clone();
                let (tx, rx) = mpsc::sync_channel(1);
                let stop = Stop::default();
                let worker_stop = stop.clone();
                std::thread::spawn(move || {
                    let data = if let Some(view) = view {
                        view.render(format)
                    } else {
                        let items = rows.iter().map(|&i| base.items[i].clone()).collect();
                        let report = Report {
                            items,
                            scope: base.scope.clone(),
                            failures: base.failures.clone(),
                            note: base.note.clone(),
                            at: base.at,
                            code: base.code,
                            compact: base.compact,
                        };
                        report.render(format)
                    };
                    let result =
                        check(&worker_stop).and_then(|()| store::save(&path, &data, false));
                    let _ = tx.send(result.map(|()| (View::default(), String::new())));
                });
                self.job = Some(Job {
                    rx,
                    stop,
                    start: Instant::now(),
                    browse: false,
                    write: false,
                    export: true,
                });
                self.status.clear();
                return Ok(());
            }
            Input::Run => Op::History(History::Show { id: text.into() }),
            Input::Revert => Op::History(History::Revert {
                id: text.into(),
                preview,
            }),
        };
        self.schedule(op, None);
        Ok(())
    }
    fn key(&mut self, key: Key) -> Result<()> {
        use Key::*;
        if let Some(k) = self.prompt {
            if k == Input::Topics {
                match key {
                    Esc => self.prompt = None,
                    Char('a') => self.input(Input::AddTopics),
                    Char('r') => self.input(Input::RemoveTopics),
                    Char('p') => self.input(Input::ReplaceTopics),
                    _ => {}
                }
                return Ok(());
            }
            if k == Input::Edit {
                match key {
                    Esc => self.prompt = None,
                    Char('d') => self.input(Input::Description),
                    Char('h') => self.input(Input::Homepage),
                    _ => {}
                }
                return Ok(());
            }
            match key {
                Esc => {
                    self.prompt = None;
                    self.input.clear();
                    self.status.clear();
                }
                Enter => {
                    let text = self.input.clone();
                    if let Err(error) = self.submit(k) {
                        if matches!(error, Error::Invalid(_)) {
                            self.prompt = Some(k);
                            self.input = text;
                        }
                        return Err(error);
                    }
                    self.status.clear();
                }
                Backspace => {
                    self.input.pop();
                }
                Char(c) if !c.is_control() && self.input.len() < 4096 => self.input.push(c),
                _ => {}
            }
            return Ok(());
        }
        if self.filter_panel {
            return self.filter_key(key);
        }
        if self.help {
            if matches!(key, Esc | Char('q' | '?')) {
                self.help = false;
                self.scroll = 0
            } else {
                self.scroll_key(key)
            }
            return Ok(());
        }
        if key == Char('?') {
            self.help = true;
            self.scroll = 0;
            return Ok(());
        }
        if let Some(job) = &self.job {
            if matches!(key, Esc | Char('q')) {
                job.stop.store(true, Ordering::Relaxed);
                self.status = "Stopping after the current request.".into();
            } else if !job.write && self.view.is_none() {
                self.move_cursor(key);
            }
            return Ok(());
        }
        if key == Char('x') {
            self.input(Input::Export);
            return Ok(());
        }
        if let Some(view) = &self.view {
            match key {
                Esc | Char('q') => {
                    self.view = None;
                    self.scroll = 0
                }
                Char('A') if view.plan.is_some() && !view.report.items.is_empty() => {
                    self.input(Input::Apply)
                }
                _ => self.scroll_key(key),
            }
            return Ok(());
        }
        self.status.clear();
        match key {
            Char('q') => self.quit = true,
            Char(' ') => {
                let id = self.current()?["id"].num()?;
                if !self.selected.insert(id) {
                    self.selected.remove(&id);
                }
            }
            Char('z') => self.selected.clear(),
            Char('/') => self.input(Input::Search),
            Char('f') => {
                self.filter_panel = true;
                self.scroll = 0;
            }
            Char('R') => self.refresh(),
            Char('!') => {
                let report = Report {
                    scope: self.base.scope.clone(),
                    failures: self.base.failures.clone(),
                    note: self.base.note.clone(),
                    ..Report::default()
                };
                let text = report.render(Format::Text);
                self.set_view(report.into(), text);
            }
            Char('b') => {
                let mut r = Report::new(self.base.scope.clone());
                let visible: BTreeSet<_> = self.rows.iter().copied().collect();
                r.items = self.base.items.iter().enumerate().filter(|(_, v)| self.marked(v))
                    .map(|(i, v)| obj!("repo" => &v["repo"], "visibility" => &v["visibility"],
                        "selection" => if visible.contains(&i) { "visible" } else { "hidden by filters" }))
                    .collect();
                r.note = format!(
                    "Selection review   {} marked   {} hidden",
                    self.selected.len(),
                    self.hidden()
                );
                let text = r.render(Format::Text);
                self.set_view(r.into(), text);
            }
            Enter => {
                let v = self.current()?.clone();
                let text = details(&security::sanitize(&v));
                let view = View {
                    detail: text.clone(),
                    ..Report::one(v).into()
                };
                self.set_view(view, text);
            }
            _ if self.cli.offline => {
                self.move_cursor(key);
                if !matches!(
                    key,
                    Up | Down | Home | End | PageUp | PageDown | Char('j' | 'k')
                ) {
                    self.status = "Offline. Relaunch online for live actions.".into();
                }
            }
            Char('a') => self.input(Input::Check),
            Char('s') => self.input(Input::Scan),
            Char('t') => self.input(Input::Topics),
            Char('e') => self.input(Input::Edit),
            Char('u') => self.input(Input::Doc),
            Char('H') => self.input(Input::Run),
            Char('U') => self.input(Input::Revert),
            Char('h') => self.schedule(Op::History(History::List), None),
            Char('c') => {
                let t = self.targets()?;
                ensure(
                    t.repos.len() == 2,
                    "Select exactly two repositories with Space.",
                )?;
                self.schedule(
                    Op::Compare {
                        first: t.repos[0].clone(),
                        second: t.repos[1].clone(),
                    },
                    None,
                )
            }
            Char(c @ ('r' | 'v' | 'w' | 'd')) => {
                let repo = self.current()?["repo"].s()?.into();
                self.schedule(
                    match c {
                        'r' => Op::Readme(Readme::Show { repo }),
                        'd' => Op::Activity { repo },
                        _ => Op::Traffic {
                            repo,
                            per: if c == 'w' { Period::Week } else { Period::Day },
                        },
                    },
                    None,
                )
            }
            _ => self.move_cursor(key),
        }
        Ok(())
    }
    fn move_cursor(&mut self, key: Key) {
        use Key::*;
        match key {
            Up | Char('k') => self.cursor = self.cursor.saturating_sub(1),
            Down | Char('j') => {
                self.cursor = (self.cursor + 1).min(self.rows.len().saturating_sub(1))
            }
            PageDown => self.cursor = (self.cursor + 10).min(self.rows.len().saturating_sub(1)),
            PageUp => self.cursor = self.cursor.saturating_sub(10),
            Home => self.cursor = 0,
            End => self.cursor = self.rows.len().saturating_sub(1),
            _ => {}
        }
    }
    fn scroll_key(&mut self, k: Key) {
        match k {
            Key::Up | Key::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            Key::Down | Key::Char('j') => self.scroll = self.scroll.saturating_add(1),
            Key::PageDown => self.scroll = self.scroll.saturating_add(10),
            Key::PageUp => self.scroll = self.scroll.saturating_sub(10),
            Key::Home => self.scroll = 0,
            Key::End => self.scroll = usize::MAX,
            _ => {}
        }
    }
}
fn sort(s: &str) -> Result<Sort> {
    match s {
        "stars" => Ok(Sort::Stars),
        "language" => Ok(Sort::Language),
        "pushed" => Ok(Sort::Pushed),
        "name" => Ok(Sort::Name),
        _ => Err(Error::Invalid("Choose name, stars, language or pushed.")),
    }
}

fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let w = area.width;
    let h = area.height;
    if w < 44 || h < 10 {
        f.render_widget(
            Paragraph::new("Resize to 44 x 10   ? Help   q Quit").wrap(Wrap { trim: false }),
            area,
        );
        return;
    }
    let line = |y| Rect::new(1, y, w - 2, 1);
    let accent = if app.color {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default()
    }
    .add_modifier(Modifier::BOLD);
    let scope = &app.base.scope;
    let account = protect(scope["account"]["login"].text());
    let identity = if account.is_empty() {
        "Welcome".into()
    } else {
        format!(
            "{} / {}   {}",
            account,
            protect(scope["owner"].text()),
            protect(scope["visibility"].text())
        )
    };
    f.render_widget(
        Line::from(vec![
            Span::styled("reporapi   ", accent),
            Span::raw(identity),
        ]),
        line(0),
    );
    let state = if let Some(job) = &app.job {
        let n = job.stop.progress.load(Ordering::Relaxed);
        let total = job.stop.total.load(Ordering::Relaxed);
        let progress = if total > 0 {
            format!(" {n}/{total}")
        } else if n > 0 {
            format!(" page {n}")
        } else {
            String::new()
        };
        format!(
            "{}{progress}   {}s   Esc cancel",
            if job.write {
                "Applying"
            } else if job.export {
                "Exporting"
            } else {
                "Loading"
            },
            job.start.elapsed().as_secs()
        )
    } else {
        format!(
            "{}{}   {} marked / {} hidden   {} rows",
            if app.cli.offline { "Offline  " } else { "" },
            if app.base.at == 0 {
                "Waiting for data".into()
            } else if app.base.code == 3 {
                "Partial".into()
            } else if app.cli.offline && now().saturating_sub(app.base.at) > 300 {
                "Stale".into()
            } else {
                utc(app.base.at)
            },
            app.selected.len(),
            app.hidden(),
            app.rows.len()
        )
    };
    f.render_widget(Paragraph::new(state), line(1));
    let mut keys = if w < 70 {
        "Enter inspect  Space mark  / find  ?  q quit"
    } else {
        "Enter inspect   Space select   / search   f filter   ? keys   q quit"
    };
    if app.filter_panel {
        let ftr = &app.filter;
        let mark = |on| if on { "on" } else { "off" };
        let value = |n: Option<u64>| n.map_or("any".into(), |n| n.to_string());
        let state = |choice| match choice {
            Some(BoolFilter::Yes) => "yes",
            Some(BoolFilter::No) => "no",
            None => "any",
        };
        let text = format!(
            "{FILTERS}

Sort {:?}   {} matching
Missing: description {}, topics {}, license {}, homepage {}
Language {}   Stars {} to {}   Inactive {}
Fork {}   Archived {}",
            ftr.sort,
            app.rows.len(),
            mark(ftr.missing_description),
            mark(ftr.missing_topics),
            mark(ftr.missing_license),
            mark(ftr.missing_homepage),
            input_text(ftr.language.as_deref().unwrap_or("any")),
            value(ftr.min_stars),
            value(ftr.max_stars),
            value(ftr.inactive_days),
            state(ftr.fork),
            state(ftr.archived)
        );
        let pane = Rect::new(1, 3, w - 2, h - 6);
        let p = Paragraph::new(text).wrap(Wrap { trim: false });
        app.scroll = app.scroll.min(
            p.line_count(pane.width)
                .saturating_sub(pane.height as usize),
        );
        f.render_widget(p.scroll((app.scroll as u16, 0)), pane);
        keys = "Arrows scroll   Esc close";
    } else if app.help || app.view.is_some() {
        let pane = Rect::new(1, 3, w - 2, h - 6);
        if app.help {
            let p = Paragraph::new(HELP).wrap(Wrap { trim: false });
            app.scroll = app.scroll.min(
                p.line_count(pane.width)
                    .saturating_sub(pane.height as usize),
            );
            f.render_widget(p.scroll((app.scroll as u16, 0)), pane);
        } else {
            let width = usize::from(pane.width);
            if app.review_width != width {
                app.review_lines = wrap_ranges(&app.review_text, width);
                app.review_width = width;
            }
            let height = usize::from(pane.height);
            app.scroll = app
                .scroll
                .min(app.review_lines.len().saturating_sub(height));
            let lines = app
                .review_lines
                .iter()
                .skip(app.scroll)
                .take(height)
                .map(|range| Line::raw(&app.review_text[range.clone()]))
                .collect::<Vec<_>>();
            f.render_widget(Paragraph::new(lines), pane);
        }
        keys = if !app.help
            && app
                .view
                .as_ref()
                .is_some_and(|v| v.plan.is_some() && !v.report.items.is_empty())
        {
            "A apply   j/k scroll   x export   Esc cancel"
        } else {
            "j/k scroll   Esc back   ? keys"
        };
    } else if app.rows.is_empty() {
        let msg = if app.job.is_some() {
            "Loading repositories..."
        } else if app.base.scope == J::Null && app.cli.offline {
            "No cached workspace. Check reporapi cache status or refresh online."
        } else if app.base.scope == J::Null {
            "L sign in with GitHub CLI   R retry\nOr set GH_TOKEN before launch."
        } else if app.base.items.is_empty() {
            "No repositories in scope. Check filters or access."
        } else {
            "No matches. Press / to change search or f to review filters."
        };
        f.render_widget(
            Paragraph::new(msg).wrap(Wrap { trim: false }),
            Rect::new(1, 4, w - 2, h - 7),
        );
    } else {
        let width = if w >= 106 { w * 3 / 5 } else { w - 2 };
        let narrow = width < 65;
        let name_col = width as usize - if narrow { 12 } else { 32 };
        let row = |n| Rect::new(1, n, width, 1);
        let columns = |mark: &str, name: &str, lang: &str, stars: &str, pushed: &str| {
            let name = clip(name, name_col);
            let pad = " ".repeat(name_col.saturating_sub(name.width()));
            let mut text = format!("{mark} {name}{pad} {:>6}", clip(stars, 6));
            if !narrow {
                let lang = clip(lang, 9);
                text += &format!(
                    "  {lang}{} {}",
                    " ".repeat(9 - lang.width()),
                    clip(pushed, 10)
                )
            }
            text
        };
        f.render_widget(
            Paragraph::new(columns("  ", "Repository", "Language", "Stars", "Pushed"))
                .style(accent),
            row(3),
        );
        let height = (h - 7) as usize;
        let first = (app.cursor + 1).saturating_sub(height);
        for (i, &n) in app.rows.iter().enumerate().skip(first).take(height) {
            let v = &app.base.items[n];
            let focus = i == app.cursor;
            let mark = format!(
                "{}{}",
                if focus { ">" } else { " " },
                if app.marked(v) { "*" } else { " " }
            );
            let stars = v["stars"].num().map_or("-".into(), |x| {
                if x >= 1_000_000 {
                    ">999k".into()
                } else {
                    x.to_string()
                }
            });
            let mut p = Paragraph::new(columns(
                &mark,
                v["repo"].text(),
                v["language"].text(),
                &stars,
                v["pushed_at"].text(),
            ));
            if focus {
                p = p.style(Style::default().add_modifier(Modifier::REVERSED))
            }
            f.render_widget(p, row(4 + (i - first) as u16));
        }
        if w >= 106
            && let Ok(v) = app.current()
        {
            let right = Rect::new(width + 3, 3, w - width - 4, h - 6);
            let text = format!(
                "{}\n\n{}\n\n{}\n\nBranch    {}\nLicense   {}\nForks     {}\nOpen      {} incl. PRs\n\n{}",
                v["repo"].display(),
                v["description"].display(),
                v["topics"].display(),
                v["default_branch"].display(),
                v["license"].display(),
                v["forks"].display(),
                v["open_issues_including_prs"].display(),
                v["homepage"].display()
            );
            f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), right)
        }
    }
    if let Some(k) = app.prompt {
        f.render_widget(Paragraph::new(k.label()).style(accent), line(h - 3));
        let s = input_text(&app.input);
        let s = s
            .graphemes(true)
            .rev()
            .take((w - 6) as usize)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>();
        f.render_widget(
            Paragraph::new(format!("> {}_", clip(&s, (w - 6) as usize))),
            line(h - 2),
        );
        keys = if !app.status.is_empty() {
            &app.status
        } else if matches!(k, Input::Topics | Input::Edit) {
            "Esc cancel"
        } else {
            "Enter confirm   Esc cancel"
        }
    } else {
        let status = if !app.status.is_empty() {
            app.status.clone()
        } else if !app.filter.search.is_empty() {
            format!("Search   {}", input_text(&app.filter.search))
        } else if app.cli.scope.visibility != Visibility::Public {
            "Private data may appear in exports and history.".into()
        } else if w >= 70 {
            "a audit   s scan   t topics   e edit   r README   v traffic   b review".into()
        } else {
            "? all keys   q quit".into()
        };
        f.render_widget(
            Paragraph::new(status).wrap(Wrap { trim: false }),
            Rect::new(1, h - 3, w - 2, 2),
        )
    }
    f.render_widget(Paragraph::new(keys).style(accent), line(h - 1))
}
struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        ratatui::restore()
    }
}
pub fn start(cli: Cli, signal: Stop) -> Result<u8> {
    if std::env::var("TERM").is_ok_and(|s| s == "dumb") {
        return Err(Error::Other(
            "Use a terminal with cursor support or run reporapi list.",
        ));
    }
    let mut a = App::new(cli, store::root()?);
    let _restore = Restore;
    let mut terminal = ratatui::try_init()?;
    a.refresh();
    let mut dirty = true;
    let mut last = Instant::now();
    loop {
        if signal.load(Ordering::Relaxed) {
            a.quit = true
        }
        if a.quit {
            if let Some(job) = &a.job {
                job.stop.store(true, Ordering::Relaxed);
                if !job.write && !job.export {
                    break;
                }
            } else {
                break;
            }
        }
        dirty |= a.receive();
        if dirty || (a.job.is_some() && last.elapsed() >= Duration::from_secs(1)) {
            terminal.draw(|f| draw(f, &mut a))?;
            dirty = false;
            last = Instant::now()
        }
        if !event::poll(Duration::from_millis(if a.job.is_some() {
            30
        } else {
            250
        }))? {
            continue;
        }
        match event::read()? {
            Event::Resize(..) => dirty = true,
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                dirty = true;
                if k.code == Key::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
                    a.quit = true;
                    continue;
                }
                if k.code == Key::Char('L')
                    && a.prompt.is_none()
                    && a.view.is_none()
                    && !a.help
                    && !a.filter_panel
                    && a.job.is_none()
                    && !a.cli.offline
                {
                    ratatui::try_restore()?;
                    let result = api::login();
                    terminal = ratatui::try_init()?;
                    match result {
                        Ok(()) => a.refresh(),
                        Err(e) => a.status = e.to_string(),
                    }
                    continue;
                }
                if let Err(e) = a.key(k.code) {
                    a.status = clean(&e.to_string())
                }
            }
            _ => {}
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    fn demo() -> App {
        let cli = Cli::try_parse_from(["reporapi"]).unwrap();
        let mut a = App::new(cli, std::env::temp_dir().join("reporapi-fixture-unused"));
        let mut report = Report::new(
            obj!("account" => obj!("login" => "Demo"), "owner" => "Demo", "visibility" => "public"),
        );
        report.note = "Offline   Demo".into();
        report.items = vec![
            obj!(
                "repo" => "Demo/alpha",
                "id" => 1u64,
                "description" => "A small library for testing 漢字.",
                "topics" => vec!["rust","tools"],
                "stars" => 3u64,
                "language" => "Rust",
                "default_branch" => "main",
                "pushed_at" => "2026-09-12"),
            obj!("repo" => "Demo/beta", "id" => 2u64, "language" => "Swift"),
        ];
        a.base = Arc::new(report);
        a.refilter();
        a
    }
    #[test]
    fn focus_and_hidden_selection() {
        let mut a = demo();
        a.key(Key::Char(' ')).unwrap();
        a.key(Key::Char('/')).unwrap();
        for c in "qjk".chars() {
            a.key(Key::Char(c)).unwrap()
        }
        assert_eq!(a.input, "qjk");
        assert!(!a.quit);
        a.key(Key::Esc).unwrap();
        a.key(Key::Char('/')).unwrap();
        a.input = "beta".into();
        a.key(Key::Enter).unwrap();
        assert_eq!(a.hidden(), 1);
        assert!(a.targets().is_err());
        a.key(Key::Char('z')).unwrap();
        assert_eq!(a.targets().unwrap().repos, ["Demo/beta"]);
        a.key(Key::Enter).unwrap();
        assert!(a.view.is_some());
        a.key(Key::Esc).unwrap();
        assert!(a.view.is_none())
    }
    #[test]
    fn filter_controls_keep_hidden_marks() {
        let mut app = demo();
        app.key(Key::Char(' ')).unwrap();
        app.key(Key::Char('f')).unwrap();
        app.key(Key::Char('l')).unwrap();
        for c in "Swift".chars() {
            app.key(Key::Char(c)).unwrap();
        }
        app.key(Key::Enter).unwrap();
        assert_eq!(app.hidden(), 1);
        app.key(Key::Esc).unwrap();
        assert!(app.targets().is_err());
        assert_eq!(app.current().unwrap()["repo"].text(), "Demo/beta");
    }

    #[test]
    fn review_ranges_support_more_than_u16_lines() {
        let mut app = demo();
        let text = "界界界\n".repeat(66_000) + "last line";
        app.set_view(View::default(), text);
        app.key(Key::End).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert!(app.scroll > usize::from(u16::MAX));
        assert_eq!(
            &app.review_text[app.review_lines.last().unwrap().clone()],
            "last line"
        );
    }

    #[test]
    fn layouts() {
        for (w, h) in [(160, 45), (120, 35), (100, 30), (80, 24), (60, 16), (42, 8)] {
            let mut a = demo();
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| draw(f, &mut a)).unwrap();
            let screen = t
                .backend()
                .buffer()
                .content
                .chunks(w as usize)
                .map(|row| {
                    row.iter()
                        .map(|cell| cell.symbol())
                        .collect::<String>()
                        .trim_end()
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n");
            println!("{screen}");
            if w < 44 {
                assert!(screen.contains("Resize"))
            } else {
                assert!(screen.contains("Demo/alpha") && screen.contains("Enter inspect"));
                assert_eq!(screen.contains("A small library"), w >= 106)
            }
        }
        assert_eq!(clip("a漢字", 3), "a漢");
        assert_eq!(clip("e\u{301}x", 1), "e\u{301}");
    }
    #[test]
    #[ignore = "release benchmark"]
    fn large_filter() {
        let source = (0..10000)
            .rev()
            .map(|i| {
                obj!(
            "repo" => format!("Demo/project-{i:05}"),
            "language" => "Rust",
            "description" => "A small library",
            "stars" => i as usize,
            "topics" => vec!["tools","cli"])
            })
            .collect::<Vec<_>>();
        let mut samples = vec![];
        for _ in 0..30 {
            let mut items = source.clone();
            let start = Instant::now();
            explorer::filter(
                &mut items,
                &Filter {
                    sort: Sort::Stars,
                    search: "tools".into(),
                    ..Default::default()
                },
            );
            samples.push(start.elapsed().as_micros());
            assert_eq!(items.len(), 10000)
        }
        samples.sort();
        println!("filter and sort, n=30, p95 {} us", samples[28])
    }
}
