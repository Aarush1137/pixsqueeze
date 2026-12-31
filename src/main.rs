//! pixsqueeze CLI.
//!
//! ```text
//! pixsqueeze <input-dir-or-file> [options]   # batch compress
//! pixsqueeze --tui <dir>                     # interactive terminal UI
//! pixsqueeze --gui [input]                   # desktop GUI (egui)
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;
use pixsqueeze::{
    compress_batch, format_bytes, gui, savings_bar, tui, BatchReport, CompressOptions, FileStatus,
    OutputFormat,
};

#[derive(Debug, Parser)]
#[command(
    name = "pixsqueeze",
    version,
    about = "Batch resize and re-encode JPEG/PNG/WebP images. Originals are never overwritten.",
    long_about = None
)]
struct Cli {
    /// Input image file or directory of images.
    input: Option<PathBuf>,

    /// Output directory (created if needed). Default: ./pixsqueeze-out,
    /// or <dir>/pixsqueeze-out in TUI mode.
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Quality 1–100 (JPEG quality; PNG compression effort; WebP is lossless).
    #[arg(short, long, default_value_t = 82, value_parser = clap::value_parser!(u8).range(1..=100))]
    quality: u8,

    /// Downscale so width is at most this many pixels (never upscales).
    #[arg(long)]
    max_width: Option<u32>,

    /// Downscale so height is at most this many pixels (never upscales).
    #[arg(long)]
    max_height: Option<u32>,

    /// Output format: same, jpeg, png or webp.
    #[arg(long, value_enum, default_value_t = OutputFormat::Same)]
    format: OutputFormat,

    /// Skip files whose re-encode is not smaller than the original.
    #[arg(long, visible_alias = "skip-if-not-smaller")]
    skip_if_smaller: bool,

    /// Recurse into sub-directories (structure is preserved in the output).
    #[arg(short, long)]
    recursive: bool,

    /// Print the report as JSON instead of text.
    #[arg(long)]
    json: bool,

    /// Number of parallel worker threads (default: one per CPU core).
    #[arg(long)]
    jobs: Option<usize>,

    /// Open the interactive TUI browsing this directory.
    #[arg(long, value_name = "DIR", conflicts_with = "gui")]
    tui: Option<PathBuf>,

    /// Open the desktop GUI (egui). The optional positional input seeds
    /// the queue; -o/--quality/--max-width/--format/--skip-if-smaller/
    /// --recursive seed its settings.
    #[arg(long)]
    gui: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();

    if let Some(jobs) = cli.jobs {
        if jobs > 0 {
            // Ignore the error if a pool already exists.
            let _ = rayon::ThreadPoolBuilder::new()
                .num_threads(jobs)
                .build_global();
        }
    }

    let options = CompressOptions {
        quality: cli.quality,
        max_width: cli.max_width,
        max_height: cli.max_height,
        format: cli.format,
        skip_if_smaller: cli.skip_if_smaller,
        recursive: cli.recursive,
    };
    options.validate()?;

    if cli.gui {
        gui::run(cli.input, cli.output, options)?;
        return Ok(ExitCode::SUCCESS);
    }

    if let Some(dir) = cli.tui {
        let output = cli.output.unwrap_or_else(|| dir.join("pixsqueeze-out"));
        tui::run(dir, output, options)?;
        return Ok(ExitCode::SUCCESS);
    }

    let Some(input) = cli.input else {
        eprintln!("error: give an input file/directory, or use --tui <dir> / --gui (see --help)");
        return Ok(ExitCode::FAILURE);
    };
    let output = cli.output.unwrap_or_else(|| PathBuf::from("pixsqueeze-out"));

    let report = compress_batch(&input, &output, &options)?;
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report, &output);
    }
    // Skips are fine; per-file errors make the run fail.
    Ok(if report.error_count > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn print_report(report: &BatchReport, output_dir: &std::path::Path) {
    for f in &report.files {
        let name = f.input.display();
        match f.status {
            FileStatus::Compressed => println!(
                "{name}\n  {}×{} → {}×{} · {} → {} · {} {:.1}% saved",
                f.original_width,
                f.original_height,
                f.output_width.unwrap_or(0),
                f.output_height.unwrap_or(0),
                format_bytes(f.original_bytes),
                format_bytes(f.output_bytes.unwrap_or(0)),
                savings_bar(f.savings_percent, 20),
                f.savings_percent,
            ),
            FileStatus::SkippedNotSmaller => println!(
                "{name}\n  skipped — {}",
                f.message.as_deref().unwrap_or("not smaller")
            ),
            FileStatus::Error => println!(
                "{name}\n  ERROR — {}",
                f.message.as_deref().unwrap_or("unknown error")
            ),
        }
    }
    println!(
        "\n{} compressed, {} skipped, {} error(s) → {}",
        report.compressed_count,
        report.skipped_count,
        report.error_count,
        output_dir.display()
    );
    println!(
        "Total: {} → {} · {} {:.1}% saved ({})",
        format_bytes(report.total_original_bytes),
        format_bytes(report.total_output_bytes),
        savings_bar(report.savings_percent, 20),
        report.savings_percent,
        format_bytes(report.total_saved_bytes.max(0) as u64),
    );
}
