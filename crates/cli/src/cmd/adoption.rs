//! `pult adoption` (spec §12): library versions across consumers, Renovate and release PRs.

use std::io::IsTerminal;
use std::process::ExitCode;

use anyhow::Result;
use pult_core::adoption::{self, Report, Status, Usage};
use pult_core::config::{self, Config};
use pult_core::forge::OpenPull;

use crate::Global;
use crate::forges::Forges;
use crate::term;

#[derive(clap::Args)]
pub struct Args {
    /// Print the report as JSON
    #[arg(long)]
    pub json: bool,
    /// Print each release PR's changelog under its row
    #[arg(long)]
    pub changelog: bool,
}

pub fn run(global: &Global, args: &Args) -> Result<ExitCode> {
    let config_dir = config::config_dir(global.config_dir.as_deref())?;
    let config = Config::load(&config_dir)?;
    let libraries = adoption::load(&config_dir)?;
    let report = adoption::report(&config, &libraries, &Forges::new(&config))?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let links = std::io::stdout().is_terminal();
        print!("{}", render(&report, args.changelog, links, term::width()));
    }
    Ok(ExitCode::SUCCESS)
}

/// A table cell as shown, and as printed with its OSC 8 links; padding counts the shown text.
struct Cell {
    shown: String,
    printed: String,
}

/// A cell of forge text, control characters dropped.
fn plain(s: &str) -> Cell {
    let shown = term::clean(s);
    Cell {
        printed: shown.clone(),
        shown,
    }
}

/// `#12 #15`, each number linked in a terminal; `-` for none.
fn numbers<'a>(prs: impl IntoIterator<Item = &'a OpenPull>, links: bool) -> Cell {
    let prs: Vec<&OpenPull> = prs.into_iter().collect();
    if prs.is_empty() {
        return plain("-");
    }
    let number = |p: &OpenPull| format!("#{}", p.number);
    let join = |f: &dyn Fn(&OpenPull) -> String| prs.iter().map(|p| f(p)).collect::<Vec<_>>();
    Cell {
        shown: join(&number).join(" "),
        printed: join(&|p| match links {
            true => term::link(&p.url, &number(p)),
            false => number(p),
        })
        .join(" "),
    }
}

/// `v1.0.0 → v1.2.0` when behind, the tag when current or without a release, `!` after a
/// mismatched tag; `-` when not a consumer (spec §12.6).
fn versions(usage: Option<&Usage>, latest: Option<&str>) -> String {
    let Some(usage) = usage else {
        return "-".to_owned();
    };
    let shown: Vec<String> = usage
        .versions
        .iter()
        .map(|v| {
            let tag = format!("{}{}", v.tag, if v.mismatch { "!" } else { "" });
            match (v.status, latest) {
                (Some(Status::Behind), Some(latest)) => format!("{tag} → {latest}"),
                _ => tag,
            }
        })
        .collect();
    shown.join(", ")
}

/// Columns padded to their widest cell, two spaces apart; a plain last column is cut to
/// `width`. With `changelog`, each row's release PR bodies follow it, indented.
fn table(
    out: &mut String,
    header: &[&str],
    rows: &[(Vec<Cell>, Vec<&OpenPull>)],
    changelog: bool,
    width: usize,
) {
    let header: Vec<Cell> = header.iter().map(|h| plain(h)).collect();
    let last = header.len() - 1;
    let mut widths = vec![0; last];
    for row in std::iter::once(&header).chain(rows.iter().map(|(cells, _)| cells)) {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.shown.chars().count());
        }
    }
    let empty = Vec::new();
    let all = std::iter::once((&header, &empty)).chain(rows.iter().map(|(c, p)| (c, p)));
    for (cells, prs) in all {
        let mut line = String::new();
        let mut used = 0;
        for (cell, w) in cells.iter().zip(&widths) {
            line.push_str(&cell.printed);
            line.push_str(&" ".repeat(w - cell.shown.chars().count() + 2));
            used += w + 2;
        }
        let end = &cells[last];
        match end.shown == end.printed {
            true => line.push_str(&term::cut(&end.shown, width.saturating_sub(used))),
            false => line.push_str(&end.printed),
        }
        out.push_str(line.trim_end());
        out.push('\n');
        for pr in prs.iter().filter(|_| changelog) {
            for l in pr.body.lines() {
                out.push_str(format!("    {}", term::clean(l)).trim_end());
                out.push('\n');
            }
        }
    }
}

/// The consumer table, then the libraries' own release PRs (spec §12.6).
fn render(report: &Report, changelog: bool, links: bool, width: usize) -> String {
    let mut header = vec!["consumer"];
    header.extend(report.libraries.iter().map(|l| l.repo.0.as_str()));
    header.extend(["renovate", "release"]);
    let rows: Vec<_> = report
        .consumers
        .iter()
        .map(|c| {
            let mut cells = vec![plain(&c.repo.0)];
            for lib in &report.libraries {
                let usage = c.libraries.iter().find(|u| u.library == lib.repo);
                cells.push(plain(&versions(usage, lib.latest.as_deref())));
            }
            let renovate = c.libraries.iter().flat_map(|u| &u.renovate_prs);
            cells.push(numbers(renovate, links));
            cells.push(numbers(&c.release_prs, links));
            (cells, c.release_prs.iter().collect())
        })
        .collect();
    let mut out = String::new();
    table(&mut out, &header, &rows, changelog, width);
    if !report.errors.is_empty() {
        let rows: Vec<_> = report
            .errors
            .iter()
            .map(|e| (vec![plain(&e.repo.0), plain(&e.error)], vec![]))
            .collect();
        out.push('\n');
        table(&mut out, &["not scanned", "error"], &rows, false, width);
    }

    let mut rows = Vec::new();
    for lib in &report.libraries {
        let latest = lib.latest.as_deref().unwrap_or("-");
        if lib.release_prs.is_empty() {
            rows.push((
                vec![plain(&lib.repo.0), plain(latest), plain("-"), plain("")],
                vec![],
            ));
        }
        for pr in &lib.release_prs {
            let cells = vec![
                plain(&lib.repo.0),
                plain(latest),
                numbers([pr], links),
                plain(&pr.title),
            ];
            rows.push((cells, vec![pr]));
        }
    }
    out.push('\n');
    table(
        &mut out,
        &["library", "latest", "release", "title"],
        &rows,
        changelog,
        width,
    );
    out
}

#[cfg(test)]
mod tests {
    use pult_core::adoption::{Consumer, LibraryStatus, ScanError, Version};
    use pult_core::domain::{ConnectionId, RepoName};

    use super::*;

    fn pull(number: u64, body: &str) -> OpenPull {
        OpenPull {
            number,
            title: format!("chore(main): release 1.{number}.0"),
            url: format!("https://example.test/pull/{number}"),
            branch: "release-please--branches--main".into(),
            head_repo: None,
            author: "release-bot[bot]".into(),
            body: body.into(),
        }
    }

    fn version(tag: &str, mismatch: bool, status: Status) -> Version {
        Version {
            tag: tag.into(),
            sha: "1".repeat(40),
            mismatch,
            status: Some(status),
        }
    }

    fn report() -> Report {
        let gh = ConnectionId("github".into());
        let repo = |s: &str| RepoName(s.into());
        let usage = |versions, renovate_prs| Usage {
            library: repo("example/lib"),
            versions,
            renovate_prs,
        };
        Report {
            libraries: vec![
                LibraryStatus {
                    connection: gh.clone(),
                    repo: repo("example/lib"),
                    latest: Some("v1.2.0".into()),
                    release_prs: vec![pull(9, "## 1.3.0\n\n* feature")],
                },
                LibraryStatus {
                    connection: gh.clone(),
                    repo: repo("example/ci"),
                    latest: None,
                    release_prs: vec![],
                },
            ],
            consumers: vec![
                Consumer {
                    connection: gh.clone(),
                    repo: repo("example/app"),
                    libraries: vec![usage(
                        vec![
                            version("v1.0.0", false, Status::Behind),
                            version("v1.2.0", true, Status::Current),
                        ],
                        vec![pull(5, "")],
                    )],
                    release_prs: vec![pull(7, "* fix")],
                },
                Consumer {
                    connection: gh,
                    repo: repo("example/web"),
                    libraries: vec![usage(
                        vec![version("v1.2.0", false, Status::Current)],
                        vec![],
                    )],
                    release_prs: vec![],
                },
            ],
            errors: vec![],
        }
    }

    #[test]
    fn renders_both_tables() {
        assert_eq!(
            render(&report(), false, false, 120),
            "consumer     example/lib               example/ci  renovate  release\n\
             example/app  v1.0.0 → v1.2.0, v1.2.0!  -           #5        #7\n\
             example/web  v1.2.0                    -           -         -\n\
             \n\
             library      latest  release  title\n\
             example/lib  v1.2.0  #9       chore(main): release 1.9.0\n\
             example/ci   -       -\n"
        );
    }

    #[test]
    fn changelog_links_and_width() {
        let text = render(&report(), true, true, 40);
        let fix = format!(
            "{}\n    * fix\n",
            term::link("https://example.test/pull/7", "#7")
        );
        assert!(text.contains(&fix), "{text}");
        assert!(text.contains("    ## 1.3.0\n\n    * feature\n"), "{text}");
        assert!(text.contains("chore(mai…\n"), "{text}");
    }

    #[test]
    fn forge_text_loses_control_characters_and_failures_get_rows() {
        let mut report = report();
        report.consumers[1].repo.0 = "example/\x1b[31mweb".into();
        report.consumers[1].libraries[0].versions[0].tag = "v1.2.0\x1b]0;x\x07".into();
        report.libraries[0].release_prs[0].title = "evil\x1b[2J title".into();
        report.libraries[0].release_prs[0].body = "## 1.3.0\x1b[1m\r\n\n* feature\x07".into();
        report.errors.push(ScanError {
            connection: ConnectionId("github".into()),
            repo: RepoName("example/broken".into()),
            error: "GET /repos/example/broken: HTTP 500\x1b[0m".into(),
        });
        let text = render(&report, true, false, 120);
        assert!(!text.contains('\x1b') && !text.contains('\x07'), "{text:?}");
        assert!(text.contains("example/[31mweb  v1.2.0]0;x  "), "{text}");
        assert!(
            text.contains("evil[2J title\n    ## 1.3.0[1m\n\n    * feature\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "\nnot scanned     error\n\
                 example/broken  GET /repos/example/broken: HTTP 500[0m\n"
            ),
            "{text}"
        );
    }
}
