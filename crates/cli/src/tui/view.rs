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
/        edit the filter; Enter keeps, Esc clears
S        cycle sort column
I        invert sort direction
Esc      clear the filter
?        this help
q        quit

Inbox
d        stage or unstage mark done
r        stage or unstage mark read
a        apply staged rows, after y

Triage
x        exclude the row, or include it again
s        cycle the row's action: keep, read, done
a        apply visible batch rows, after y
n p      next and previous batch; edits are dropped

Any key closes this help.";

pub fn draw(frame: &mut Frame, app: &App, now: Timestamp, color: bool) {
    let filter_height = if app.filter_input.is_some() {
        1 + u16::from(app.filter_error.is_some())
    } else {
        0
    };
    let [views, filter, header, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(filter_height),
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
    let mut titles = vec![
        tab(format!("Inbox {}", app.visible_items.len()), View::Inbox),
        tab(triage, View::Triage),
        Span::raw("  ? help"),
    ];
    if !app.filter_text.is_empty() {
        titles.push(Span::raw(format!("  filter: {}", clean(&app.filter_text))));
    }
    frame.render_widget(Line::from(titles), views);
    if let Some(input) = &app.filter_input {
        let input = format!("/ {}", clean(input));
        let [input_area, error_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(filter);
        let scroll = input
            .width()
            .saturating_sub(input_area.width.saturating_sub(1) as usize);
        let cursor = input.width().saturating_sub(scroll) as u16;
        frame.render_widget(Paragraph::new(input).scroll((0, scroll as u16)), input_area);
        if input_area.width > 0 && input_area.height > 0 {
            frame.set_cursor_position((input_area.x + cursor, input_area.y));
        }
        if let Some(error) = &app.filter_error {
            let mut style = Style::new().add_modifier(Modifier::BOLD);
            if color {
                style = style.fg(Color::LightRed);
            }
            frame.render_widget(
                Line::styled(format!("error: {}", clean(error)), style),
                error_area,
            );
        }
    }
    let status_text = if app.filter_input.is_some() {
        "Enter keep  Esc clear  Backspace edit"
    } else if app.status.is_empty() {
        match app.view {
            View::Inbox => {
                "d stage done  r stage read  a apply  / filter  S sort  I invert  Esc clear  ? help"
            }
            View::Triage => {
                "x exclude  s action  a apply  n/p batches  / filter  S sort  I invert  Esc clear  ? help"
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
            let rows = app.visible_items.iter().map(|&index| {
                let i = &app.items[index];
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
                if app.items.is_empty() {
                    "Nothing needs you."
                } else {
                    "No matching inbox items."
                },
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
            let displayed = app.visible_rows.iter().map(|&index| {
                let r = &rows[index];
                let e = &app.edits[index];
                let mut cells = triage::cells(r, e).to_vec();
                cells.insert(1, r.tier.as_str().into());
                DisplayRow {
                    cells: cells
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
                }
            });
            (
                &[
                    "action",
                    "tier",
                    "repository",
                    "kind",
                    "reason",
                    "state",
                    "*",
                    "age",
                    "title",
                ],
                displayed.collect(),
                app.row,
                if rows.is_empty() {
                    "No pending proposals."
                } else {
                    "No matching proposals in this batch."
                },
            )
        }
    };
    if rows.is_empty() {
        frame.render_widget(Line::raw(empty), body);
        return;
    }
    let head: Vec<_> = head.iter().map(|name| app.sort_header(name)).collect();
    frame.render_stateful_widget(
        table(&head, rows, color),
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

/// Columns as wide as their widest cell when space permits, reserving room for the title; cells cleaned of
/// control characters, since forge text must not drive the terminal.
fn table(head: &[String], mut rows: Vec<DisplayRow>, color: bool) -> Table<'static> {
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
        .chain([Constraint::Min(10)])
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
            Row::new(head.to_vec())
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
                "\"tier↑   stage  repository    kind         reason            state  *  age↑  title"
            ),
            "{screen}"
        );
        assert!(
            lines[3].starts_with(
                "\"notify  done   example/repo  PullRequest  review_requested         *  4h    Title 4"
            ),
            "{screen}"
        );
        assert!(lines[5].contains("2h    Title b"), "{screen}");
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
        assert!(
            lines[2].starts_with("\"action  tier       repository"),
            "{screen}"
        );
        assert!(
            lines[3].starts_with("\"x       on-demand  example/repo"),
            "{screen}"
        );
        assert!(
            lines[4].starts_with("\"keep    on-demand  example/repo"),
            "{screen}"
        );
        assert!(
            lines[5].starts_with("\"done    on-demand  example/repo"),
            "{screen}"
        );
        assert!(
            lines[7].starts_with("\"apply 3 of 3 rows? y applies"),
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
            screen.contains("mention         *  1h    Evil[2Jtitle"),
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
    fn draws_filtered_and_sorted_rows() {
        let f = fixture();
        let mut app = f.app(None);
        app.set_filter("tier:notify").unwrap();
        let screen = render(&app);
        assert!(screen.contains("Inbox 1"));
        assert!(screen.contains("filter: tier:notify"));
        assert!(screen.contains("Title 4"));
        assert!(!screen.contains("Title b"));

        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Char('x'));
        let screen = render(&app);
        assert!(screen.contains("/ tier:notifyx"));
        assert!(screen.contains("error:"));
        assert!(screen.contains("Title 4"));
        assert!(!screen.contains("Title b"));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('I'));
        let screen = render(&app);
        assert!(screen.contains("tier↓"));
        assert!(screen.contains("age↓"));
        assert!(screen.lines().nth(3).unwrap().contains("Title b"));

        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Char('n'));
        app.set_filter("no match").unwrap();
        assert!(render(&app).contains("No matching proposals in this batch."));
        app.set_filter("\"Title 2\"").unwrap();
        press(&mut app, KeyCode::Char('a'));
        let screen = render(&app);
        assert!(screen.contains("Title 2"));
        assert!(!screen.contains("Title 3"));
        assert!(screen.contains("apply 1 of 3 rows?"));
    }

    #[test]
    fn narrow_terminal_keeps_the_title_visible() {
        let f = fixture();
        let mut app = f.app(None);
        app.items[0].repo.0 = "octo-org/a-long-repository-name".into();
        app.items[0].state = Some(PullState::Merged);
        let mut terminal = Terminal::new(TestBackend::new(80, 8)).unwrap();
        terminal
            .draw(|frame| draw(frame, &app, at(12), false))
            .unwrap();
        let screen = terminal.backend().to_string();
        assert!(screen.contains("Title 4"), "{screen}");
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
