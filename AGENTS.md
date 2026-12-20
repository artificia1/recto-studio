# Recto Studio

Keep the runtime native Rust. Use the existing crates and avoid adding a browser,
Node, or system tools to the application.

- `recto-core` owns the document model, validation, history, persistence and preflight.
- `recto-importers` parses external formats into that model.
- `recto-layout` shapes fonts, composes and paginates stories, and computes geometry.
- `recto-export` writes publication formats and handoff packages.
- `recto-cli` provides the command line and the sandboxed MCP server.
- `recto-app` owns native UI, session commands, workers and canvas rendering.

Store geometry in millimetres. Convert at output boundaries to PDF points
(72 pt = 25.4 mm) or display pixels (mm × DPI / 25.4, with zoom applied once).
Keep text offsets in Unicode scalar units. Convert to UTF-8 byte offsets for slicing.

Each linked chain has one authoritative story at its head. Continuations display
ranges and the last frame retains overset. Traverse in document order, follow links
explicitly and avoid deriving output order from hash maps. Stage saves in the
destination directory and replace only after successful writing. Preserve the old
file and recovery data on failure. Confirm before discarding work and check the
document and revision before adopting worker results or clearing dirty state.

## Verification

From the workspace root, export these flags before any Rust checks. Run targeted
tests while editing. For final verification follow `.github/workflows/deploy.yml`.

```sh
export RUSTFLAGS="-D warnings -D dead_code -D unused_imports -D unused_variables -D unused_mut"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --lib -- incremental_reflow
cargo test --locked -p recto-app --lib gpu_canvas::tests::zoom_
cargo build --release --workspace --locked
```

The tests produce validation fixtures. CI uses Python with pypdf, pypdfium2 and
Pillow, plus Java for EPUBCheck and veraPDF. Use the validator virtual environment
when available. CI provisions veraPDF with `python scripts/install-verapdf.py`.

```sh
export VERAPDF_HOME="$PWD/test-results/validators/verapdf"
python scripts/validate-exports.py --render
python scripts/validate-idml.py
python scripts/validate-accessible-pdf.py
python scripts/validate-epub.py
```
