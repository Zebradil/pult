//! The dashboard page: a pure function of the stored snapshot and the time.

use jiff::Timestamp;
use maud::{DOCTYPE, Markup, html};
use pult_core::dashboard::{Group, LibraryUse, PullKind, Row, Settings, group};
use pult_core::domain::ConnectionId;
use pult_core::forge::{Checks, PullOverview};
use pult_core::merge::{self, Shown};
use pult_core::store::{MergeRow, Refresh};

use crate::term;

/// One connection's part of the snapshot.
pub struct Section {
    pub connection: ConnectionId,
    pub refresh: Refresh,
    pub rows: Vec<Row>,
    /// The viewer may merge its bot pull requests (spec §13.5).
    pub merges: bool,
}

/// A row and what the page needs of its section.
type Entry<'a> = (&'a Section, &'a Row);

pub fn page(sections: &[Section], settings: &Settings, now: Timestamp) -> Markup {
    let mut groups: [(Group, &str, Vec<Entry>); 3] = [
        (Group::NeedsYou, "Needs you", Vec::new()),
        (Group::Active, "Active", Vec::new()),
        (Group::Quiet, "Quiet", Vec::new()),
    ];
    for (section, row) in sections
        .iter()
        .flat_map(|s| s.rows.iter().map(move |r| (s, r)))
    {
        let g = group(row, settings, now);
        groups[g as usize].2.push((section, row));
    }
    // Broken default branches first; the store sorts the rest by name.
    groups[0]
        .2
        .sort_by_key(|(_, r)| r.checks != Some(Checks::Failing));
    let list = html! {
        @for (g, title, rows) in &groups {
            details open[*g != Group::Quiet] {
                summary { h2 { (title) " " span.count { (rows.len()) } } }
                @if rows.is_empty() { p.none { "None." } } @else { (table(rows, now)) }
            }
        }
    };
    let body = html! {
        header {
            h1 { "Repositories" }
            input #filter type="search" placeholder="Filter by name or title"
                aria-label="Filter repositories" hidden;
        }
        @for s in sections { (status(s, now)) }
        @if sections.iter().any(|s| s.merges) {
            // Only leads to the confirmation, so it needs no protection of its own.
            form method="get" action="/merge" {
                main { (list) }
                p.actions { button { "Merge selected…" } }
            }
        } @else { main { (list) } }
        script src="/filter.js" defer {}
    };
    document("pult: repositories", &body)
}

fn document(title: &str, body: &Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="robots" content="noindex, nofollow";
                title { (title) }
                link rel="stylesheet" href="/style.css";
            }
            body { (body) }
        }
    }
}

/// What the user selected: the pull requests still offered, and those that are not any more.
pub fn confirm(offered: &[(Shown, PullOverview)], gone: &[Shown]) -> Markup {
    let body = html! {
        h1 { "Merge pull requests" }
        @for s in gone {
            p.status.warn {
                (s.repo.0) "#" (s.number) " changed since the page was loaded, so it is left out."
            }
        }
        @if offered.is_empty() { p { "Nothing to merge." } } @else {
            form method="post" action="/merge" {
                ul {
                    @for (s, p) in offered {
                        li {
                            input type="hidden" name="pull" value=(s);
                            (link(&p.url, &format!("{}#{}", s.repo.0, s.number))) " " (p.title) " "
                            span.tag { "commit " (s.commit.get(..7).unwrap_or(&s.commit)) }
                            @if PullKind::of(p) == PullKind::Release {
                                " " span.warn { "publishes a release" }
                            }
                        }
                    }
                }
                p { button { "Approve and merge " (offered.len()) } }
            }
        }
        p { a href="/" { "Back" } }
    };
    document("pult: merge", &body)
}

/// How each merge went.
pub fn merged(rows: &[MergeRow]) -> Markup {
    let body = html! {
        h1 { "Merge pull requests" }
        ul {
            @for r in rows {
                li {
                    (r.repo.0) "#" (r.number) " " (r.title) ": "
                    @if r.result == "ok" { span.good { "merged" } }
                    @else { span.bad { (term::clean(&r.result)) } }
                }
            }
        }
        p { a href="/" { "Back" } }
    };
    document("pult: merge", &body)
}

/// Age of a connection's rows, and whatever makes them incomplete.
fn status(s: &Section, now: Timestamp) -> Markup {
    html! {
        p.status {
            b { (s.connection.0) } ": "
            @match s.refresh.refreshed_at {
                Some(t) => { "refreshed " (term::age(now, t)) " ago" }
                None => { "not refreshed yet" }
            }
        }
        @if let Some(e) = &s.refresh.error { p.status.bad role="alert" { "Last refresh failed: " (e) } }
        @for w in &s.refresh.warnings { p.status.warn { (w) } }
    }
}

fn table(rows: &[Entry], now: Timestamp) -> Markup {
    html! {
        div.scroll { table {
            thead { tr {
                th { "Repository" } th { "CI" } th { "Pull requests" } th { "Updates" }
                th { "Release" } th { "Libraries" } th { "Last work" }
            } }
            tbody { @for (s, r) in rows { (row(s, r, now)) } }
        } }
    }
}

fn row(s: &Section, r: &Row, now: Timestamp) -> Markup {
    let pull = |p, title| pull(s, r, p, title);
    let of = |kind: PullKind| r.pulls.iter().filter(move |p| PullKind::of(p) == kind);
    html! {
        tr {
            th scope="row" {
                (link(&r.url, &r.name.0))
                @if r.private { " " span.tag { "private" } }
            }
            td { (checks(r.checks)) }
            td { @for p in of(PullKind::Other) { (pull(p, true)) } }
            td { (updates(s, r, &of(PullKind::Update).collect::<Vec<_>>())) }
            td {
                @if let Some(t) = &r.latest_release { (t) }
                @for p in of(PullKind::Release) { (pull(p, false)) }
            }
            td { @for l in &r.libraries { (library(l)) } }
            td.num { (last_work(r, now)) }
        }
    }
}

/// Age of the last human commit; `>5d` when the search ended there without finding one.
fn last_work(r: &Row, now: Timestamp) -> String {
    match (r.last_human_commit, r.searched_back_to) {
        (Some(t), _) => term::age(now, t),
        (None, Some(t)) => format!(">{}", term::age(now, t)),
        (None, None) => "-".to_owned(),
    }
}

fn pull(s: &Section, r: &Row, p: &PullOverview, title: bool) -> Markup {
    html! {
        div.pull {
            @if s.merges && merge::offered(p) {
                @let shown = Shown {
                    connection: s.connection.clone(),
                    repo: r.name.clone(),
                    number: p.number,
                    commit: p.head.clone(),
                };
                input type="checkbox" name="pull" value=(shown)
                    aria-label=(format!("Select {}#{}", r.name.0, p.number));
                " "
            }
            (checks(p.checks)) " " (link(&p.url, &format!("#{}", p.number)))
            @if title { " " (p.title) }
            @if p.draft { " " span.tag { "draft" } }
            @if p.behind {
                " " span.tag title="Cannot merge: the branch has to be up to date with its base" { "behind" }
            }
        }
    }
}

/// Bot updates, counted by outcome; the numbers unfold.
fn updates(s: &Section, r: &Row, pulls: &[&PullOverview]) -> Markup {
    let states = [
        Some(Checks::Failing),
        Some(Checks::Passing),
        Some(Checks::Pending),
        None,
    ];
    let counts = states.map(|c| (pulls.iter().filter(|p| p.checks == c).count(), look(c)));
    html! {
        @if !pulls.is_empty() {
            details.updates open[s.merges && pulls.iter().any(|p| merge::offered(p) || p.behind)] {
                summary {
                    @for (n, look) in counts.iter().filter(|(n, _)| *n > 0) {
                        span class=(look.class) { (n) " " (look.label) } " "
                    }
                }
                @for p in pulls { (pull(s, r, p, true)) }
            }
        }
    }
}

fn library(l: &LibraryUse) -> Markup {
    let name = l.library.0.split_once('/').map_or("", |(_, n)| n);
    html! {
        div.library {
            (name) " " (l.tags.join(", "))
            @if let (true, Some(latest)) = (l.behind(), &l.latest) {
                " " span.warn { "→ " (latest) }
            }
        }
    }
}

/// How a check state looks everywhere on the page.
struct Look {
    class: &'static str,
    mark: &'static str,
    label: &'static str,
}

fn look(c: Option<Checks>) -> Look {
    let (class, mark, label) = match c {
        Some(Checks::Passing) => ("good", "✓", "passing"),
        Some(Checks::Failing) => ("bad", "✗", "failing"),
        Some(Checks::Pending) => ("warn", "●", "running"),
        None => ("none", "–", "no checks"),
    };
    Look { class, mark, label }
}

fn checks(c: Option<Checks>) -> Markup {
    let Look { class, mark, label } = look(c);
    html! { span class=(class) title=(label) role="img" aria-label=(label) { (mark) } }
}

/// A link to the forge; a URL that is not http(s) is shown as text.
fn link(url: &str, text: &str) -> Markup {
    html! {
        @if url.starts_with("https://") || url.starts_with("http://") {
            a href=(url) { (text) }
        } @else { (text) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pult_core::domain::RepoName;

    fn row(name: &str, title: &str) -> Row {
        Row {
            name: RepoName(name.into()),
            url: format!("https://github.com/{name}"),
            private: false,
            checks: Some(Checks::Passing),
            last_human_commit: Some("2026-12-26T00:00:00Z".parse().unwrap()),
            searched_back_to: None,
            latest_release: None,
            pulls: vec![PullOverview {
                number: 7,
                title: title.into(),
                url: "javascript:alert(1)".into(),
                branch: "fix".into(),
                fork: false,
                draft: false,
                checks: None,
                head: "c1".into(),
                behind: false,
            }],
            libraries: Vec::new(),
        }
    }

    fn render(rows: Vec<Row>, refresh: Refresh) -> String {
        let section = Section {
            connection: ConnectionId("gh".into()),
            refresh,
            rows,
            merges: false,
        };
        let now = "2026-12-27T00:00:00Z".parse().unwrap();
        page(&[section], &Settings::default(), now).into_string()
    }

    #[test]
    fn forge_text_is_escaped_and_odd_urls_are_not_links() {
        let html = render(
            vec![row("example/app", "<script>x</script>")],
            Refresh::default(),
        );
        assert!(html.contains("&lt;script&gt;x"), "{html}");
        assert!(!html.contains("<script>x"));
        assert!(!html.contains("javascript:"));
        assert!(html.contains("not refreshed yet"));
    }

    #[test]
    fn only_who_may_merge_gets_checkboxes_and_only_for_green_bot_updates() {
        let green = PullOverview {
            branch: "renovate/x".into(),
            checks: Some(Checks::Passing),
            ..row("example/app", "t").pulls.remove(0)
        };
        let red = PullOverview {
            number: 8,
            checks: Some(Checks::Failing),
            ..green.clone()
        };
        let behind = PullOverview {
            number: 9,
            behind: true,
            ..green.clone()
        };
        let mut section = Section {
            connection: ConnectionId("gh".into()),
            refresh: Refresh::default(),
            rows: vec![Row {
                pulls: vec![green, red, behind],
                ..row("example/app", "t")
            }],
            merges: true,
        };
        let now = "2026-12-27T00:00:00Z".parse().unwrap();
        let render =
            |s: &Section| page(std::slice::from_ref(s), &Settings::default(), now).into_string();
        let html = render(&section);
        assert_eq!(html.matches("type=\"checkbox\"").count(), 1, "{html}");
        assert!(html.contains("value=\"gh/example/app/7/c1\""), "{html}");
        assert!(html.contains(">behind<"), "says why it cannot be selected");
        section.merges = false;
        let html = render(&section);
        assert!(
            !html.contains("checkbox") && !html.contains("<form"),
            "{html}"
        );
    }

    #[test]
    fn broken_default_branches_come_first_and_problems_are_shown() {
        let broken = Row {
            checks: Some(Checks::Failing),
            ..row("example/zoo", "t")
        };
        let refresh = Refresh {
            refreshed_at: Some("2026-12-26T23:00:00Z".parse().unwrap()),
            error: Some("HTTP 502".into()),
            warnings: vec!["data withheld".into()],
        };
        let html = render(vec![row("example/app", "t"), broken], refresh);
        assert!(html.find("example/zoo").unwrap() < html.find("example/app").unwrap());
        for s in ["Last refresh failed: HTTP 502", "data withheld"] {
            assert!(html.contains(s), "{s}");
        }
    }

    #[test]
    fn last_work_shows_a_bound_when_only_bots_were_found() {
        let now = "2026-12-27T00:00:00Z".parse().unwrap();
        let bots = Row {
            last_human_commit: None,
            searched_back_to: Some("2026-12-22T00:00:00Z".parse().unwrap()),
            ..row("example/app", "t")
        };
        assert_eq!(last_work(&bots, now), ">5d");
        let none = Row {
            searched_back_to: None,
            ..bots
        };
        assert_eq!(last_work(&none, now), "-");
    }
}
