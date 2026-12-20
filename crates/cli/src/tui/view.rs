//! Drawing `pult tui` (spec §11): a view line, the triage header, the table, the status line.

use jiff::Timestamp;
use pult_core::domain::{PullState, Tier};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row, Table, TableState};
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

pub fn draw(frame: &mut Frame, app: &App, now: Timestamp, color: bool) {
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
    let status_text = if app.status.is_empty() {
        match app.view {
            View::Inbox => {
                "d stage done  r stage read  a apply  o open  Tab triage  R reload  ? help  q quit"
            }
            View::Triage => {
                "x exclude  s action  a apply  n/p batches  o open  Tab inbox  ? help  q quit"
            }
        }
    } else {
        &app.status
    };
    frame.render_widget(
        Line::styled(
            clean(status_text),
            Style::new().add_modifier(Modifier::REVERSED),
        ),
        status,
    );
    if app.help {
        frame.render_widget(Paragraph::new(HELP), body);
        return;
    }
    let (head, rows, selected, empty): (&[_], _, _, _) = match app.view {
        View::Inbox => {
            let rows = app.items.iter().map(|i| {
                let mut cells = inbox::cells(i).to_vec();
                let staged = app.staged_action(i);
                cells.insert(1, staged.map_or("", |a| a.as_str()).into());
                DisplayRow {
                    cells: cells
                        .into_iter()
                        .chain([age(now, i.updated_at), i.title.clone()])
                        .collect(),
                    tier: i.tier,
                    state: i.state,
                    unread: i.unread,
                    dimmed: staged.is_some(),
                }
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
                rows.collect::<Vec<_>>(),
                app.item,
                "Nothing needs you.",
            )
        }
        View::Triage => {
            if let Some(h) = app.header() {
                frame.render_widget(
                    Line::styled(clean(&h), Style::new().add_modifier(Modifier::BOLD)),
                    header,
                );
            }
            let rows = app.batches.get(app.batch).map_or(&[][..], |b| &b.rows);
            let rows = rows.iter().zip(&app.edits).map(|(r, e)| DisplayRow {
                cells: triage::cells(r, e)
                    .into_iter()
                    .chain([
                        r.state.map_or("", |state| state.as_str()).to_owned(),
                        if r.unread { "*" } else { "-" }.to_owned(),
                        age(now, r.updated_at),
                        r.title.clone(),
                    ])
                    .collect(),
                tier: Some(r.tier),
                state: r.state,
                unread: r.unread,
                dimmed: e.excluded || e.action != r.action,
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
        table(head, rows, color),
        body,
        &mut TableState::default().with_selected(selected),
    );
}

struct DisplayRow {
    cells: Vec<String>,
    tier: Option<Tier>,
    state: Option<PullState>,
    unread: bool,
    dimmed: bool,
}

/// Columns as wide as their widest cell, the title taking the rest; every cell cleaned of
/// control characters, since forge text must not drive the terminal.
fn table(head: &[&str], mut rows: Vec<DisplayRow>, color: bool) -> Table<'static> {
    for row in &mut rows {
        for cell in &mut row.cells {
            *cell = clean(cell);
        }
    }
    let widths: Vec<_> = (0..head.len() - 1)
        .map(|c| {
            let widest = rows.iter().map(|r| r.cells[c].width()).max().unwrap_or(0);
            Constraint::Length(widest.max(head[c].width()) as u16)
        })
        .chain([Constraint::Fill(1)])
        .collect();
    let state_col = head.iter().position(|h| h.starts_with("state"));
    let rows = rows.into_iter().map(|r| {
        let mut style = Style::new();
        if color {
            style = style.fg(match r.tier {
                Some(Tier::Notify) => Color::LightRed,
                Some(Tier::Digest) => Color::Yellow,
                Some(Tier::List) => Color::Cyan,
                Some(Tier::OnDemand) => Color::Blue,
                Some(Tier::Clear) => Color::DarkGray,
                None => Color::Reset,
            });
        }
        if r.unread {
            style = style.add_modifier(Modifier::BOLD);
        }
        if r.dimmed {
            style = style.add_modifier(Modifier::DIM);
        }
        let cells = r.cells.into_iter().enumerate().map(|(i, text)| {
            let cell = Cell::from(text);
            if color && Some(i) == state_col {
                cell.style(Style::new().fg(match r.state {
                    Some(PullState::Open) => Color::Green,
                    Some(PullState::Merged) => Color::Magenta,
                    Some(PullState::Closed) => Color::Red,
                    None => Color::Reset,
                }))
            } else {
                cell
            }
        });
        Row::new(cells).style(style)
    });
    Table::new(rows, widths)
        .header(
            Row::new(head.iter().map(|h| (*h).to_owned()))
                .style(Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)),
        )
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

    fn render_backend(app: &App, color: bool) -> TestBackend {
        let mut terminal = Terminal::new(TestBackend::new(100, 8)).unwrap();
        terminal.draw(|f| draw(f, app, at(12), color)).unwrap();
        terminal.backend().clone()
    }

    fn render(app: &App) -> String {
        render_backend(app, false).to_string()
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
    fn styles_rows_and_respects_monochrome() {
        let f = fixture();
        let mut app = f.app(None);
        app.items[0].state = Some(PullState::Merged);
        app.items[1].tier = Some(Tier::Clear);
        let screen = render_backend(&app, true);
        let buffer = screen.buffer();
        let state_x = screen
            .to_string()
            .lines()
            .nth(3)
            .unwrap()
            .find("merged")
            .unwrap() as u16
            - 1;
        assert_eq!(buffer[(0, 3)].fg, Color::LightRed);
        assert!(
            buffer[(0, 3)]
                .modifier
                .contains(Modifier::BOLD | Modifier::REVERSED)
        );
        assert_eq!(buffer[(state_x, 3)].fg, Color::Magenta);
        assert_eq!(buffer[(0, 4)].fg, Color::DarkGray);
        assert!(buffer[(0, 2)].modifier.contains(Modifier::UNDERLINED));
        assert!(buffer[(0, 7)].modifier.contains(Modifier::REVERSED));
        assert!(screen.to_string().contains("d stage done  r stage read"));
        press(&mut app, KeyCode::Char('d'));
        let staged = render_backend(&app, true);
        assert!(staged.buffer()[(0, 3)].modifier.contains(Modifier::DIM));
        press(&mut app, KeyCode::Char('d'));

        let screen = render_backend(&app, false);
        assert!(
            screen
                .buffer()
                .content()
                .iter()
                .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset)
        );
        assert!(
            screen.buffer()[(0, 3)]
                .modifier
                .contains(Modifier::REVERSED)
        );

        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Char('n'));
        press(&mut app, KeyCode::Char('x'));
        app.batches[app.batch].rows[2].unread = false;
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('s'));
        let screen = render_backend(&app, true);
        let buffer = screen.buffer();
        assert!(buffer[(0, 3)].modifier.contains(Modifier::DIM));
        assert!(buffer[(0, 4)].modifier.contains(Modifier::DIM));
        assert!(
            !buffer[(0, 5)]
                .modifier
                .intersects(Modifier::DIM | Modifier::BOLD)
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
