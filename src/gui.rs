//! Desktop GUI (`pixsqueeze --gui [input]`), built with eframe/egui + rfd.
//!
//! Modelled on mainstream image compressors (TinyPNG's drop-and-go queue,
//! ImageOptim's per-file savings list, Caesium's quality / max-width /
//! output-folder controls): add files or a folder with the native picker
//! (or drag & drop), set quality, max-width and output format, hit
//! **Compress**, and watch a progress gauge plus a per-file savings table
//! with a total-savings gauge. The batch itself runs on a background
//! thread over the same [`crate::compress_paths_with_progress`] engine as
//! the CLI/TUI, so originals are never overwritten — output goes to a
//! separate folder and name collisions get `-1`, `-2`, … suffixes.
//!
//! [`GuiApp`] state and queue logic are deliberately window-free so they
//! can be unit-tested headless; only [`run`] opens a window.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

use anyhow::Result;
use eframe::egui;

use crate::{
    compress_paths_with_progress, discover_images, format_bytes, is_supported_image, BatchReport,
    CompressOptions, FileStatus, OutputFormat,
};

const ACCENT: egui::Color32 = egui::Color32::from_rgb(0x2e, 0xb8, 0x72);
const MAX_WIDTH_PRESETS: [u32; 4] = [800, 1280, 1920, 2560];

/// One queued image, remembering which picked source (file or folder) it
/// came from so its remove button can drop that whole source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    pub path: PathBuf,
    pub source: usize,
}

enum GuiEvent {
    Progress(usize, usize),
    Done(std::result::Result<BatchReport, String>),
}

/// All GUI state. Rendering lives in the `eframe::App` impl below; every
/// state transition here is testable without a window.
pub struct GuiApp {
    /// Picked files and/or folders, in pick order, deduplicated.
    pub sources: Vec<PathBuf>,
    /// Images discovered under `sources` (respecting `recursive`).
    pub queue: Vec<QueueEntry>,
    pub output_dir: PathBuf,
    /// True once the user (or a CLI `-o`) chose the output folder; until
    /// then adding a first source points output at `<source>/pixsqueeze-out`.
    output_chosen: bool,
    pub quality: u8,
    pub limit_width: bool,
    pub max_width: u32,
    pub format: OutputFormat,
    pub skip_if_smaller: bool,
    pub recursive: bool,
    pub report: Option<BatchReport>,
    pub status: String,
    pub error: Option<String>,
    pub busy: bool,
    /// `(done, total)` files in the running batch.
    pub progress: (usize, usize),
    events: Option<Receiver<GuiEvent>>,
}

impl GuiApp {
    /// Seed from CLI arguments: an optional input file/folder, an optional
    /// explicit output directory, and the shared compression options.
    pub fn new(
        input: Option<PathBuf>,
        output: Option<PathBuf>,
        options: CompressOptions,
    ) -> Self {
        let output_chosen = output.is_some();
        let output_dir = output.unwrap_or_else(|| default_output_for(input.as_deref()));
        let mut app = Self {
            sources: Vec::new(),
            queue: Vec::new(),
            output_dir,
            output_chosen,
            quality: options.quality.clamp(1, 100),
            limit_width: options.max_width.is_some(),
            max_width: options.max_width.unwrap_or(1920).max(1),
            format: options.format,
            skip_if_smaller: options.skip_if_smaller,
            recursive: options.recursive,
            report: None,
            status: "Add images or a folder to get started.".to_string(),
            error: None,
            busy: false,
            progress: (0, 0),
            events: None,
        };
        if let Some(input) = input {
            app.add_paths([input]);
        }
        app
    }

    /// Current settings as engine options.
    pub fn options(&self) -> CompressOptions {
        CompressOptions {
            quality: self.quality.clamp(1, 100),
            max_width: self.limit_width.then_some(self.max_width.max(1)),
            max_height: None,
            format: self.format,
            skip_if_smaller: self.skip_if_smaller,
            recursive: self.recursive,
        }
    }

    pub fn can_compress(&self) -> bool {
        !self.busy && !self.queue.is_empty()
    }

    pub fn queue_total_bytes(&self) -> u64 {
        self.queue
            .iter()
            .map(|e| std::fs::metadata(&e.path).map(|m| m.len()).unwrap_or(0))
            .sum()
    }

    /// Add picked/dropped files and folders. Unsupported files, missing
    /// paths and duplicates are ignored. Returns how many sources were
    /// actually added.
    pub fn add_paths(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let mut added = 0;
        for path in paths {
            let usable = path.is_dir() || (path.is_file() && is_supported_image(&path));
            if !usable || self.sources.iter().any(|s| same_source(s, &path)) {
                continue;
            }
            if self.sources.is_empty() && !self.output_chosen {
                self.output_dir = default_output_for(Some(&path));
            }
            self.sources.push(path);
            added += 1;
        }
        if added > 0 {
            self.report = None;
            self.error = None;
            self.refresh_queue();
            self.status = format!(
                "{} image(s) queued ({}) — set quality, then Compress.",
                self.queue.len(),
                format_bytes(self.queue_total_bytes())
            );
        }
        added
    }

    /// Remove one picked source (and every queued image that came from it).
    pub fn remove_source(&mut self, source: usize) {
        if source >= self.sources.len() {
            return;
        }
        self.sources.remove(source);
        self.report = None;
        self.refresh_queue();
        self.status = if self.queue.is_empty() {
            "Queue cleared — add images or a folder.".to_string()
        } else {
            format!("{} image(s) queued.", self.queue.len())
        };
    }

    pub fn clear(&mut self) {
        self.sources.clear();
        self.queue.clear();
        self.report = None;
        self.error = None;
        self.status = "Queue cleared — add images or a folder.".to_string();
    }

    /// Re-discover queued images from the sources (call after toggling
    /// `recursive`). A file reachable via two sources is queued once.
    pub fn refresh_queue(&mut self) {
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut queue = Vec::new();
        for (source, path) in self.sources.iter().enumerate() {
            if let Ok(files) = discover_images(path, self.recursive) {
                for file in files {
                    let key = std::fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
                    if seen.insert(key) {
                        queue.push(QueueEntry { path: file, source });
                    }
                }
            }
        }
        self.queue = queue;
    }

    /// Start compressing on a background thread. Returns false when there
    /// is nothing to do or a batch is already running.
    pub fn start_compress(&mut self) -> bool {
        if !self.can_compress() {
            return false;
        }
        let (tx, rx) = channel::<GuiEvent>();
        let progress_tx: Sender<GuiEvent> = tx.clone();
        let sources = self.sources.clone();
        let output_dir = self.output_dir.clone();
        let options = self.options();
        self.busy = true;
        self.error = None;
        self.report = None;
        self.progress = (0, self.queue.len());
        self.status = format!("Compressing {} image(s)…", self.queue.len());
        self.events = Some(rx);
        std::thread::spawn(move || {
            let result = compress_paths_with_progress(
                &sources,
                &output_dir,
                &options,
                move |done, total| {
                    let _ = progress_tx.send(GuiEvent::Progress(done, total));
                },
            )
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(GuiEvent::Done(result));
        });
        true
    }

    /// Drain background-thread events. Called every frame; also directly
    /// by headless tests.
    pub fn poll(&mut self) {
        let Some(rx) = &self.events else { return };
        let mut finished = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                GuiEvent::Progress(done, total) => self.progress = (done, total),
                GuiEvent::Done(Ok(report)) => {
                    self.status = format!(
                        "Done: {} compressed, {} skipped, {} error(s) — saved {} ({:.1}%) → {}",
                        report.compressed_count,
                        report.skipped_count,
                        report.error_count,
                        format_bytes(report.total_saved_bytes.max(0) as u64),
                        report.savings_percent,
                        self.output_dir.display()
                    );
                    self.report = Some(report);
                    finished = true;
                }
                GuiEvent::Done(Err(message)) => {
                    self.error = Some(message);
                    self.status = "Compression failed.".to_string();
                    finished = true;
                }
            }
        }
        if finished {
            self.busy = false;
            self.events = None;
        }
    }

    /// What the quality slider means for the chosen output format.
    pub fn quality_hint(&self) -> &'static str {
        match self.format {
            OutputFormat::Jpeg => "JPEG encoder quality — lower is smaller.",
            OutputFormat::Png => "PNG is lossless — quality sets compression effort.",
            OutputFormat::Webp => "WebP output is lossless — quality has no effect.",
            OutputFormat::Same => {
                "JPEG quality / PNG effort per file; WebP stays lossless."
            }
        }
    }
}

/// `<dir>/pixsqueeze-out` for a folder, beside the file for a file,
/// `./pixsqueeze-out` when nothing is picked yet.
fn default_output_for(input: Option<&Path>) -> PathBuf {
    match input {
        Some(path) if path.is_dir() => path.join("pixsqueeze-out"),
        Some(path) => path
            .parent()
            .map(|p| p.join("pixsqueeze-out"))
            .unwrap_or_else(|| PathBuf::from("pixsqueeze-out")),
        None => PathBuf::from("pixsqueeze-out"),
    }
}

fn same_source(a: &Path, b: &Path) -> bool {
    a == b
        || match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(ca), Ok(cb)) => ca == cb,
            _ => false,
        }
}

/// Open the GUI window and run until it is closed.
pub fn run(input: Option<PathBuf>, output: Option<PathBuf>, options: CompressOptions) -> Result<()> {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("pixsqueeze")
            .with_inner_size([1020.0, 760.0])
            .with_min_inner_size([760.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "pixsqueeze",
        native_options,
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            cc.egui_ctx.global_style_mut(|style| {
                style.spacing.item_spacing = egui::vec2(8.0, 8.0);
                style.spacing.button_padding = egui::vec2(10.0, 6.0);
            });
            Ok(Box::new(GuiApp::new(input, output, options)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("could not open the GUI window: {e}"))
}

impl eframe::App for GuiApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        if self.busy {
            ui.ctx().request_repaint();
        }
        self.handle_dropped_files(ui.ctx());

        egui::CentralPanel::default_margins().show(ui, |ui| {
            self.header(ui);
            ui.separator();
            self.toolbar(ui);
            self.settings(ui);
            self.compress_row(ui);
            if let Some(error) = &self.error {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            } else {
                ui.label(&self.status);
            }
            ui.separator();
            if self.report.is_some() {
                self.results_table(ui);
            } else {
                self.queue_table(ui);
            }
            ui.separator();
            ui.small(
                "Originals are never overwritten — output goes to the folder above and \
                 name collisions get -1, -2, … suffixes.  CLI: pixsqueeze <dir> · TUI: pixsqueeze --tui <dir>",
            );
        });
    }
}

impl GuiApp {
    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() && !self.busy {
            self.add_paths(dropped);
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(egui::RichText::new("pixsqueeze").color(ACCENT));
            ui.label("Batch-compress JPEG, PNG and WebP — originals are never overwritten.");
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.busy, egui::Button::new("Add files…"))
                .clicked()
            {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title("Add images")
                    .add_filter("Images (JPEG, PNG, WebP)", &["jpg", "jpeg", "png", "webp"])
                    .pick_files()
                {
                    self.add_paths(files);
                }
            }
            if ui
                .add_enabled(!self.busy, egui::Button::new("Add folder…"))
                .clicked()
            {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title("Add a folder of images")
                    .pick_folder()
                {
                    self.add_paths([folder]);
                }
            }
            if ui
                .add_enabled(
                    !self.busy && !self.sources.is_empty(),
                    egui::Button::new("Clear queue"),
                )
                .clicked()
            {
                self.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(format!(
                    "{} image(s) · {}",
                    self.queue.len(),
                    format_bytes(self.queue_total_bytes())
                ));
            });
        });
        if self.queue.is_empty() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_min_height(72.0);
                ui.vertical_centered(|ui| {
                    ui.add_space(14.0);
                    ui.strong("Drop images or folders here");
                    ui.small("or use Add files / Add folder — JPEG, PNG and WebP");
                });
            });
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        let mut recursive_changed = false;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            egui::Grid::new("settings")
                .num_columns(2)
                .spacing([14.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Quality");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Slider::new(&mut self.quality, 1..=100).text("quality"),
                        );
                        ui.small(self.quality_hint());
                    });
                    ui.end_row();

                    ui.label("Max width");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.limit_width, "Limit");
                        ui.add_enabled(
                            self.limit_width,
                            egui::Slider::new(&mut self.max_width, 64..=8000)
                                .logarithmic(true)
                                .text("px"),
                        );
                        ui.add_enabled(
                            self.limit_width,
                            egui::DragValue::new(&mut self.max_width)
                                .range(64..=16000)
                                .suffix(" px"),
                        );
                        for preset in MAX_WIDTH_PRESETS {
                            if ui
                                .add_enabled(
                                    self.limit_width,
                                    egui::Button::new(preset.to_string()),
                                )
                                .clicked()
                            {
                                self.max_width = preset;
                            }
                        }
                        ui.small("downscale only, aspect kept");
                    });
                    ui.end_row();

                    ui.label("Format");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.format, OutputFormat::Same, "Same as input");
                        ui.selectable_value(&mut self.format, OutputFormat::Jpeg, "JPEG");
                        ui.selectable_value(&mut self.format, OutputFormat::Png, "PNG");
                        ui.selectable_value(&mut self.format, OutputFormat::Webp, "WebP");
                    });
                    ui.end_row();

                    ui.label("Options");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.skip_if_smaller, "Skip if not smaller");
                        recursive_changed = ui
                            .checkbox(&mut self.recursive, "Include subfolders")
                            .changed();
                    });
                    ui.end_row();

                    ui.label("Output folder");
                    ui.horizontal(|ui| {
                        ui.monospace(self.output_dir.display().to_string());
                        if ui.button("Choose…").clicked() {
                            if let Some(folder) = rfd::FileDialog::new()
                                .set_title("Output folder (originals are never overwritten)")
                                .pick_folder()
                            {
                                self.output_dir = folder;
                                self.output_chosen = true;
                            }
                        }
                        if ui
                            .add_enabled(self.output_dir.is_dir(), egui::Button::new("Open"))
                            .clicked()
                        {
                            if let Err(e) = open_folder(&self.output_dir) {
                                self.error = Some(e);
                            }
                        }
                    });
                    ui.end_row();
                });
        });
        if recursive_changed {
            self.report = None;
            self.refresh_queue();
            self.status = format!("{} image(s) queued.", self.queue.len());
        }
    }

    fn compress_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let button = egui::Button::new(
                egui::RichText::new(if self.busy { "Compressing…" } else { "Compress" })
                    .size(18.0)
                    .strong()
                    .color(egui::Color32::WHITE),
            )
            .fill(ACCENT)
            .min_size(egui::vec2(220.0, 42.0));
            if ui.add_enabled(self.can_compress(), button).clicked() {
                self.start_compress();
            }
            if self.busy {
                let (done, total) = self.progress;
                let fraction = if total == 0 {
                    0.0
                } else {
                    done as f32 / total as f32
                };
                ui.spinner();
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(320.0)
                        .text(format!("{done} / {total} files")),
                );
            } else if let Some(report) = &self.report {
                // Total-savings gauge, TinyPNG-style.
                ui.add(
                    egui::ProgressBar::new(
                        (report.savings_percent.clamp(0.0, 100.0) / 100.0) as f32,
                    )
                    .desired_width(420.0)
                    .fill(ACCENT)
                    .text(format!(
                        "Total {} → {} · saved {} ({:.1}%)",
                        format_bytes(report.total_original_bytes),
                        format_bytes(report.total_output_bytes),
                        format_bytes(report.total_saved_bytes.max(0) as u64),
                        report.savings_percent
                    )),
                );
            }
        });
    }

    fn queue_table(&mut self, ui: &mut egui::Ui) {
        if self.queue.is_empty() {
            return;
        }
        let mut remove_source: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("queue")
                    .striped(true)
                    .num_columns(4)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong("File");
                        ui.strong("Size");
                        ui.strong("From");
                        ui.strong("");
                        ui.end_row();
                        for entry in &self.queue {
                            ui.label(file_name(&entry.path))
                                .on_hover_text(entry.path.display().to_string());
                            let size = std::fs::metadata(&entry.path)
                                .map(|m| m.len())
                                .unwrap_or(0);
                            ui.label(format_bytes(size));
                            ui.small(
                                self.sources
                                    .get(entry.source)
                                    .map(|s| s.display().to_string())
                                    .unwrap_or_default(),
                            );
                            if ui
                                .add_enabled(!self.busy, egui::Button::new("✕"))
                                .on_hover_text("Remove this file/folder from the queue")
                                .clicked()
                            {
                                remove_source = Some(entry.source);
                            }
                            ui.end_row();
                        }
                    });
            });
        if let Some(source) = remove_source {
            self.remove_source(source);
        }
    }

    fn results_table(&mut self, ui: &mut egui::Ui) {
        let Some(report) = self.report.clone() else {
            return;
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("results")
                    .striped(true)
                    .num_columns(7)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        for heading in ["File", "Before", "After", "Saved", "Savings", "", "Status"] {
                            ui.strong(heading);
                        }
                        ui.end_row();
                        for file in &report.files {
                            ui.label(file_name(&file.input))
                                .on_hover_text(file.input.display().to_string());
                            ui.label(format_bytes(file.original_bytes));
                            ui.label(
                                file.output_bytes
                                    .map(format_bytes)
                                    .unwrap_or_else(|| "—".to_string()),
                            );
                            ui.label(if file.saved_bytes > 0 {
                                format_bytes(file.saved_bytes as u64)
                            } else {
                                "—".to_string()
                            });
                            ui.label(format!("{:.1}%", file.savings_percent));
                            ui.add(
                                egui::ProgressBar::new(
                                    (file.savings_percent.clamp(0.0, 100.0) / 100.0) as f32,
                                )
                                .desired_width(110.0)
                                .fill(ACCENT),
                            );
                            match file.status {
                                FileStatus::Compressed => {
                                    ui.colored_label(ACCENT, "compressed");
                                }
                                FileStatus::SkippedNotSmaller => {
                                    ui.colored_label(
                                        egui::Color32::YELLOW,
                                        "skipped — not smaller",
                                    );
                                }
                                FileStatus::Error => {
                                    let label = ui.colored_label(egui::Color32::LIGHT_RED, "error");
                                    if let Some(message) = &file.message {
                                        label.on_hover_text(message);
                                    }
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("?")
        .to_string()
}

/// Reveal the output folder in the OS file manager.
fn open_folder(path: &Path) -> std::result::Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = std::process::Command::new("explorer");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = std::process::Command::new("xdg-open");
    command
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not open {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> GuiApp {
        GuiApp::new(None, None, CompressOptions::default())
    }

    /// Dummy image files: queue discovery only looks at extensions.
    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        std::fs::create_dir_all(photos.join("nested")).unwrap();
        for rel in ["a.jpg", "b.png", "notes.txt", "nested/c.webp"] {
            std::fs::write(photos.join(rel), b"x").unwrap();
        }
        (dir, photos)
    }

    #[test]
    fn add_folder_queues_images_and_recursive_toggle_refreshes() {
        let (_dir, photos) = fixture();
        let mut app = app();
        assert!(!app.can_compress());
        assert_eq!(app.add_paths([photos.clone()]), 1);
        assert_eq!(app.queue.len(), 2, "txt ignored, nested excluded");
        assert!(app.can_compress());
        // Default output sits inside the picked folder, separate from originals.
        assert_eq!(app.output_dir, photos.join("pixsqueeze-out"));

        app.recursive = true;
        app.refresh_queue();
        assert_eq!(app.queue.len(), 3);

        // Re-adding the same folder or a file already inside it adds no
        // duplicate queue entries.
        assert_eq!(app.add_paths([photos.clone()]), 0);
        app.add_paths([photos.join("a.jpg")]);
        assert_eq!(app.queue.len(), 3);
    }

    #[test]
    fn add_files_ignores_unsupported_and_remove_clear_work() {
        let (_dir, photos) = fixture();
        let mut app = app();
        let added = app.add_paths([
            photos.join("a.jpg"),
            photos.join("notes.txt"),
            photos.join("missing.jpg"),
        ]);
        assert_eq!(added, 1);
        assert_eq!(app.queue.len(), 1);
        assert_eq!(app.output_dir, photos.join("pixsqueeze-out"));

        app.remove_source(0);
        assert!(app.queue.is_empty());
        assert!(!app.can_compress());

        app.add_paths([photos]);
        assert_eq!(app.queue.len(), 2);
        app.clear();
        assert!(app.sources.is_empty() && app.queue.is_empty());
    }

    #[test]
    fn explicit_output_is_not_overridden_by_adding() {
        let (_dir, photos) = fixture();
        let chosen = photos.join("elsewhere");
        let mut app = GuiApp::new(None, Some(chosen.clone()), CompressOptions::default());
        app.add_paths([photos]);
        assert_eq!(app.output_dir, chosen);
    }

    #[test]
    fn settings_map_to_engine_options() {
        let mut app = GuiApp::new(
            None,
            None,
            CompressOptions {
                quality: 75,
                max_width: Some(1280),
                format: OutputFormat::Webp,
                skip_if_smaller: true,
                recursive: true,
                ..Default::default()
            },
        );
        let options = app.options();
        assert_eq!(options.quality, 75);
        assert_eq!(options.max_width, Some(1280));
        assert_eq!(options.format, OutputFormat::Webp);
        assert!(options.skip_if_smaller && options.recursive);
        assert!(app.quality_hint().contains("lossless"));

        app.limit_width = false;
        assert_eq!(app.options().max_width, None);
        app.format = OutputFormat::Jpeg;
        assert!(app.quality_hint().contains("JPEG"));
    }

    #[test]
    fn compress_runs_on_background_thread_and_reports() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("photo.jpg");
        // Noisy gradient so re-encoding at lower quality really shrinks.
        let img = image::ImageBuffer::from_fn(400, 300, |x, y| {
            let n = ((x * 37 + y * 91) % 64) as u8;
            image::Rgb([(x % 256) as u8, (y % 256) as u8, n])
        });
        image::DynamicImage::ImageRgb8(img).save(&input).unwrap();
        let original = std::fs::read(&input).unwrap();

        let output = dir.path().join("out");
        let mut app = GuiApp::new(
            Some(input.clone()),
            Some(output.clone()),
            CompressOptions { quality: 60, max_width: Some(200), ..Default::default() },
        );
        assert!(app.start_compress());
        assert!(app.busy);
        assert!(!app.start_compress(), "second run while busy is refused");

        for _ in 0..200 {
            app.poll();
            if !app.busy {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(!app.busy, "batch should finish");
        assert_eq!(app.progress, (1, 1));
        let report = app.report.expect("report after run");
        assert_eq!(report.compressed_count, 1);
        assert_eq!(report.files[0].output_width, Some(200));
        assert!(output.join("photo.jpg").exists());
        assert_eq!(std::fs::read(&input).unwrap(), original, "original untouched");
    }
}
