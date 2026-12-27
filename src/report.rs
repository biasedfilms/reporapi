use crate::{security::*, *};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn column(value: &str, width: usize) -> String {
    let mut text = String::new();
    let truncated = value.width() > width;
    let limit = width - usize::from(truncated);
    let mut columns = 0;
    for grapheme in value.graphemes(true) {
        let next = columns + grapheme.width();
        if next > limit {
            break;
        }
        text.push_str(grapheme);
        columns = next;
    }
    if truncated {
        text.push('…');
        columns += 1;
    }
    text.extend(std::iter::repeat_n(' ', width - columns));
    text
}
#[derive(Clone, Default)]
pub struct Report {
    pub scope: J,
    pub items: Vec<J>,
    pub failures: Vec<J>,
    pub code: u8,
    pub note: String,
    pub at: u64,
    pub compact: bool,
}
impl Report {
    pub fn new(scope: J) -> Self {
        Self {
            scope,
            at: now(),
            ..Default::default()
        }
    }
    pub fn one(item: J) -> Self {
        let mut r = Self::new(J::Null);
        r.items.push(item);
        r
    }
    pub fn fail(&mut self, target: &str, e: &Error) {
        self.failures
            .push(obj!("target" => protect(target), "error" => e.to_string()));
        self.code = 3;
    }
    pub fn policy(&mut self, grade: Option<Grade>) {
        if self.code == 0
            && let Some(g) = grade
            && self.items.iter().any(|v| {
                let n = match v["severity"].text() {
                    "error" => 3,
                    "warning" => 2,
                    "info" => 1,
                    _ => 0,
                };
                n > g as u8 && matches!(v["status"].text(), "fail" | "candidate")
            })
        {
            self.code = 4
        }
    }
    pub fn json(&self) -> J {
        let coverage = obj!(
            "rows" => self.items.len(),
            "partial" => self.code == 3,
            "note" => self.note.as_str(),
        );
        obj!(
            "schema" => 1u64,
            "timestamp" => utc(self.at),
            "scope" => &self.scope,
            "items" => self.items.clone(),
            "coverage" => coverage,
            "failures" => self.failures.clone(),
        )
    }
    pub fn render(&self, f: Format) -> String {
        let data = sanitize(&self.json());
        if f == Format::Json {
            return format!("{data}\n");
        }
        let items = data["items"].list().unwrap_or_default();
        let failures = data["failures"].list().unwrap_or_default();
        if f == Format::Text {
            let mut text = String::new();
            let scope = &data["scope"];
            if scope["account"]["login"].s().is_ok() {
                text += &format!(
                    "{} / {}   {}   {}   {}\n",
                    scope["account"]["login"].text(),
                    scope["owner"].text(),
                    scope["visibility"].text(),
                    if scope["forks"].flag().unwrap_or(false) {
                        "including forks"
                    } else {
                        "non-forks"
                    },
                    if scope["archived"].flag().unwrap_or(false) {
                        "including archived"
                    } else {
                        "active"
                    }
                );
            } else if self.scope != J::Null {
                text.push_str(&format!("{}\n", data["scope"].display()))
            }
            if !self.note.is_empty() {
                text.push_str(&format!("{}\n", data["coverage"]["note"].text()))
            }
            for item in items.iter().chain(failures) {
                if let Ok(m) = item.map() {
                    if self.compact && m.contains_key("repo") {
                        text += &format!(
                            "{} {} {:>7}   {}\n",
                            column(&item["repo"].display(), 36),
                            column(&item["language"].display(), 11),
                            match item["stars"].num() {
                                Ok(stars) if stars > 9_999_999 => ">9.99M".into(),
                                Ok(stars) => stars.to_string(),
                                Err(_) => "-".into(),
                            },
                            item["pushed_at"].text().split('T').next().unwrap_or("")
                        );
                        continue;
                    }
                    if m.contains_key("action_id") {
                        text += &format!(
                            "\n{}   {}   {}\n",
                            item["repo"].display(),
                            item["operation"].display(),
                            item["status"].text()
                        );
                        text += &format!(
                            "  Before  {}\n  After   {}\n",
                            item["before"], item["after"]
                        );
                        for key in ["time", "receipt", "reconciliation", "observed_at", "error"] {
                            if let Some(v) = m.get(key) {
                                text += &format!("  {key}  {}\n", v.display())
                            }
                        }
                        continue;
                    }
                    if m.contains_key("metric") && m.contains_key("left") {
                        text += &format!(
                            "{:<25}  {:<26}  {}\n",
                            item["metric"].display(),
                            item["left"].display(),
                            item["right"].display()
                        );
                        continue;
                    }
                    if m.contains_key("metric") && m.contains_key("value") {
                        let label = match m.get("language") {
                            Some(J::Null) => "Language / unspecified".to_owned(),
                            Some(language) => format!("Language / {}", language.display()),
                            None => item["metric"].display(),
                        };
                        text += &format!("{label:<28} {}", item["value"].display());
                        if let Ok(unknown) = item["unknown"].num()
                            && unknown > 0
                        {
                            text += &format!("   ({unknown} unknown)");
                        }
                        text.push('\n');
                        continue;
                    }
                    let mut fields = vec![];
                    for k in ["repo", "target", "operation", "rule", "check", "status"] {
                        if let Some(v) = m.get(k) {
                            fields.push(v.display())
                        }
                    }
                    for (k, v) in m {
                        if !["repo", "target", "operation", "rule", "check", "status"]
                            .contains(&k.as_str())
                        {
                            fields.push(format!("{k}  {}", v.display()))
                        }
                    }
                    text.push_str(&fields.join("   "));
                    text.push('\n')
                } else {
                    text.push_str(&item.display());
                    text.push('\n')
                }
            }
            if items.is_empty() && failures.is_empty() {
                text.push_str("No results.\n")
            }
            return text;
        }
        let mut keys = std::collections::BTreeSet::new();
        for v in items.iter().chain(failures) {
            if let Ok(m) = v.map() {
                keys.extend(m.keys().cloned())
            }
        }
        let mut header = vec![
            "timestamp".to_owned(),
            "scope".into(),
            "partial".into(),
            "coverage".into(),
        ];
        header.extend(keys.iter().cloned());
        let csv = f == Format::Csv;
        let row = |a: Vec<String>| {
            let cells = a
                .into_iter()
                .map(|s| {
                    if csv {
                        let prefix = if s.trim_start().starts_with(['=', '+', '-', '@']) {
                            "'"
                        } else {
                            ""
                        };
                        format!("\"{prefix}{}\"", s.replace('"', "\"\""))
                    } else {
                        s.chars()
                            .flat_map(|c| {
                                if "\\|<>\x60[]*_!&~".contains(c) {
                                    vec!['\\', c]
                                } else {
                                    vec![c]
                                }
                            })
                            .collect()
                    }
                })
                .collect::<Vec<_>>();
            if csv {
                cells.join(",") + "\r\n"
            } else {
                format!("| {} |\n", cells.join(" | "))
            }
        };
        let mut out = row(header.clone());
        if !csv {
            out += &row(vec!["---".into(); header.len()])
        }
        for v in items.iter().chain(failures) {
            let mut vals = vec![
                utc(self.at),
                data["scope"].display(),
                (self.code == 3).to_string(),
                data["coverage"]["note"].display(),
            ];
            vals.extend(keys.iter().map(|k| v[k].display()));
            out += &row(vals)
        }
        out
    }
}
#[test]
fn escaping() {
    let r = Report::one(obj!("repo" => "=bad,\"\x1b", "text" => "a|b"));
    assert!(r.render(Format::Csv).contains("\"'=bad,\"\" "));
    assert!(r.render(Format::Markdown).contains("a\\|b"));
    assert!(!r.render(Format::Text).contains('\x1b'));
    assert!(J::parse(&r.render(Format::Json)).is_ok())
}
