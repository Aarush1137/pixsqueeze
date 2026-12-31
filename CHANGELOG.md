# Changelog

## 0.3.0 — 2026-12-31

- Desktop GUI (`pixsqueeze --gui [input]`, eframe/egui + rfd): native
  file/folder pickers and drag & drop, quality slider, max-width limit
  with presets, format selector, skip-if-not-smaller / include-subfolders,
  output-folder picker, background compression with progress gauge,
  per-file savings table and total-savings gauge. Originals are never
  overwritten. CLI and TUI unchanged.
- Library: `compress_paths` / `compress_paths_with_progress` for
  multi-input batches (files and/or folders, deduplicated).
- Animated demo SVG and GUI screenshot mock in README and Pages.

## 0.2.0 — 2026-12-31

- Mainstream packaging: install.sh/install.ps1, Homebrew/Scoop/AUR/Nix/deb metadata, cargo-dist config, docs/INSTALL + FAQ, issue/PR templates, SECURITY + CODE_OF_CONDUCT.

## 0.1.0 — 2026-12-31

- Initial release: CLI + ratatui TUI, JSON output, 20 tests.
