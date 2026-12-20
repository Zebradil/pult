//! Search predicates shared by the inbox and triage views (spec §11).

use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};
use jiff::{SignedDuration, Timestamp};

use crate::domain::{ConnectionId, PullState, Tier};
use crate::owners;
use crate::store::{AttentionItem, ProposalRow};

/// The searchable fields of either view.
#[derive(Debug, Clone, Copy)]
pub struct FilterRow<'a> {
    pub tier: Option<Tier>,
    pub repo: &'a str,
    pub kind: &'a str,
    pub reason: &'a str,
    pub rule: Option<&'a str>,
    pub state: Option<PullState>,
    pub unread: bool,
    pub updated_at: Timestamp,
    pub title: &'a str,
    pub connection: &'a str,
}

impl<'a> From<&'a AttentionItem> for FilterRow<'a> {
    fn from(row: &'a AttentionItem) -> Self {
        Self {
            tier: row.tier,
            repo: &row.repo.0,
            kind: row.kind.as_str(),
            reason: &row.reason,
            rule: row.rule.as_deref(),
            state: row.state,
            unread: row.unread,
            updated_at: row.updated_at,
            title: &row.title,
            connection: &row.connection.0,
        }
    }
}

impl<'a> From<&'a ProposalRow> for FilterRow<'a> {
    fn from(row: &'a ProposalRow) -> Self {
        Self {
            tier: Some(row.tier),
            repo: &row.repo.0,
            kind: row.kind.as_str(),
            reason: &row.reason,
            rule: Some(&row.rule),
            state: row.state,
            unread: row.unread,
            updated_at: row.updated_at,
            title: &row.title,
            connection: &row.connection.0,
        }
    }
}

/// An AND of filter terms. Each term can be negated and can accept alternative values.
#[derive(Debug, Clone, Default)]
pub struct RowFilter(Vec<(bool, Term)>);

#[derive(Debug, Clone)]
enum Term {
    Text(Vec<String>),
    Tier(Vec<Option<Tier>>),
    Repo(Vec<String>),
    Kind(Vec<String>),
    Reason(Vec<String>),
    Rule(Vec<String>),
    State(Vec<PullState>),
    Unread(Vec<bool>),
    Connection(Vec<String>),
    Age(Comparison, Vec<SignedDuration>),
}

#[derive(Debug, Clone, Copy)]
enum Comparison {
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

impl RowFilter {
    /// Repeatable command-line flags are ORed within each field, ANDed across fields.
    pub fn from_flags(
        tiers: &[Option<Tier>],
        repos: &[String],
        connections: &[ConnectionId],
    ) -> Self {
        let mut terms = Vec::new();
        if !tiers.is_empty() {
            terms.push((false, Term::Tier(tiers.to_vec())));
        }
        if !repos.is_empty() {
            terms.push((false, Term::Repo(repos.to_vec())));
        }
        if !connections.is_empty() {
            terms.push((
                false,
                Term::Connection(connections.iter().map(|id| id.0.clone()).collect()),
            ));
        }
        Self(terms)
    }

    pub fn matches(&self, row: FilterRow<'_>, now: Timestamp) -> bool {
        self.0
            .iter()
            .all(|(negated, term)| term.matches(row, now) != *negated)
    }
}

impl Term {
    fn matches(&self, row: FilterRow<'_>, now: Timestamp) -> bool {
        match self {
            Self::Text(values) => {
                let title = row.title.to_lowercase();
                let repo = row.repo.to_lowercase();
                values.iter().any(|v| title.contains(v) || repo.contains(v))
            }
            Self::Tier(values) => values.contains(&row.tier),
            Self::Repo(values) => values.iter().any(|v| owners::matches(v, row.repo)),
            Self::Kind(values) => values.contains(&row.kind.to_lowercase()),
            Self::Reason(values) => values.contains(&row.reason.to_lowercase()),
            Self::Rule(values) => row.rule.is_some_and(|r| values.contains(&r.to_lowercase())),
            Self::State(values) => row.state.is_some_and(|s| values.contains(&s)),
            Self::Unread(values) => values.contains(&row.unread),
            Self::Connection(values) => values.iter().any(|v| v == row.connection),
            Self::Age(cmp, durations) => {
                let age = now.duration_since(row.updated_at).max(SignedDuration::ZERO);
                durations.iter().any(|d| match cmp {
                    Comparison::Less => age < *d,
                    Comparison::LessEqual => age <= *d,
                    Comparison::Greater => age > *d,
                    Comparison::GreaterEqual => age >= *d,
                })
            }
        }
    }
}

impl FromStr for RowFilter {
    type Err = anyhow::Error;

    fn from_str(source: &str) -> Result<Self> {
        let terms = split_quoted(source, char::is_whitespace)?
            .into_iter()
            .filter(|t| !t.is_empty())
            .map(|t| {
                let (negated, term) = t.strip_prefix('!').map_or((false, t), |s| (true, s));
                Ok((negated, parse_term(term)?))
            })
            .collect::<Result<_>>()?;
        Ok(Self(terms))
    }
}

fn parse_term(term: &str) -> Result<Term> {
    if !term.starts_with('"') {
        let mut quoted = false;
        if let Some(colon) = term.find(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            !quoted && c == ':'
        }) {
            let (key, raw) = term.split_at(colon);
            let values = values(&raw[1..])?;
            let lower = || values.iter().map(|v| v.to_lowercase()).collect();
            return Ok(match key.to_ascii_lowercase().as_str() {
                "tier" => Term::Tier(
                    values
                        .iter()
                        .map(|v| {
                            if v.eq_ignore_ascii_case("none") {
                                Ok(None)
                            } else {
                                v.to_ascii_lowercase().parse().map(Some)
                            }
                        })
                        .collect::<Result<_, _>>()?,
                ),
                "repo" => {
                    for v in &values {
                        ensure!(owners::valid_pattern(v), "invalid repository pattern {v:?}");
                    }
                    Term::Repo(values)
                }
                "kind" => Term::Kind(lower()),
                "reason" => Term::Reason(lower()),
                "rule" => Term::Rule(lower()),
                "state" => Term::State(
                    values
                        .iter()
                        .map(|v| match v.to_ascii_lowercase().as_str() {
                            "open" => Ok(PullState::Open),
                            "merged" => Ok(PullState::Merged),
                            "closed" => Ok(PullState::Closed),
                            _ => bail!("unknown PR state {v:?}"),
                        })
                        .collect::<Result<_>>()?,
                ),
                "is" => Term::Unread(
                    values
                        .iter()
                        .map(|v| match v.to_ascii_lowercase().as_str() {
                            "unread" => Ok(true),
                            "read" => Ok(false),
                            _ => bail!("unknown is: value {v:?}"),
                        })
                        .collect::<Result<_>>()?,
                ),
                "connection" => Term::Connection(values),
                _ => bail!("unknown filter key {key:?}"),
            });
        }
        if term.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("age")) {
            let rest = &term[3..];
            for (operator, cmp) in [
                ("<=", Comparison::LessEqual),
                (">=", Comparison::GreaterEqual),
                ("<", Comparison::Less),
                (">", Comparison::Greater),
            ] {
                if let Some(raw) = rest.strip_prefix(operator) {
                    let durations = values(raw)?
                        .iter()
                        .map(|v| {
                            parse_duration(v).with_context(|| format!("invalid duration {v:?}"))
                        })
                        .collect::<Result<_>>()?;
                    return Ok(Term::Age(cmp, durations));
                }
            }
            ensure!(!rest.starts_with('='), "invalid age comparison {term:?}");
        }
    }
    Ok(Term::Text(
        values(term)?.iter().map(|v| v.to_lowercase()).collect(),
    ))
}

fn split_quoted(source: &str, separator: impl Fn(char) -> bool) -> Result<Vec<&str>> {
    let mut quoted = false;
    let parts = source
        .split(|c| {
            if c == '"' {
                quoted = !quoted;
                false
            } else {
                !quoted && separator(c)
            }
        })
        .collect();
    ensure!(!quoted, "unclosed quote");
    Ok(parts)
}

fn values(raw: &str) -> Result<Vec<String>> {
    split_quoted(raw, |c| c == '|')?
        .into_iter()
        .map(|part| {
            let value = part
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(part);
            ensure!(
                !value.is_empty() && !value.contains('"'),
                "invalid filter value {part:?}"
            );
            Ok(value.to_owned())
        })
        .collect()
}

fn parse_duration(mut input: &str) -> Result<SignedDuration> {
    ensure!(!input.is_empty(), "empty duration");
    let mut seconds = 0i64;
    while !input.is_empty() {
        let digits = input.bytes().take_while(u8::is_ascii_digit).count();
        let (number, unit) = input.split_at(digits);
        let scale = match unit.as_bytes().first() {
            Some(b's') => 1,
            Some(b'm') => 60,
            Some(b'h') => 60 * 60,
            Some(b'd') => 24 * 60 * 60,
            Some(b'w') => 7 * 24 * 60 * 60,
            _ => bail!("expected a unit s, m, h, d or w"),
        };
        seconds = number
            .parse::<i64>()?
            .checked_mul(scale)
            .and_then(|n| seconds.checked_add(n))
            .context("duration too large")?;
        input = &unit[1..];
    }
    Ok(SignedDuration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Timestamp {
        "2026-12-20T12:00:00Z".parse().unwrap()
    }

    fn row() -> FilterRow<'static> {
        FilterRow {
            tier: Some(Tier::Notify),
            repo: "octo-org/backend",
            kind: "PullRequest",
            reason: "review_requested",
            rule: Some("review team"),
            state: Some(PullState::Open),
            unread: true,
            updated_at: "2026-12-19T00:00:00Z".parse().unwrap(),
            title: "Fix API server",
            connection: "GitHub",
        }
    }

    fn matches(filter: &str, row: FilterRow<'_>) -> bool {
        filter.parse::<RowFilter>().unwrap().matches(row, now())
    }

    #[test]
    fn combines_search_terms() {
        let r = row();
        assert!(matches(
            r#"tier:NOTIFY|digest repo:OCTO-ORG/* is:unread state:open age<3d !release "API server" rule:"Review Team" kind:pullrequest reason:REVIEW_REQUESTED connection:GitHub"#,
            r
        ));
        assert!(matches("backend missing|API", r));
        assert!(matches(r#"!"release notes""#, r));
        for filter in [
            "tier:list|clear",
            "repo:octo-org/other",
            "is:read",
            "state:closed",
            "connection:github",
            "kind:issue",
            "reason:mention",
            "rule:review",
            "!API",
            "server frontend",
        ] {
            assert!(!matches(filter, r), "{filter}");
        }
        assert!(matches("", r));
        for filter in [r#""Fix: error""#, r#"missing|"fix: error""#] {
            assert!(matches(
                filter,
                FilterRow {
                    title: "Find fix: error",
                    ..r
                }
            ));
        }
        assert!(matches(
            "tier:none !state:open",
            FilterRow {
                tier: None,
                state: None,
                ..r
            }
        ));
    }

    #[test]
    fn age_comparisons_are_precise_and_combinable() {
        let r = row();
        for filter in ["AGE>=1d12h", "age<=36h", "age>1d", "age<1w", "age<37h|10s"] {
            assert!(matches(filter, r), "{filter}");
        }
        for filter in ["age>36h", "age<1d12h", "age<=129599s", "!age>=1d"] {
            assert!(!matches(filter, r), "{filter}");
        }
        assert!(matches(
            "age<=0s",
            FilterRow {
                updated_at: now(),
                ..r
            }
        ));
        assert!(!matches(
            "age<=0s",
            FilterRow {
                updated_at: now() - SignedDuration::from_nanos(1),
                ..r
            }
        ));
    }

    #[test]
    fn rejects_invalid_terms() {
        for filter in [
            "unknown:key",
            "is:maybe",
            "state:pending",
            "tier:invalid",
            "repo:owner",
            "tier:notify|",
            "!",
            "age=",
            "age<",
            "age<2",
            "age>week",
            "age<1ms",
            "age<9223372036854775807w",
            "age<9223372036854775807s1s",
            r#""unfinished"#,
            r#"foo"bar""#,
        ] {
            assert!(filter.parse::<RowFilter>().is_err(), "{filter:?}");
        }
    }

    #[test]
    fn flags_share_the_predicate() {
        let r = row();
        let filter = RowFilter::from_flags(
            &[None, Some(Tier::Notify)],
            &["other/*".into(), "OCTO-ORG/*".into()],
            &[ConnectionId("GitHub".into()), ConnectionId("other".into())],
        );
        assert!(filter.matches(r, now()));
        assert!(filter.matches(FilterRow { tier: None, ..r }, now()));
        assert!(!filter.matches(
            FilterRow {
                tier: Some(Tier::Clear),
                ..r
            },
            now()
        ));
        assert!(!filter.matches(
            FilterRow {
                connection: "github",
                ..r
            },
            now()
        ));
    }
}
