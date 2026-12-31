# pixsqueeze

> Batch-compress images in parallel — originals are never overwritten.

[![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Tests](https://img.shields.io/badge/tests-26%20passing-brightgreen)](#development)
[![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey)](#installation)

![pixsqueeze animated demo](assets/demo-animated.svg)

## Why pixsqueeze?

Mainstream tools for this job are slow, memory-hungry, or unsafe. pixsqueeze is a
small, fast Rust binary with a desktop GUI for humans, a CLI for scripting
and a terminal UI for the terminal — no runtime, no daemon, no account,
works offline.

## Architecture

![pixsqueeze architecture](assets/architecture.svg)

## Benchmarks

Measured locally on the release build (indicative, not a lab benchmark):

| Workload | Time | Notes |
|---|---|---|
| 5.9 MiB photo batch | parallel (rayon) | 1.5 MiB out — 75.1% saved, originals untouched |

Batch resize and re-encode **JPEG, PNG and WebP** images — from a desktop
GUI, the command line, or an interactive terminal UI. Processing is parallel (rayon),
originals are **never overwritten**, and every run reports per-file and
total savings.

## Install / build

```sh
cargo build --release
# binary: target/release/pixsqueeze
```

## CLI usage

```sh
# Compress a directory into ./pixsqueeze-out (quality 82, same format)
pixsqueeze photos/

# Resize to max 1920px wide, quality 75, chosen output dir
pixsqueeze photos/ -o photos-small/ --max-width 1920 --quality 75

# Recurse, convert everything to WebP, skip files that wouldn't shrink
pixsqueeze photos/ -r --format webp --skip-if-smaller

# Single file, machine-readable report
pixsqueeze photo.jpg --max-width 800 --json
```

Example output:

```text
photos/a.jpg
  4000×3000 → 1920×1440 · 3.2 MiB → 612.4 KiB · ███████████████░░░░░ 81.3% saved
photos/b.png
  skipped — re-encode (1.1 MiB) is not smaller than the original (980.0 KiB)

1 compressed, 1 skipped, 0 error(s) → photos-small
Total: 3.2 MiB → 612.4 KiB · ███████████████░░░░░ 81.3% saved (2.6 MiB)
```

### Options

| Flag | Meaning |
|---|---|
| `<input>` | Image file or directory of images |
| `-o, --output <dir>` | Output directory (default `./pixsqueeze-out`; created if needed) |
| `-q, --quality <1-100>` | JPEG quality; PNG compression effort; WebP is lossless (default 82) |
| `--max-width <px>` | Downscale to at most this width (aspect kept, never upscales) |
| `--max-height <px>` | Downscale to at most this height |
| `--format same\|jpeg\|png\|webp` | Output format (default `same`) |
| `--skip-if-smaller` | Skip files whose re-encode is not smaller than the original (alias `--skip-if-not-smaller`) |
| `-r, --recursive` | Recurse into sub-directories, preserving structure in the output |
| `--json` | Print the full report as JSON |
| `--jobs <n>` | Parallel worker threads (default: one per CPU core) |
| `--tui <dir>` | Open the interactive terminal UI (see below) |
| `--gui [input]` | Open the desktop GUI; optional input seeds the queue (see below) |

Exit code is non-zero if any file errored (skips are not errors). A corrupt
file is reported per-file and does not stop the rest of the batch.

### Safety guarantees

- Output always goes to a separate output directory.
- If an output name already exists (including when the output directory is
  the input directory), the new file gets a `-1`, `-2`, … suffix instead of
  overwriting anything. Files are created with `create_new`, so even a race
  cannot clobber an existing file.
- With `--skip-if-smaller`, encoding happens in memory first and nothing is
  written unless the result is actually smaller.

### Format notes

- **JPEG**: `--quality` is the encoder quality; alpha is dropped.
- **PNG**: lossless; `--quality` selects compression effort
  (fast / default / best).
- **WebP**: the `image` crate's WebP encoder is lossless, so `--quality`
  has no effect on WebP output (resizing still shrinks files a lot).

## GUI usage

```sh
pixsqueeze --gui                  # empty queue — add files/folders in the window
pixsqueeze --gui photos/          # queue seeded with a folder
pixsqueeze --gui photos/ -o photos-small/ --quality 75 --max-width 1280
```

![pixsqueeze GUI](assets/gui.svg)

*Screenshot mock of the GUI window.*

Modelled on TinyPNG / ImageOptim / Caesium: **Add files…** / **Add folder…**
(native picker via `rfd`, or drag & drop images/folders onto the window),
then set **quality** (slider), **max-width** (limit toggle, slider and
presets), **format** (same / JPEG / PNG / WebP), skip-if-not-smaller and
include-subfolders, choose the **output folder**, and hit **Compress**.
The batch runs on a background thread with a live progress gauge; results
land in a per-file savings table (before / after / saved / % / bar /
status) under a total-savings gauge. Originals are never overwritten —
output defaults to `<folder>/pixsqueeze-out` and name collisions get
`-1`, `-2`, … suffixes. CLI flags seed the GUI's initial settings, and
the CLI/TUI are unchanged.


## TUI usage

```sh
pixsqueeze --tui photos/
# output defaults to photos/pixsqueeze-out; override with -o
pixsqueeze --tui photos/ -o photos-small/ --quality 75 --max-width 1280
```

The TUI shows the image list (with sizes, and inline savings after a run),
a settings panel, and a results panel with a total-savings bar and the
selected file's before/after detail.

| Key | Action |
|---|---|
| `q` / `Esc` | Quit |
| `Tab` | Switch between file list and settings |
| `↑` / `↓` or `j` / `k` | Move selection |
| `←` / `→` or `h` / `l` | Adjust selected setting (quality ±5, max-width presets, format, skip toggle) |
| `r` / `Enter` | Run the batch |

CLI flags (`--quality`, `--max-width`, `--format`, `--skip-if-smaller`,
`--recursive`, `-o`) seed the TUI's initial settings.

## Architecture

```text
src/
  lib.rs    Core library (UI-free): discovery, options, parallel batch,
            per-file + total report types, encoding, savings math
  gui.rs    eframe/egui + rfd front-end: queue/settings state
            (unit-tested headless, no window), background batch thread
            with progress events, savings table + total gauge
  tui.rs    ratatui/crossterm front-end: App state + key handling
            (unit-tested without a terminal), rendering
  main.rs   clap CLI: argument parsing, text/JSON report printing,
            exit codes; dispatches to lib or TUI
tests/
  integration.rs  End-to-end tests; all test images are generated
                  programmatically (gradient + seeded noise)
```

Key design points:

- **Library + binary split**: `compress_batch(input, output_dir, &options)
  -> BatchReport` is the whole engine; CLI and TUI are thin front-ends over
  the same report type, which is also the `--json` schema (serde).
- **Parallelism**: output paths are assigned single-threaded first (so
  workers can never race for a name or overwrite each other), then files are
  processed with rayon's `par_iter`. Results are sorted by input path, so
  reports are deterministic.
- **Encode-then-write**: each image is encoded to memory before touching
  disk, which is what makes `--skip-if-smaller` exact.
- **Error isolation**: per-file failures (corrupt image, unwritable output)
  become `status: "error"` entries in the report instead of aborting the
  batch.

Dependencies: `image` (JPEG/PNG/WebP codecs), `rayon`, `clap`, `eframe`/`egui`
+ `rfd` (GUI + native file dialogs), `ratatui` + `crossterm` (TUI),
`serde`/`serde_json`, `walkdir`, `anyhow`.

## Tests

```sh
cargo test
```

Unit tests cover savings math, resize geometry, option validation, unique
output naming, TUI key handling, and GUI queue/settings/background-batch
state (headless — no window is opened). Integration tests generate JPEG/PNG/WebP
images in code and verify compression, resizing, format conversion,
skip-if-smaller, recursion, never-overwrite behaviour, corrupt-file
handling, and the CLI's `--json` mode.

## License

MIT — see [LICENSE](LICENSE).

## Development

```sh
cargo test            # 26 tests
cargo build --release
cargo clippy --all-targets   # if clippy is installed
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Bug reports with a minimal reproducing
input are very welcome.

## Changelog

See [CHANGELOG.md](CHANGELOG.md).

## Licence

MIT © 2026 Aarush Jain — see [LICENSE](LICENSE). Use it, fork it, ship it;
just keep the copyright notice.

## Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/Aarush1137/pixsqueeze/main/install.sh | sh   # Linux/macOS
cargo install --git https://github.com/Aarush1137/pixsqueeze --locked                  # any OS
```

Windows, Homebrew/Scoop/AUR/Nix and checksum verification: [docs/INSTALL.md](docs/INSTALL.md) · [FAQ](docs/FAQ.md)
