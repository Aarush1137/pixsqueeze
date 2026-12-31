//! pixsqueeze — batch resize and re-encode JPEG, PNG and WebP images.
//!
//! The library core is UI-free: [`compress_batch`] / [`compress_paths`]
//! discover images, process them in parallel with rayon, never overwrite an
//! original (or any existing file), and return a [`BatchReport`] that the
//! CLI prints as text or JSON and the TUI/GUI render with savings bars.
//!
//! ```no_run
//! use std::path::Path;
//! use pixsqueeze::{compress_batch, CompressOptions};
//!
//! let report = compress_batch(
//!     Path::new("photos"),
//!     Path::new("photos-small"),
//!     &CompressOptions::default(),
//! ).unwrap();
//! println!("saved {} bytes", report.total_saved_bytes);
//! ```

pub mod gui;
pub mod tui;

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::webp::WebPEncoder;
use image::{DynamicImage, ExtendedColorType, ImageEncoder};
use rayon::prelude::*;
use serde::Serialize;
use walkdir::WalkDir;

/// Output encoding. `Same` keeps each file's own format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Same,
    Jpeg,
    Png,
    Webp,
}

impl OutputFormat {
    /// Next format, for cycling in the TUI.
    pub fn next(self) -> Self {
        match self {
            Self::Same => Self::Jpeg,
            Self::Jpeg => Self::Png,
            Self::Png => Self::Webp,
            Self::Webp => Self::Same,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Same => Self::Webp,
            Self::Jpeg => Self::Same,
            Self::Png => Self::Jpeg,
            Self::Webp => Self::Png,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Same => "same as input",
            Self::Jpeg => "jpeg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }

    /// Concrete format for a given input path (resolves `Same`).
    fn resolve(self, input: &Path) -> Option<Self> {
        match self {
            Self::Same => format_of_path(input),
            other => Some(other),
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Same => "",
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }
}

impl std::fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl FromStr for OutputFormat {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "same" => Ok(Self::Same),
            "jpeg" | "jpg" => Ok(Self::Jpeg),
            "png" => Ok(Self::Png),
            "webp" => Ok(Self::Webp),
            other => Err(format!("unknown format '{other}' (same|jpeg|png|webp)")),
        }
    }
}

/// Options shared by the CLI and the TUI.
#[derive(Debug, Clone)]
pub struct CompressOptions {
    /// 1–100. JPEG quality directly; PNG maps it to compression effort;
    /// WebP output is lossless (the `image` crate's WebP encoder).
    pub quality: u8,
    /// Downscale (never upscale) so width is at most this many pixels.
    pub max_width: Option<u32>,
    /// Downscale (never upscale) so height is at most this many pixels.
    pub max_height: Option<u32>,
    pub format: OutputFormat,
    /// Skip writing a file whose re-encode is not smaller than the original
    /// ("already smaller" than anything we can produce).
    pub skip_if_smaller: bool,
    /// Recurse into sub-directories when the input is a directory.
    pub recursive: bool,
}

impl Default for CompressOptions {
    fn default() -> Self {
        Self {
            quality: 82,
            max_width: None,
            max_height: None,
            format: OutputFormat::Same,
            skip_if_smaller: false,
            recursive: false,
        }
    }
}

impl CompressOptions {
    pub fn validate(&self) -> Result<()> {
        if !(1..=100).contains(&self.quality) {
            bail!("quality must be between 1 and 100 (got {})", self.quality);
        }
        if self.max_width == Some(0) {
            bail!("max-width must be greater than 0");
        }
        if self.max_height == Some(0) {
            bail!("max-height must be greater than 0");
        }
        Ok(())
    }
}

/// What happened to one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Compressed,
    /// Re-encode was not smaller and `skip_if_smaller` was set.
    SkippedNotSmaller,
    Error,
}

/// Per-file result.
#[derive(Debug, Clone, Serialize)]
pub struct FileReport {
    pub input: PathBuf,
    /// `None` when skipped or on error — nothing was written.
    pub output: Option<PathBuf>,
    pub original_bytes: u64,
    pub output_bytes: Option<u64>,
    /// `original - output`; negative if the output grew. 0 when not written.
    pub saved_bytes: i64,
    /// Percentage saved, e.g. `42.5` means 42.5% smaller.
    pub savings_percent: f64,
    pub original_width: u32,
    pub original_height: u32,
    pub output_width: Option<u32>,
    pub output_height: Option<u32>,
    pub status: FileStatus,
    pub message: Option<String>,
}

impl FileReport {
    fn error(input: &Path, original_bytes: u64, message: String) -> Self {
        Self {
            input: input.to_path_buf(),
            output: None,
            original_bytes,
            output_bytes: None,
            saved_bytes: 0,
            savings_percent: 0.0,
            original_width: 0,
            original_height: 0,
            output_width: None,
            output_height: None,
            status: FileStatus::Error,
            message: Some(message),
        }
    }
}

/// Whole-batch result. Totals cover files that were actually written, so
/// `total_saved_bytes` is exactly what you gain on disk.
#[derive(Debug, Clone, Serialize)]
pub struct BatchReport {
    pub files: Vec<FileReport>,
    pub total_original_bytes: u64,
    pub total_output_bytes: u64,
    pub total_saved_bytes: i64,
    pub savings_percent: f64,
    pub compressed_count: usize,
    pub skipped_count: usize,
    pub error_count: usize,
}

impl BatchReport {
    pub fn from_files(files: Vec<FileReport>) -> Self {
        let mut total_original_bytes = 0u64;
        let mut total_output_bytes = 0u64;
        let (mut compressed_count, mut skipped_count, mut error_count) = (0, 0, 0);
        for f in &files {
            match f.status {
                FileStatus::Compressed => {
                    compressed_count += 1;
                    total_original_bytes += f.original_bytes;
                    total_output_bytes += f.output_bytes.unwrap_or(0);
                }
                FileStatus::SkippedNotSmaller => skipped_count += 1,
                FileStatus::Error => error_count += 1,
            }
        }
        let total_saved_bytes = total_original_bytes as i64 - total_output_bytes as i64;
        let savings_percent = percent_saved(total_original_bytes, total_output_bytes);
        Self {
            files,
            total_original_bytes,
            total_output_bytes,
            total_saved_bytes,
            savings_percent,
            compressed_count,
            skipped_count,
            error_count,
        }
    }
}

/// Percentage saved going from `original` to `output` bytes.
pub fn percent_saved(original: u64, output: u64) -> f64 {
    if original == 0 {
        return 0.0;
    }
    (original as f64 - output as f64) / original as f64 * 100.0
}

/// Human-readable byte size, e.g. `1.4 MiB`.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Concrete format implied by a path's extension, if supported.
pub fn format_of_path(path: &Path) -> Option<OutputFormat> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => Some(OutputFormat::Jpeg),
        Some("png") => Some(OutputFormat::Png),
        Some("webp") => Some(OutputFormat::Webp),
        _ => None,
    }
}

pub fn is_supported_image(path: &Path) -> bool {
    format_of_path(path).is_some()
}

/// Find supported images under `input` (a single file or a directory),
/// sorted by path for deterministic output.
pub fn discover_images(input: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    if input.is_file() {
        if is_supported_image(input) {
            return Ok(vec![input.to_path_buf()]);
        }
        bail!("{} is not a JPEG, PNG or WebP image", input.display());
    }
    if !input.is_dir() {
        bail!("input {} does not exist", input.display());
    }
    let walker = WalkDir::new(input).max_depth(if recursive { usize::MAX } else { 1 });
    let mut files: Vec<PathBuf> = walker
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && is_supported_image(e.path()))
        .map(|e| e.into_path())
        .collect();
    files.sort();
    Ok(files)
}

/// Target dimensions after applying max-width / max-height.
/// Aspect ratio is preserved and the image is never upscaled.
pub fn resized_dimensions(
    width: u32,
    height: u32,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> (u32, u32) {
    let mut scale = 1.0f64;
    if let Some(mw) = max_width {
        scale = scale.min(mw as f64 / width.max(1) as f64);
    }
    if let Some(mh) = max_height {
        scale = scale.min(mh as f64 / height.max(1) as f64);
    }
    if scale >= 1.0 {
        return (width, height);
    }
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

fn encode(img: &DynamicImage, format: OutputFormat, quality: u8) -> Result<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    match format {
        OutputFormat::Jpeg => {
            // JPEG has no alpha; convert (alpha is dropped).
            let rgb = img.to_rgb8();
            let (w, h) = (rgb.width(), rgb.height());
            JpegEncoder::new_with_quality(&mut buf, quality)
                .write_image(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
                .context("encoding JPEG")?;
        }
        OutputFormat::Png => {
            let rgba = img.to_rgba8();
            let (w, h) = (rgba.width(), rgba.height());
            // PNG is lossless: quality selects compression effort instead.
            let compression = match quality {
                0..=49 => CompressionType::Fast,
                50..=84 => CompressionType::Default,
                _ => CompressionType::Best,
            };
            PngEncoder::new_with_quality(&mut buf, compression, FilterType::Adaptive)
                .write_image(rgba.as_raw(), w, h, ExtendedColorType::Rgba8)
                .context("encoding PNG")?;
        }
        OutputFormat::Webp => {
            let rgba = img.to_rgba8();
            let (w, h) = (rgba.width(), rgba.height());
            // The image crate's WebP encoder is lossless.
            WebPEncoder::new_lossless(&mut buf)
                .write_image(rgba.as_raw(), w, h, ExtendedColorType::Rgba8)
                .context("encoding WebP")?;
        }
        OutputFormat::Same => bail!("internal error: unresolved output format"),
    }
    Ok(buf.into_inner())
}

/// Pick an output path that does not exist on disk and is not already
/// assigned in this batch, by appending `-1`, `-2`, … This is what makes
/// "never overwrite" hold even when the output dir is the input dir.
fn unique_output_path(desired: PathBuf, assigned: &mut HashSet<PathBuf>) -> PathBuf {
    if !desired.exists() && !assigned.contains(&desired) {
        assigned.insert(desired.clone());
        return desired;
    }
    let stem = desired
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image")
        .to_string();
    let ext = desired
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string();
    let parent = desired.parent().map(Path::to_path_buf).unwrap_or_default();
    for n in 1.. {
        let name = if ext.is_empty() {
            format!("{stem}-{n}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        let candidate = parent.join(name);
        if !candidate.exists() && !assigned.contains(&candidate) {
            assigned.insert(candidate.clone());
            return candidate;
        }
    }
    unreachable!()
}

/// Compress one image to an exact output path. Errors are reported in the
/// returned [`FileReport`] rather than propagated, so one bad file never
/// sinks a batch.
pub fn compress_one(input: &Path, output: &Path, options: &CompressOptions) -> FileReport {
    let original_bytes = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
    match compress_one_inner(input, output, options, original_bytes) {
        Ok(report) => report,
        Err(e) => FileReport::error(input, original_bytes, format!("{e:#}")),
    }
}

fn compress_one_inner(
    input: &Path,
    output: &Path,
    options: &CompressOptions,
    original_bytes: u64,
) -> Result<FileReport> {
    if same_path(input, output) {
        bail!("refusing to overwrite the original {}", input.display());
    }
    let format = options
        .format
        .resolve(input)
        .with_context(|| format!("unsupported image type: {}", input.display()))?;

    let img = image::open(input).with_context(|| format!("decoding {}", input.display()))?;
    let (original_width, original_height) = (img.width(), img.height());
    let (target_w, target_h) = resized_dimensions(
        original_width,
        original_height,
        options.max_width,
        options.max_height,
    );
    let img = if (target_w, target_h) != (original_width, original_height) {
        img.resize_exact(target_w, target_h, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };

    // Encode in memory first so skip-if-smaller can decide before writing.
    let encoded = encode(&img, format, options.quality)?;
    let output_bytes = encoded.len() as u64;

    if options.skip_if_smaller && output_bytes >= original_bytes {
        return Ok(FileReport {
            input: input.to_path_buf(),
            output: None,
            original_bytes,
            output_bytes: Some(output_bytes),
            saved_bytes: 0,
            savings_percent: percent_saved(original_bytes, output_bytes),
            original_width,
            original_height,
            output_width: Some(target_w),
            output_height: Some(target_h),
            status: FileStatus::SkippedNotSmaller,
            message: Some(format!(
                "re-encode ({}) is not smaller than the original ({})",
                format_bytes(output_bytes),
                format_bytes(original_bytes)
            )),
        });
    }

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
    }
    // create_new: fail rather than overwrite anything that appeared meanwhile.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .with_context(|| format!("creating output {}", output.display()))?;
    file.write_all(&encoded)
        .with_context(|| format!("writing {}", output.display()))?;

    Ok(FileReport {
        input: input.to_path_buf(),
        output: Some(output.to_path_buf()),
        original_bytes,
        output_bytes: Some(output_bytes),
        saved_bytes: original_bytes as i64 - output_bytes as i64,
        savings_percent: percent_saved(original_bytes, output_bytes),
        original_width,
        original_height,
        output_width: Some(target_w),
        output_height: Some(target_h),
        status: FileStatus::Compressed,
        message: None,
    })
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// Compress every supported image under `input` into `output_dir`, in
/// parallel. Directory structure below `input` is preserved when recursive.
/// Originals — and any pre-existing files — are never overwritten.
pub fn compress_batch(
    input: &Path,
    output_dir: &Path,
    options: &CompressOptions,
) -> Result<BatchReport> {
    compress_paths(&[input.to_path_buf()], output_dir, options)
}

/// Compress images from several inputs (files and/or directories) into
/// `output_dir`, in parallel. This is what the GUI queue uses: each
/// directory input keeps its structure below itself when recursive, each
/// file input lands by name, duplicates are processed once, and name
/// collisions get a `-1`, `-2`, … suffix. Originals — and any pre-existing
/// files — are never overwritten.
pub fn compress_paths(
    inputs: &[PathBuf],
    output_dir: &Path,
    options: &CompressOptions,
) -> Result<BatchReport> {
    compress_paths_with_progress(inputs, output_dir, options, |_, _| {})
}

/// [`compress_paths`] with a progress callback invoked (from worker
/// threads, so it must be `Sync`) after each file finishes, as
/// `(done, total)`. The GUI uses it to drive its progress gauge while the
/// batch runs on a background thread.
pub fn compress_paths_with_progress<F>(
    inputs: &[PathBuf],
    output_dir: &Path,
    options: &CompressOptions,
    progress: F,
) -> Result<BatchReport>
where
    F: Fn(usize, usize) + Sync,
{
    options.validate()?;
    if inputs.is_empty() {
        bail!("no input files or directories given");
    }

    // Discover per input, remembering each file's path relative to its
    // input so directory structure survives. The same file reached twice
    // (picked directly and via its folder) is only processed once.
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut discovered: Vec<(PathBuf, PathBuf)> = Vec::new(); // (input, relative)
    for input in inputs {
        for path in discover_images(input, options.recursive)? {
            let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(key) {
                continue;
            }
            let relative: PathBuf = if input.is_dir() {
                path.strip_prefix(input)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|_| path.clone())
            } else {
                path.file_name().map(PathBuf::from).unwrap_or_else(|| path.clone())
            };
            discovered.push((path, relative));
        }
    }
    if discovered.is_empty() {
        bail!(
            "no JPEG, PNG or WebP images found in {}",
            inputs
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    std::fs::create_dir_all(output_dir)
        .with_context(|| format!("creating output directory {}", output_dir.display()))?;

    // Assign output paths up-front (single-threaded) so parallel workers
    // can never race for the same name.
    let mut assigned = HashSet::new();
    let jobs: Vec<(PathBuf, PathBuf)> = discovered
        .iter()
        .map(|(path, relative)| {
            let mut desired = output_dir.join(relative);
            if options.format != OutputFormat::Same {
                desired.set_extension(options.format.extension());
            }
            let output = unique_output_path(desired, &mut assigned);
            (path.clone(), output)
        })
        .collect();

    let total = jobs.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let mut files: Vec<FileReport> = jobs
        .par_iter()
        .map(|(input, output)| {
            let report = compress_one(input, output, options);
            let finished = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            progress(finished, total);
            report
        })
        .collect();
    files.sort_by(|a, b| a.input.cmp(&b.input));
    Ok(BatchReport::from_files(files))
}

/// A text savings bar like `██████████░░░░░░░░░░` for `percent` (0–100+).
pub fn savings_bar(percent: f64, width: usize) -> String {
    let filled = ((percent.clamp(0.0, 100.0) / 100.0) * width as f64).round() as usize;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_scales() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn percent_saved_math() {
        assert!((percent_saved(1000, 250) - 75.0).abs() < 1e-9);
        assert!((percent_saved(1000, 1500) + 50.0).abs() < 1e-9);
        assert_eq!(percent_saved(0, 10), 0.0);
    }

    #[test]
    fn resize_never_upscales_and_keeps_aspect() {
        assert_eq!(resized_dimensions(4000, 3000, Some(1000), None), (1000, 750));
        assert_eq!(resized_dimensions(800, 600, Some(1000), None), (800, 600));
        assert_eq!(resized_dimensions(4000, 3000, None, Some(1500)), (2000, 1500));
        assert_eq!(
            resized_dimensions(4000, 3000, Some(1000), Some(100)),
            (133, 100)
        );
        assert_eq!(resized_dimensions(10, 10, None, None), (10, 10));
    }

    #[test]
    fn supported_extensions() {
        assert!(is_supported_image(Path::new("a.JPG")));
        assert!(is_supported_image(Path::new("a.jpeg")));
        assert!(is_supported_image(Path::new("a.png")));
        assert!(is_supported_image(Path::new("a.WebP")));
        assert!(!is_supported_image(Path::new("a.gif")));
        assert!(!is_supported_image(Path::new("a.txt")));
        assert!(!is_supported_image(Path::new("noext")));
    }

    #[test]
    fn options_validation() {
        assert!(CompressOptions::default().validate().is_ok());
        let bad = CompressOptions { quality: 0, ..Default::default() };
        assert!(bad.validate().is_err());
        let bad = CompressOptions { quality: 101, ..Default::default() };
        assert!(bad.validate().is_err());
        let bad = CompressOptions { max_width: Some(0), ..Default::default() };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn format_parsing_and_cycling() {
        assert_eq!("jpg".parse::<OutputFormat>().unwrap(), OutputFormat::Jpeg);
        assert_eq!("WEBP".parse::<OutputFormat>().unwrap(), OutputFormat::Webp);
        assert!("tiff".parse::<OutputFormat>().is_err());
        assert_eq!(OutputFormat::Same.next(), OutputFormat::Jpeg);
        assert_eq!(OutputFormat::Webp.next(), OutputFormat::Same);
        assert_eq!(OutputFormat::Same.prev(), OutputFormat::Webp);
    }

    #[test]
    fn savings_bar_bounds() {
        assert_eq!(savings_bar(0.0, 10), "░░░░░░░░░░");
        assert_eq!(savings_bar(100.0, 10), "██████████");
        assert_eq!(savings_bar(50.0, 10), "█████░░░░░");
        assert_eq!(savings_bar(250.0, 4), "████");
        assert_eq!(savings_bar(-5.0, 4), "░░░░");
    }

    #[test]
    fn unique_paths_avoid_existing_and_assigned() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("a.jpg");
        std::fs::write(&existing, b"x").unwrap();
        let mut assigned = HashSet::new();
        let first = unique_output_path(existing.clone(), &mut assigned);
        assert_eq!(first, dir.path().join("a-1.jpg"));
        let second = unique_output_path(existing, &mut assigned);
        assert_eq!(second, dir.path().join("a-2.jpg"));
        let fresh = unique_output_path(dir.path().join("b.png"), &mut assigned);
        assert_eq!(fresh, dir.path().join("b.png"));
    }

    #[test]
    fn batch_totals_only_count_written_files() {
        let mk = |status: FileStatus, original: u64, output: Option<u64>| FileReport {
            input: PathBuf::from("x.jpg"),
            output: output.map(|_| PathBuf::from("y.jpg")),
            original_bytes: original,
            output_bytes: output,
            saved_bytes: 0,
            savings_percent: 0.0,
            original_width: 1,
            original_height: 1,
            output_width: Some(1),
            output_height: Some(1),
            status,
            message: None,
        };
        let report = BatchReport::from_files(vec![
            mk(FileStatus::Compressed, 1000, Some(400)),
            mk(FileStatus::Compressed, 500, Some(100)),
            mk(FileStatus::SkippedNotSmaller, 300, Some(350)),
            mk(FileStatus::Error, 200, None),
        ]);
        assert_eq!(report.total_original_bytes, 1500);
        assert_eq!(report.total_output_bytes, 500);
        assert_eq!(report.total_saved_bytes, 1000);
        assert_eq!(report.compressed_count, 2);
        assert_eq!(report.skipped_count, 1);
        assert_eq!(report.error_count, 1);
    }
}
