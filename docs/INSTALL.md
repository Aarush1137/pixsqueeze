# Installing pixsqueeze

Batch-compress images fast — never overwrites originals.

## One-liner (Linux/macOS)
```sh
curl -fsSL https://raw.githubusercontent.com/Aarush1137/pixsqueeze/main/install.sh | sh
```
## Windows
```powershell
iwr https://raw.githubusercontent.com/Aarush1137/pixsqueeze/main/install.ps1 | iex
```
## Cargo (any OS with Rust)
```sh
cargo install --git https://github.com/Aarush1137/pixsqueeze --locked
```
## From source
```sh
git clone https://github.com/Aarush1137/pixsqueeze && cd pixsqueeze && cargo build --release
```
Binary: `target/release/pixsqueeze`. Verify downloads against `SHA256SUMS` on the release page.
