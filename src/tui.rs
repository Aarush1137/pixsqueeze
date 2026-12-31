//! Interactive terminal UI (`pixsqueeze --tui <dir>`).
//!
//! Browse the images in a directory, tweak quality / max-width / format /
//! skip-if-smaller, press `r` (or Enter) to run the batch, and see
//! per-file and total savings bars. Originals are never overwritten —
//! output goes to a separate directory, exactly as in CLI mode.
//!
//! Keys: `q`/Esc quit · Tab switch pane · ↑/↓ (or j/k) move ·
//! ←/→ (or h/l) adjust a setting · `r`/Enter run.

use std::io::{self, Stdout};
use std::path::{Path, PathBuf};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::{
    compress_batch, discover_images, format_bytes, savings_bar, BatchReport, CompressOptions,
    FileStatus,
};

const MAX_WIDTH_PRESETS: [Option<u32>; 6] =
    [None, Some(640), Some(800), Some(1280), Some(1920), Some(2560)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Files,
    Settings,
}

/// Settings rows, in display order.
const SETTING_LABELS: [&str; 4] = ["Quality", "Max width", "Format", "Skip if not smaller"];

/// All TUI state. Kept separate from rendering so key handling is testable
/// without a terminal.
pub struct App {
    pub input_dir: PathBuf,
    pub output_dir: PathBuf,
    pub files: Vec<PathBuf>,
    pub selected_file: usize,
    pub selected_setting: usize,
    pub options: CompressOptions,
    pub report: Option<BatchReport>,
    pub status: String,
    pane: Pane,
    pending_run: bool,
    pub should_quit: bool,
}

impl App {
    pub fn new(input_dir: PathBuf, output_dir: PathBuf, options: CompressOptions) -> Result<Self> {
        let files = discover_images(&input_dir, options.recursive)?;
        let status = if files.is_empty() {
            format!("No JPEG/PNG/WebP images in {}", input_dir.display())
        } else {
            format!(
                "{} image(s) — adjust settings, then press r to compress into {}",
                files.len(),
                output_dir.display()
            )
        };
        Ok(Self {
            input_dir,
            output_dir,
            files,
            selected_file: 0,
            selected_setting: 0,
            options,
            report: None,
            status,
            pane: Pane::Files,
            pending_run: false,
            should_quit: false,
        })
    }

    pub fn selected_path(&self) -> Option<&Path> {
        self.files.get(self.selected_file).map(PathBuf::as_path)
    }

    /// Handle one key press. Returns nothing; inspect `should_quit`.
    pub fn on_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Tab | KeyCode::BackTab => {
                self.pane = match self.pane {
                    Pane::Files => Pane::Settings,
                    Pane::Settings => Pane::Files,
                };
            }
            KeyCode::Char('r') | KeyCode::Enter => {
                if self.files.is_empty() {
                    self.status = "Nothing to compress — no images found.".to_string();
                } else {
                    self.pending_run = true;
                    self.status = "Compressing…".to_string();
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_down(),
            KeyCode::Up | KeyCode::Char('k') => self.move_up(),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char('+') => self.adjust(1),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Char('-') => self.adjust(-1),
            _ => {}
        }
    }

    fn move_down(&mut self) {
        match self.pane {
            Pane::Files => {
                if !self.files.is_empty() {
                    self.selected_file = (self.selected_file + 1).min(self.files.len() - 1);
                }
            }
            Pane::Settings => {
                self.selected_setting =
                    (self.selected_setting + 1).min(SETTING_LABELS.len() - 1);
            }
        }
    }

    fn move_up(&mut self) {
        match self.pane {
            Pane::Files => self.selected_file = self.selected_file.saturating_sub(1),
            Pane::Settings => {
                self.selected_setting = self.selected_setting.saturating_sub(1);
            }
        }
    }

    /// Adjust the selected setting (in the Files pane, ←/→ adjust quality,
    /// the most common tweak).
    fn adjust(&mut self, delta: i32) {
        let row = if self.pane == Pane::Settings {
            self.selected_setting
        } else {
            0
        };
        match row {
            0 => {
                let q = self.options.quality as i32 + delta * 5;
                self.options.quality = q.clamp(1, 100) as u8;
            }
            1 => {
                let current = MAX_WIDTH_PRESETS
                    .iter()
                    .position(|p| *p == self.options.max_width)
                    .unwrap_or(0);
                let next = (current as i32 + delta)
                    .clamp(0, MAX_WIDTH_PRESETS.len() as i32 - 1) as usize;
                self.options.max_width = MAX_WIDTH_PRESETS[next];
            }
            2 => {
                self.options.format = if delta > 0 {
                    self.options.format.next()
                } else {
                    self.options.format.prev()
                };
            }
            _ => self.options.skip_if_smaller = !self.options.skip_if_smaller,
        }
        // Settings changed: stale results would mislead.
        if self.report.is_some() {
            self.status = "Settings changed — press r to run again.".to_string();
        }
    }

    fn run_batch(&mut self) {
        match compress_batch(&self.input_dir, &self.output_dir, &self.options) {
            Ok(report) => {
                self.status = format!(
                    "Done: {} compressed, {} skipped, {} error(s) — saved {} ({:.1}%)",
                    report.compressed_count,
                    report.skipped_count,
                    report.error_count,
                    format_bytes(report.total_saved_bytes.max(0) as u64),
                    report.savings_percent
                );
                self.report = Some(report);
            }
            Err(e) => self.status = format!("Error: {e:#}"),
        }
    }

    fn setting_value(&self, row: usize) -> String {
        match row {
            0 => format!("{}  {}", self.options.quality, savings_bar(self.options.quality as f64, 10)),
            1 => match self.options.max_width {
                Some(w) => format!("{w} px"),
                None => "original".to_string(),
            },
            2 => self.options.format.label().to_string(),
            _ => if self.options.skip_if_smaller { "on" } else { "off" }.to_string(),
        }
    }
}

/// Restores the terminal on drop, even on panic/error paths.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

/// Run the TUI until the user quits.
pub fn run(input_dir: PathBuf, output_dir: PathBuf, options: CompressOptions) -> Result<()> {
    let mut app = App::new(input_dir, output_dir, options)?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut guard = TerminalGuard {
        terminal: Terminal::new(backend)?,
    };
    guard.terminal.clear()?;

    loop {
        guard.terminal.draw(|frame| draw(frame, &app))?;
        if app.should_quit {
            break;
        }
        if app.pending_run {
            // Drawn once with "Compressing…" above; now do the work.
            app.pending_run = false;
            app.run_batch();
            continue;
        }
        if let Event::Key(key) = event::read()? {
            if key.kind == KeyEventKind::Press {
                app.on_key(key);
            }
        }
    }
    Ok(())
}

fn draw(frame: &mut Frame, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(3),
        ])
        .split(frame.area());

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            " pixsqueeze ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  {}  →  {}",
            app.input_dir.display(),
            app.output_dir.display()
        )),
    ]))
    .block(Block::default().borders(Borders::ALL).title("Batch image compressor"));
    frame.render_widget(header, chunks[0]);

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(chunks[1]);

    draw_files(frame, app, body[0]);

    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(6)])
        .split(body[1]);
    draw_settings(frame, app, right[0]);
    draw_results(frame, app, right[1]);

    let footer = Paragraph::new(format!(
        "{}\n q quit · Tab pane · ↑↓/jk move · ←→/hl adjust · r/Enter run",
        app.status
    ))
    .style(Style::default().fg(Color::DarkGray))
    .block(Block::default().borders(Borders::ALL));
    frame.render_widget(footer, chunks[2]);
}

fn pane_title(app: &App, pane: Pane, title: &str) -> String {
    if app.pane == pane {
        format!("▸ {title} ")
    } else {
        format!("  {title} ")
    }
}

fn draw_files(frame: &mut Frame, app: &App, area: Rect) {
    let items: Vec<ListItem> = app
        .files
        .iter()
        .map(|path| {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("?")
                .to_string();
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            // After a run, show this file's savings inline.
            let suffix = app
                .report
                .as_ref()
                .and_then(|r| r.files.iter().find(|f| &f.input == path))
                .map(|f| match f.status {
                    FileStatus::Compressed => format!(
                        "  → {}  {} {:.0}%",
                        format_bytes(f.output_bytes.unwrap_or(0)),
                        savings_bar(f.savings_percent, 10),
                        f.savings_percent
                    ),
                    FileStatus::SkippedNotSmaller => "  (skipped: not smaller)".to_string(),
                    FileStatus::Error => "  (error)".to_string(),
                })
                .unwrap_or_default();
            ListItem::new(format!("{name:<28} {:>10}{suffix}", format_bytes(size)))
        })
        .collect();

    let total: u64 = app
        .files
        .iter()
        .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .sum();
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(pane_title(
                    app,
                    Pane::Files,
                    &format!("Files ({} · {})", app.files.len(), format_bytes(total)),
                )),
        )
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▶ ");
    let mut state = ListState::default();
    if !app.files.is_empty() {
        state.select(Some(app.selected_file));
    }
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_settings(frame: &mut Frame, app: &App, area: Rect) {
    let items: Vec<ListItem> = SETTING_LABELS
        .iter()
        .enumerate()
        .map(|(row, label)| {
            let marker = if app.pane == Pane::Settings && row == app.selected_setting {
                "▶"
            } else {
                " "
            };
            ListItem::new(format!("{marker} {label:<20} ◂ {} ▸", app.setting_value(row)))
        })
        .collect();
    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(pane_title(app, Pane::Settings, "Settings")),
    );
    frame.render_widget(list, area);
}

fn draw_results(frame: &mut Frame, app: &App, area: Rect) {
    let block = Block::default().borders(Borders::ALL).title("  Results ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(report) = &app.report else {
        let text = Paragraph::new(
            "No run yet.\n\nPick quality / max-width, then press r.\n\
             Output goes to the directory above —\noriginals are never touched.",
        )
        .wrap(Wrap { trim: true });
        frame.render_widget(text, inner);
        return;
    };

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .split(inner);

    let summary = Paragraph::new(vec![
        Line::from(format!(
            "compressed {} · skipped {} · errors {}",
            report.compressed_count, report.skipped_count, report.error_count
        )),
        Line::from(format!(
            "{} → {}",
            format_bytes(report.total_original_bytes),
            format_bytes(report.total_output_bytes)
        )),
        Line::from(Span::styled(
            format!(
                "saved {} ({:.1}%)",
                format_bytes(report.total_saved_bytes.max(0) as u64),
                report.savings_percent
            ),
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        )),
    ]);
    frame.render_widget(summary, rows[0]);

    let gauge = Gauge::default()
        .percent(report.savings_percent.clamp(0.0, 100.0) as u16)
        .label(format!("total savings {:.1}%", report.savings_percent))
        .gauge_style(Style::default().fg(Color::Green));
    frame.render_widget(gauge, rows[1]);

    // Selected file's detail, or the top savers when nothing matches.
    let detail = app
        .selected_path()
        .and_then(|p| report.files.iter().find(|f| f.input == p));
    let lines: Vec<Line> = match detail {
        Some(f) => vec![
            Line::from(Span::styled(
                f.input
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("?")
                    .to_string(),
                Style::default().add_modifier(Modifier::BOLD),
            )),
            Line::from(format!(
                "{}×{} → {}×{}",
                f.original_width,
                f.original_height,
                f.output_width.unwrap_or(0),
                f.output_height.unwrap_or(0)
            )),
            Line::from(format!(
                "{} → {}",
                format_bytes(f.original_bytes),
                f.output_bytes.map(format_bytes).unwrap_or_else(|| "—".into())
            )),
            Line::from(Span::styled(
                format!("{} {:.1}% saved", savings_bar(f.savings_percent, 20), f.savings_percent),
                Style::default().fg(Color::Green),
            )),
            Line::from(f.message.clone().unwrap_or_default()),
        ],
        None => {
            let mut sorted: Vec<_> = report
                .files
                .iter()
                .filter(|f| f.status == FileStatus::Compressed)
                .collect();
            sorted.sort_by_key(|f| std::cmp::Reverse(f.saved_bytes));
            sorted
                .iter()
                .take(5)
                .map(|f| {
                    Line::from(format!(
                        "{} {} {:.0}%",
                        f.input.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
                        savings_bar(f.savings_percent, 10),
                        f.savings_percent
                    ))
                })
                .collect()
        }
    };
    frame.render_widget(
        Paragraph::new(lines).alignment(Alignment::Left).wrap(Wrap { trim: true }),
        rows[2],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn test_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.jpg", "b.png", "c.txt"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let app = App::new(
            dir.path().to_path_buf(),
            dir.path().join("out"),
            CompressOptions::default(),
        )
        .unwrap();
        (dir, app)
    }

    #[test]
    fn discovers_only_images_and_navigates() {
        let (_dir, mut app) = test_app();
        assert_eq!(app.files.len(), 2);
        app.on_key(key(KeyCode::Down));
        assert_eq!(app.selected_file, 1);
        app.on_key(key(KeyCode::Down)); // clamps at the end
        assert_eq!(app.selected_file, 1);
        app.on_key(key(KeyCode::Up));
        assert_eq!(app.selected_file, 0);
    }

    #[test]
    fn settings_adjust_with_arrows() {
        let (_dir, mut app) = test_app();
        app.on_key(key(KeyCode::Tab)); // → Settings pane
        assert_eq!(app.options.quality, 82);
        app.on_key(key(KeyCode::Right));
        assert_eq!(app.options.quality, 87);
        app.on_key(key(KeyCode::Left));
        app.on_key(key(KeyCode::Left));
        assert_eq!(app.options.quality, 77);

        app.on_key(key(KeyCode::Down)); // max width
        app.on_key(key(KeyCode::Right));
        assert_eq!(app.options.max_width, Some(640));
        app.on_key(key(KeyCode::Left));
        assert_eq!(app.options.max_width, None);

        app.on_key(key(KeyCode::Down)); // format
        app.on_key(key(KeyCode::Right));
        assert_eq!(app.options.format, crate::OutputFormat::Jpeg);

        app.on_key(key(KeyCode::Down)); // skip toggle
        app.on_key(key(KeyCode::Right));
        assert!(app.options.skip_if_smaller);
    }

    #[test]
    fn quality_clamps_and_q_quits() {
        let (_dir, mut app) = test_app();
        for _ in 0..30 {
            app.on_key(key(KeyCode::Right)); // Files pane: adjusts quality
        }
        assert_eq!(app.options.quality, 100);
        for _ in 0..40 {
            app.on_key(key(KeyCode::Left));
        }
        assert_eq!(app.options.quality, 1);
        app.on_key(key(KeyCode::Char('q')));
        assert!(app.should_quit);
    }
}
