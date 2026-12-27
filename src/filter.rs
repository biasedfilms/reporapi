use crate::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub enum Field {
    Description,
    Topics,
    License,
    Homepage,
}

impl Field {
    pub fn missing(self, repo: &J) -> Option<bool> {
        let key = match self {
            Self::Description => "description",
            Self::Topics => "topics",
            Self::License => "license",
            Self::Homepage => "homepage",
        };
        let value = repo.map().ok()?.get(key)?;
        match self {
            Self::Topics => value.list().ok().map(<[J]>::is_empty),
            Self::License if repo["license_known"].flag().ok() != Some(true) => None,
            Self::License if value.text() == "NOASSERTION" => Some(true),
            _ if *value == J::Null => Some(true),
            _ => value.s().ok().map(|text| text.trim().is_empty()),
        }
    }
}

pub fn pushed_at(repo: &J) -> Option<u64> {
    let date = OffsetDateTime::parse(
        repo["pushed_at"].s().ok()?,
        &time::format_description::well_known::Rfc3339,
    )
    .ok()?;
    date.unix_timestamp().try_into().ok()
}

impl Filter {
    pub fn validate(&self, scope: &Scope) -> Result<()> {
        ensure(
            self.inactive_days
                .is_none_or(|days| (1..=36_500).contains(&days)),
            "Enter an inactivity threshold from 1 to 36500 days.",
        )?;
        ensure(
            !self
                .min_stars
                .zip(self.max_stars)
                .is_some_and(|(min, max)| min > max),
            "--min-stars must be at most --max-stars.",
        )?;
        ensure(
            self.fork != Some(BoolFilter::Yes) || scope.include_forks,
            "Use --include-forks with --fork yes.",
        )?;
        ensure(
            self.archived != Some(BoolFilter::Yes) || scope.include_archived,
            "Use --include-archived with --archived yes.",
        )
    }

    pub fn matches_metadata(&self, repo: &J, timestamp: u64) -> bool {
        let state = |choice, value: &J| match choice {
            None => true,
            Some(choice) => value.flag().ok() == Some(choice == BoolFilter::Yes),
        };
        let star_match = match (self.min_stars, self.max_stars) {
            (None, None) => true,
            (min, max) => repo["stars"].num().is_ok_and(|value| {
                min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max)
            }),
        };
        star_match
            && state(self.fork, &repo["fork"])
            && state(self.archived, &repo["archived"])
            && [
                (self.missing_description, Field::Description),
                (self.missing_topics, Field::Topics),
                (self.missing_license, Field::License),
                (self.missing_homepage, Field::Homepage),
            ]
            .into_iter()
            .all(|(required, field)| !required || field.missing(repo) == Some(true))
            && self.inactive_days.is_none_or(|days| {
                pushed_at(repo)
                    .and_then(|date| timestamp.checked_sub(date))
                    .is_some_and(|age| age / 86_400 >= days)
            })
    }
}

pub fn summary(mut report: Report) -> Report {
    let repos = std::mem::take(&mut report.items);
    let mut rows = vec![];
    let mut metric = |name: &str, value: Option<u64>, unknown: usize| {
        let value = value.filter(|_| repos.is_empty() || unknown < repos.len());
        rows.push(obj!("metric" => name, "value" => value, "unknown" => unknown));
        if unknown > 0 || value.is_none() {
            report.code = 3;
        }
    };
    metric("repositories", Some(repos.len() as u64), 0);
    metric(
        "active repositories",
        Some(
            repos
                .iter()
                .filter(|r| r["archived"].flag().ok() == Some(false))
                .count() as u64,
        ),
        repos
            .iter()
            .filter(|r| r["archived"].flag().is_err())
            .count(),
    );
    for (key, label) in [("stars", "total stars"), ("forks", "total forks")] {
        let mut values = repos.iter().filter_map(|r| r[key].num().ok());
        let unknown = repos.len() - values.clone().count();
        metric(label, values.try_fold(0u64, u64::checked_add), unknown);
    }
    for (label, field) in [
        ("missing descriptions", Field::Description),
        ("missing topics", Field::Topics),
        ("without detected licenses", Field::License),
    ] {
        let (mut missing, mut unknown) = (0, 0);
        for repo in &repos {
            match field.missing(repo) {
                Some(true) => missing += 1,
                None => unknown += 1,
                Some(false) => {}
            }
        }
        metric(label, Some(missing), unknown);
    }
    let mut distribution = BTreeMap::new();
    let (mut unspecified, mut unknown) = (0usize, 0usize);
    for repo in &repos {
        match repo.map().ok().and_then(|fields| fields.get("language")) {
            Some(J::Str(language)) if !language.is_empty() => {
                *distribution.entry(language).or_insert(0usize) += 1;
            }
            Some(J::Null) => unspecified += 1,
            _ => unknown += 1,
        }
    }
    for (language, count) in distribution {
        rows.push(obj!("metric" => "language", "language" => language.as_str(), "value" => count));
    }
    if unspecified > 0 || unknown > 0 {
        rows.push(obj!("metric" => "language", "language" => J::Null, "value" => unspecified, "unknown" => unknown));
        if unknown > 0 {
            report.code = 3;
        }
    }
    report.items = rows;
    if report.code == 3 {
        report
            .note
            .push_str("   Partial coverage. Counts use available metadata.");
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_filters_compose_and_do_not_match_unknowns() {
        let filter = Filter {
            missing_description: true,
            missing_topics: true,
            missing_license: true,
            missing_homepage: true,
            min_stars: Some(2),
            max_stars: Some(5),
            inactive_days: Some(2),
            fork: Some(BoolFilter::No),
            archived: Some(BoolFilter::No),
            ..Filter::default()
        };
        let mut row = obj!(
            "description" => J::Null, "homepage" => "", "topics" => Vec::<J>::new(),
            "license" => "NOASSERTION", "license_known" => true, "stars" => 5u64,
            "pushed_at" => "1970-01-02T00:00:00Z", "fork" => false, "archived" => false
        );
        assert!(filter.matches_metadata(&row, 3 * 86_400));
        assert!(!filter.matches_metadata(&row, 3 * 86_400 - 1));
        row.put("topics", J::Null);
        assert!(!filter.matches_metadata(&row, 3 * 86_400));
        assert!(!filter.matches_metadata(&obj!(), 3 * 86_400));
    }

    #[test]
    fn summary_marks_unknown_metadata_without_counting_it_as_missing() {
        let report = summary(Report::one(obj!(
            "archived" => false, "stars" => 2u64, "forks" => 3u64, "description" => J::Null,
            "topics" => Vec::<J>::new(), "license" => J::Null, "license_known" => false,
            "language" => "Rust"
        )));
        assert_eq!(report.code, 3);
        let metric = |name| {
            report
                .items
                .iter()
                .find(|r| r["metric"].text() == name)
                .unwrap()
        };
        assert_eq!(metric("total stars")["value"].num().unwrap(), 2);
        assert_eq!(metric("missing descriptions")["value"].num().unwrap(), 1);
        assert_eq!(metric("without detected licenses")["value"], J::Null);
        assert_eq!(
            metric("without detected licenses")["unknown"]
                .num()
                .unwrap(),
            1
        );
        assert_eq!(metric("language")["language"].text(), "Rust");
    }
}
