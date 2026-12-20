//! Drawing `pult tui` (spec §11): a view line, the triage header, the table, the status line.

use jiff::Timestamp;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table, TableState};
use unicode_width::UnicodeWidthStr;

use super::app::{App, View};
use crate::cmd::{inbox, triage};
use crate::term::{age, clean};

const HELP: &str = "\
Tab      switch between inbox and triage
j k      move down and up (or the arrow keys)
o        open the thread's link
R        reload from the store
?        this help
q        quit

Inbox
d        stage or unstage mark done
r        stage or unstage mark read
a        apply staged rows, after y

Triage
x        exclude the row, or include it again
s        cycle the row's action: keep, read, done
a        apply the batch as shown, after y
n p      next and previous batch; edits are dropped

Any key closes this help.";

pub fn draw(frame: &mut Frame, app: &App, now: Timestamp) {
    let [views, header, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    let tab = |name: String, view| {
        let style = if app.view == view {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            Style::new()
        };
        Span::styled(format!(" {name} "), style)
    };
    let triage = match app.batches.len() {
        0 => "Triage".to_owned(),
        n => format!("Triage {}/{n}", app.batch + 1),
    };
    frame.render_widget(
        Line::from(vec![
            tab(format!("Inbox {}", app.items.len()), View::Inbox),
            tab(triage, View::Triage),
            Span::raw("  ? help"),
        ]),
        views,
    );
    frame.render_widget(Line::raw(clean(&app.status)), status);
    if app.help {
        frame.render_widget(Paragraph::new(HELP), body);
        return;
    }
    let (head, rows, selected, empty): (&[_], _, _, _) = match app.view {
        View::Inbox => {
            let rows = app.items.iter().map(|i| {
                let mut cells = inbox::cells(i).to_vec();
                cells.insert(1, app.staged_action(i).map_or("", |a| a.as_str()).into());
                cells
                    .into_iter()
                    .chain([age(now, i.updated_at), i.title.clone()])
                    .collect()
            });
            (
                &[
                    "tier",
                    "stage",
                    "repository",
                    "kind",
                    "reason",
                    "state",
                    "*",
                    "age",
                    "title",
                ],
                rows.collect::<Vec<Vec<String>>>(),
                app.item,
                "Nothing needs you.",
            )
        }
        View::Triage => {
            if let Some(h) = app.header() {
                frame.render_widget(Line::raw(clean(&h)), header);
            }
            let rows = app.batches.get(app.batch).map_or(&[][..], |b| &b.rows);
            let rows = rows.iter().zip(&app.edits).map(|(r, e)| {
                triage::cells(r, e)
                    .into_iter()
                    .chain([
                        r.state.map_or("", |state| state.as_str()).to_owned(),
                        if r.unread { "*" } else { "-" }.to_owned(),
                        age(now, r.updated_at),
                        r.title.clone(),
                    ])
                    .collect()
            });
            (
                &[
                    "action",
                    "repository",
                    "kind",
                    "reason",
                    "state",
                    "*",
                    "age",
                    "title",
                ],
                rows.collect(),
                app.row,
                "No pending proposals.",
            )
        }
    };
    if rows.is_empty() {
        frame.render_widget(Line::raw(empty), body);
        return;
    }
    frame.render_stateful_widget(
        table(head, rows),
        body,
        &mut TableState::default().with_selected(selected),
    );
}

/// Columns as wide as their widest cell, the title taking the rest; every cell cleaned of
/// control characters, since forge text must not drive the terminal.
fn table(head: &[&'static str], rows: Vec<Vec<String>>) -> Table<'static> {
    let rows: Vec<Vec<String>> = rows
        .into_iter()
        .map(|r| r.iter().map(|c| clean(c)).collect())
        .collect();
    let widths: Vec<_> = (0..head.len() - 1)
        .map(|c| {
            let widest = rows.iter().map(|r| r[c].width()).max().unwrap_or(0);
            Constraint::Length(widest.max(head[c].len()) as u16)
        })
        .chain([Constraint::Fill(1)])
        .collect();
    Table::new(rows.into_iter().map(Row::new), widths)
        .header(Row::new(head.iter().copied()).style(Style::new().add_modifier(Modifier::BOLD)))
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .column_spacing(2)
}

#[cfg(test)]
mod tests {
    use pult_core::domain::ConnectionId;
    use pult_core::testing::thread;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;

    use super::super::app::tests::{Fixture, at, fixture};
    use super::*;

    fn render(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 8)).unwrap();
        terminal.draw(|f| draw(f, app, at(12))).unwrap();
        terminal.backend().to_string()
    }

    fn press(app: &mut App, key: KeyCode) {
        app.key(key, &|_| Ok(())).unwrap();
    }

    #[test]
    fn draws_the_inbox() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, KeyCode::Char('d'));
        let screen = render(&app);
        let lines: Vec<&str> = screen.lines().collect();
        assert!(
            lines[0].starts_with("\" Inbox 3  Triage 1/2   ? help "),
            "{screen}"
        );
        assert!(
            lines[2].starts_with(
                "\"tier    stage  repository    kind         reason            state  *  age  title"
            ),
            "{screen}"
        );
        assert!(
            lines[3].starts_with(
                "\"notify  done   example/repo  PullRequest  review_requested         *  4h   Title 4"
            ),
            "{screen}"
        );
        assert!(lines[5].contains("2h   Title b"), "{screen}");
    }

    #[test]
    fn draws_the_triage_batch_with_edits() {
        let f = fixture();
        let mut app = f.app(None);
        for key in [KeyCode::Tab, KeyCode::Char('n'), KeyCode::Char('x')] {
            press(&mut app, key);
        }
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Char('a'));
        let screen = render(&app);
        let lines: Vec<&str> = screen.lines().collect();
        assert!(lines[0].starts_with("\" Inbox 3  Triage 2/2 "), "{screen}");
        assert!(
            lines[1].starts_with("\"rule bots (on-demand, done): when bot; 3 pending "),
            "{screen}"
        );
        assert!(lines[2].starts_with("\"action  repository"), "{screen}");
        assert!(lines[3].starts_with("\"x       example/repo"), "{screen}");
        assert!(lines[4].starts_with("\"keep    example/repo"), "{screen}");
        assert!(lines[5].starts_with("\"done    example/repo"), "{screen}");
        assert!(
            lines[7].starts_with("\"apply 3 rows as shown? y applies"),
            "{screen}"
        );
    }

    #[test]
    fn forge_text_cannot_drive_the_terminal() {
        let f = Fixture::new();
        let t = pult_core::domain::Thread {
            updated_at: at(11),
            title: "Evil\x1b[2J\u{202E}title\x07".into(),
            reason: "men\rtion".into(),
            ..thread("a")
        };
        f.store
            .upsert_thread(&ConnectionId("github".into()), &t)
            .unwrap();
        let screen = render(&f.app(None));
        assert!(
            screen.contains("mention         *  1h   Evil[2Jtitle"),
            "{screen}"
        );
        assert!(
            !screen.contains(['\x1b', '\x07', '\r', '\u{202E}']),
            "{screen:?}"
        );
    }

    #[test]
    fn draws_empty_views_and_help() {
        let f = Fixture::new();
        let mut app = f.app(None);
        assert!(render(&app).contains("Nothing needs you."));
        press(&mut app, KeyCode::Tab);
        let screen = render(&app);
        assert!(screen.contains("\" Inbox 0  Triage   ? help"), "{screen}");
        assert!(screen.contains("No pending proposals."), "{screen}");
        press(&mut app, KeyCode::Char('?'));
        assert!(render(&app).contains("Tab      switch between inbox and triage"));
    }
}
