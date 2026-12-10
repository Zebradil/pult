//! Terminal helpers shared by `pult triage` and `pult inbox`: terminal check, OSC 8 links and
//! width (spec §10.1), selections (§10.2), tables and ages (§10.5).

// shortcut: these serve the triage and inbox prompts (M5, M6); drop the allow once both use them.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::io::IsTerminal;

use anyhow::{Result, anyhow, ensure};
use jiff::Timestamp;

/// Both stdin and stdout are terminals, so a prompt may run (spec §8.5, §9.3).
pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// `text` as an OSC 8 hyperlink to `url` (spec §10.1).
pub fn link(url: &str, text: &str) -> String {
    format!("\x1b]8;;{url}\x1b\\{text}\x1b]8;;\x1b\\")
}

/// Rows fit this many columns: `$COLUMNS`, else 120 (spec §10.1).
pub fn width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.parse().ok())
        .filter(|&w| w > 0)
        .unwrap_or(120)
}

/// `s` in at most `max` characters, ending in `…` when cut.
// shortcut: counts chars, not display columns, so wide (CJK, emoji) titles overflow slightly;
// count with unicode-width if that shows up.
pub fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let Some(keep) = max.checked_sub(1) else {
        return String::new();
    };
    s.chars().take(keep).chain(['…']).collect()
}

/// Row numbers of a selection such as `3`, `3,7`, `2-5` or `1,4-6` in a table of `rows` rows
/// (spec §10.2): ascending, duplicates dropped. A number outside the table fails the whole
/// selection.
pub fn selection(s: &str, rows: usize) -> Result<Vec<usize>> {
    let mut out = BTreeSet::new();
    for part in s.split(',').map(str::trim) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let number = |n: &str| {
            n.trim()
                .parse::<usize>()
                .map_err(|_| anyhow!("{part:?} is not a row number or range"))
        };
        let (a, b) = (number(a)?, number(b)?);
        ensure!(a <= b, "range {part:?} runs backwards");
        let outside = if a == 0 { a } else { b };
        ensure!(
            a >= 1 && b <= rows,
            "row {outside} is not in the table (1-{rows})"
        );
        out.extend(a..=b);
    }
    Ok(out.into_iter().collect())
}

/// Time from `then` to `now` in its largest unit: `45s`, `12m`, `3h`, `5d`, `7w` (spec §10.5).
pub fn age(now: Timestamp, then: Timestamp) -> String {
    let s = now.duration_since(then).as_secs().max(0);
    let (n, unit) = match s {
        ..60 => (s, "s"),
        60..3_600 => (s / 60, "m"),
        3_600..86_400 => (s / 3_600, "h"),
        86_400..604_800 => (s / 86_400, "d"),
        _ => (s / 604_800, "w"),
    };
    format!("{n}{unit}")
}

/// A table: columns padded to their widest cell, two spaces apart. The last column (the title)
/// is cut so each line fits `width`, then, in data rows, linked to `links[row]` when given.
pub fn table(
    header: &[&str],
    rows: &[Vec<String>],
    links: Option<&[String]>,
    width: usize,
) -> String {
    let header: Vec<String> = header.iter().map(|h| h.to_string()).collect();
    let last = header.len() - 1;
    let lines = || std::iter::once(&header).chain(rows);
    let mut widths = vec![0; last];
    for row in lines() {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for (i, row) in lines().enumerate() {
        let mut line: String = row
            .iter()
            .zip(&widths)
            .map(|(cell, w)| format!("{cell:<w$}  "))
            .collect();
        let title = cut(&row[last], width.saturating_sub(line.chars().count()));
        match links {
            Some(urls) if i > 0 => line.push_str(&link(&urls[i - 1], &title)),
            _ => line.push_str(&title),
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_cuts() {
        assert_eq!(
            link("https://x/1", "T"),
            "\x1b]8;;https://x/1\x1b\\T\x1b]8;;\x1b\\"
        );
        assert_eq!(cut("abcdef", 6), "abcdef");
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(cut("äöüß", 2), "ä…");
        assert_eq!(cut("abc", 0), "");
    }

    #[test]
    fn parses_selections() {
        assert_eq!(selection("3", 9).unwrap(), [3]);
        assert_eq!(selection("7,3", 9).unwrap(), [3, 7]);
        assert_eq!(selection("2-5", 9).unwrap(), [2, 3, 4, 5]);
        assert_eq!(selection(" 1, 4-6 ,5", 9).unwrap(), [1, 4, 5, 6]);
        for bad in ["0", "10", "8-10", "x", "", "5-2", "1,,2", "-3"] {
            assert!(selection(bad, 9).is_err(), "{bad:?}");
        }
        assert!(
            selection("2,10", 9)
                .unwrap_err()
                .to_string()
                .contains("row 10")
        );
    }

    #[test]
    fn ages_use_the_largest_unit() {
        let now: Timestamp = "2026-12-10T12:00:00Z".parse().unwrap();
        let ago = |secs: i64| age(now, now - jiff::SignedDuration::from_secs(secs));
        assert_eq!(ago(45), "45s");
        assert_eq!(ago(12 * 60 + 5), "12m");
        assert_eq!(ago(3 * 3_600), "3h");
        assert_eq!(ago(5 * 86_400 + 7), "5d");
        assert_eq!(ago(7 * 604_800), "7w");
        assert_eq!(ago(-30), "0s");
    }

    #[test]
    fn renders_tables_to_width() {
        let rows = vec![
            vec!["1".into(), "done".into(), "A long title here".into()],
            vec!["10".into(), "keep".into(), "Short".into()],
        ];
        let text = table(&["#", "action", "title"], &rows, None, 20);
        assert_eq!(
            text,
            "#   action  title\n\
             1   done    A long …\n\
             10  keep    Short\n"
        );
        let urls = ["https://x/1".to_owned(), "https://x/2".to_owned()];
        let linked = table(&["#", "action", "title"], &rows, Some(&urls), 20);
        assert!(linked.starts_with("#   action  title\n"));
        assert!(linked.contains(&format!(
            "1   done    {}\n",
            link("https://x/1", "A long …")
        )));
    }
}
