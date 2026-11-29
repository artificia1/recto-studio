# Recto Studio — Pure Rust Architecture

Recto Studio is a 100% native Rust desktop publishing suite, CLI compiler, and stdio MCP server with zero Chromium, WebView2, Node.js, or JavaScript dependencies.

## Workspace Crates

| Crate | Purpose |
|---|---|
| `crates/recto-core` | Schema validation, undo/redo `StateHistory`, `RecoveryJournal`, `.rectoarchive` ZIPs, `RectoBook` assembly, CRDT (`yrs`), preflight, references (TOC/index/footnotes), data merge, XLIFF 2.0 translation, bounded scripting. |
| `crates/recto-importers` | IDML (`idml.rs`), Scribus `.sla`/`.sla.gz` (`scribus.rs`), INDD recovery carving (`indd.rs`), DOCX/Markdown ingestion (`manuscript.rs`), PSD headers/layers (`psd.rs`). |
| `crates/recto-layout` | OpenType shaping (`rustybuzz`), SFNT/WOFF1/outline extraction (`skrifa`), `moxcms` ICC v2/v4 color management, FreeTone spot colors, Knuth-Plass composition, Liang/CJK hyphenation, wrap geometry, story/table/footnote pagination, barcodes/QR, LaTeX math SVG renderer. |
| `crates/recto-export` | Pure-Rust PDF generator (`pdf_writer`, `pdf_fonts`, `pdf_colors`, `pdf_flatten` via `hayro` + `moxcms`, PDF/X-1a:2003, PDF/X-4, PDF/UA-1 tagged structure trees), EPUB 3 (reflowable & fixed-layout), HTML5 flipbook, IDML interchange, print package ZIPs. |
| `crates/recto-cli` | Standalone `recto` CLI (`build`, `render`, `compile`, `book`, `preflight`, `inspect`, `mcp`) and stdio JSON-RPC 2.0 MCP server with `cap-std` sandboxed workspace isolation and `hayro` visual proof rasterization. |
| `crates/recto-app` | GPU-accelerated native GUI (`eframe` `wgpu` + `egui`), `tiny-skia` + `skrifa` + `hayro` spread/proof compositor, magnetic snap guides, rulers, inline story editing, `rfd` native file dialogs, and `arboard` clipboard integration. |

## Coordinate Systems & Units

- **Document Space**: Millimeters (`mm`), stored canonically on every element (`x`, `y`, `width`, `height`) and page preset.
- **PDF Space**: PostScript points (`pt`), `1 pt = 25.4 / 72 mm`.
- **Display Space**: Millimeters mapped through zoom and DPI (`px = mm * (dpi / 25.4)`), rendered offscreen and uploaded to `wgpu` textures only on revision change.
