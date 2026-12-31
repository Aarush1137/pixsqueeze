//! Integration tests. Every test image is generated programmatically —
//! no fixture files are needed.

use std::path::{Path, PathBuf};
use std::process::Command;

use image::{DynamicImage, ImageBuffer, Rgb};
use pixsqueeze::{compress_batch, compress_paths, CompressOptions, FileStatus, OutputFormat};

/// Deterministic pseudo-random generator (LCG) so images are noisy enough
/// that re-encoding at lower quality / smaller size really saves bytes,
/// yet identical on every run.
struct Lcg(u64);
impl Lcg {
    fn next_u8(&mut self) -> u8 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u8
    }
}

/// Gradient + noise test image saved in the format implied by `path`.
fn make_image(path: &Path, width: u32, height: u32, seed: u64) {
    let mut rng = Lcg(seed);
    let img = ImageBuffer::from_fn(width, height, |x, y| {
        let noise = (rng.next_u8() % 64) as i16 - 32;
        let r = ((x * 255 / width.max(1)) as i16 + noise).clamp(0, 255) as u8;
        let g = ((y * 255 / height.max(1)) as i16 + noise).clamp(0, 255) as u8;
        let b = (128i16 + noise).clamp(0, 255) as u8;
        Rgb([r, g, b])
    });
    DynamicImage::ImageRgb8(img).save(path).unwrap();
}

fn opts() -> CompressOptions {
    CompressOptions {
        quality: 70,
        max_width: Some(400),
        ..Default::default()
    }
}

#[test]
fn batch_compresses_jpeg_png_webp_and_reports_savings() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    let output = dir.path().join("out");
    std::fs::create_dir_all(&input).unwrap();
    make_image(&input.join("a.jpg"), 800, 600, 1);
    make_image(&input.join("b.png"), 800, 600, 2);
    make_image(&input.join("c.webp"), 800, 600, 3);
    std::fs::write(input.join("notes.txt"), b"not an image").unwrap();
    let original_a = std::fs::read(input.join("a.jpg")).unwrap();

    let report = compress_batch(&input, &output, &opts()).unwrap();

    assert_eq!(report.files.len(), 3, "txt file must be ignored");
    assert_eq!(report.compressed_count, 3);
    assert_eq!(report.error_count, 0);
    assert!(report.total_saved_bytes > 0);
    assert!(report.savings_percent > 0.0);
    assert_eq!(
        report.total_original_bytes as i64 - report.total_output_bytes as i64,
        report.total_saved_bytes
    );
    for f in &report.files {
        assert_eq!(f.status, FileStatus::Compressed);
        let out = f.output.as_ref().unwrap();
        assert!(out.exists(), "output {} should exist", out.display());
        // Resized to max-width 400, aspect preserved.
        assert_eq!(f.output_width, Some(400));
        assert_eq!(f.output_height, Some(300));
        let decoded = image::open(out).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (400, 300));
    }
    // Original untouched.
    assert_eq!(std::fs::read(input.join("a.jpg")).unwrap(), original_a);
}

#[test]
fn never_overwrites_originals_or_existing_outputs() {
    let dir = tempfile::tempdir().unwrap();
    make_image(&dir.path().join("photo.jpg"), 800, 600, 7);
    let original = std::fs::read(dir.path().join("photo.jpg")).unwrap();

    // Output dir == input dir: must write photo-1.jpg, not clobber photo.jpg.
    let report = compress_batch(dir.path(), dir.path(), &opts()).unwrap();
    assert_eq!(report.compressed_count, 1);
    assert_eq!(std::fs::read(dir.path().join("photo.jpg")).unwrap(), original);
    assert_eq!(
        report.files[0].output.as_ref().unwrap(),
        &dir.path().join("photo-1.jpg")
    );

    // Pre-existing output file is preserved too.
    let out = dir.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("photo.jpg"), b"keep me").unwrap();
    let single = dir.path().join("photo.jpg");
    let report = compress_batch(&single, &out, &opts()).unwrap();
    assert_eq!(std::fs::read(out.join("photo.jpg")).unwrap(), b"keep me");
    assert_eq!(
        report.files[0].output.as_ref().unwrap(),
        &out.join("photo-1.jpg")
    );
}

#[test]
fn skip_if_smaller_skips_when_reencode_would_grow() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    let output = dir.path().join("out");
    std::fs::create_dir_all(&input).unwrap();
    // Tiny JPEG converted to PNG is essentially guaranteed to grow.
    make_image(&input.join("tiny.jpg"), 64, 64, 9);

    let options = CompressOptions {
        quality: 100,
        format: OutputFormat::Png,
        skip_if_smaller: true,
        ..Default::default()
    };
    let report = compress_batch(&input, &output, &options).unwrap();
    assert_eq!(report.skipped_count, 1);
    assert_eq!(report.compressed_count, 0);
    assert_eq!(report.files[0].status, FileStatus::SkippedNotSmaller);
    assert!(report.files[0].output.is_none());
    assert!(!output.join("tiny.png").exists(), "skipped file must not be written");

    // Without the flag the same conversion is written.
    let options = CompressOptions { skip_if_smaller: false, ..options };
    let report = compress_batch(&input, &output, &options).unwrap();
    assert_eq!(report.compressed_count, 1);
    assert!(output.join("tiny.png").exists());
}

#[test]
fn format_conversion_changes_extension_and_encoding() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    let output = dir.path().join("out");
    std::fs::create_dir_all(&input).unwrap();
    make_image(&input.join("pic.png"), 320, 240, 11);

    let options = CompressOptions {
        format: OutputFormat::Jpeg,
        ..Default::default()
    };
    let report = compress_batch(&input, &output, &options).unwrap();
    let out = report.files[0].output.clone().unwrap();
    assert_eq!(out, output.join("pic.jpg"));
    assert_eq!(image::open(&out).unwrap().width(), 320);
}

#[test]
fn recursive_preserves_structure_nonrecursive_ignores_subdirs() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    std::fs::create_dir_all(input.join("nested/deep")).unwrap();
    make_image(&input.join("top.jpg"), 200, 150, 13);
    make_image(&input.join("nested/deep/low.jpg"), 200, 150, 14);

    let flat = compress_batch(&input, &dir.path().join("flat"), &opts()).unwrap();
    assert_eq!(flat.files.len(), 1);

    let options = CompressOptions { recursive: true, ..opts() };
    let deep_out = dir.path().join("deep-out");
    let report = compress_batch(&input, &deep_out, &options).unwrap();
    assert_eq!(report.files.len(), 2);
    assert!(deep_out.join("top.jpg").exists());
    assert!(deep_out.join("nested/deep/low.jpg").exists());
}

#[test]
fn bad_inputs_are_errors_not_panics() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(compress_batch(&empty, &dir.path().join("o"), &opts()).is_err());
    assert!(compress_batch(&dir.path().join("missing"), &dir.path().join("o"), &opts()).is_err());

    // A corrupt .jpg is a per-file error; the good file still compresses.
    let input = dir.path().join("in");
    std::fs::create_dir_all(&input).unwrap();
    std::fs::write(input.join("broken.jpg"), b"this is not a jpeg").unwrap();
    make_image(&input.join("good.jpg"), 400, 300, 15);
    let report = compress_batch(&input, &dir.path().join("out"), &opts()).unwrap();
    assert_eq!(report.error_count, 1);
    assert_eq!(report.compressed_count, 1);
    let broken = report
        .files
        .iter()
        .find(|f| f.input.ends_with("broken.jpg"))
        .unwrap();
    assert_eq!(broken.status, FileStatus::Error);
    assert!(broken.message.is_some());
}

#[test]
fn cli_json_mode_and_help() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    let output = dir.path().join("out");
    std::fs::create_dir_all(&input).unwrap();
    make_image(&input.join("cli.jpg"), 800, 600, 17);
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_pixsqueeze"));

    let out = Command::new(&bin)
        .arg(&input)
        .args(["-o"])
        .arg(&output)
        .args(["--quality", "60", "--max-width", "320", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("\"total_saved_bytes\""), "json: {stdout}");
    assert!(stdout.contains("\"compressed_count\": 1"), "json: {stdout}");
    assert!(stdout.contains("\"status\": \"compressed\""), "json: {stdout}");
    assert_eq!(image::open(output.join("cli.jpg")).unwrap().width(), 320);

    let help = Command::new(&bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("--tui"), "help: {help}");
    assert!(help.contains("--gui"), "help: {help}");
    assert!(help.contains("--skip-if-smaller"), "help: {help}");
}

#[test]
fn compress_paths_mixes_files_and_folders_and_dedupes() {
    // The GUI queue: one folder + one loose file + the same file again
    // (already inside the folder) must process each image exactly once.
    let dir = tempfile::tempdir().unwrap();
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    make_image(&photos.join("a.jpg"), 800, 600, 21);
    make_image(&photos.join("b.png"), 800, 600, 22);
    let loose = dir.path().join("loose.jpg");
    make_image(&loose, 800, 600, 23);
    let original = std::fs::read(&loose).unwrap();

    let output = dir.path().join("out");
    let report = compress_paths(
        &[photos.clone(), loose.clone(), photos.join("a.jpg")],
        &output,
        &opts(),
    )
    .unwrap();
    assert_eq!(report.files.len(), 3, "duplicate a.jpg processed once");
    assert_eq!(report.compressed_count, 3);
    for name in ["a.jpg", "b.png", "loose.jpg"] {
        assert!(output.join(name).exists(), "{name} written");
    }
    assert_eq!(std::fs::read(&loose).unwrap(), original, "original untouched");

    assert!(compress_paths(&[], &output, &opts()).is_err());
}
