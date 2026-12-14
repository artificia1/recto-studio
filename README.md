<p align="center">
  <strong>100% Pure Rust Desktop Studio & Publishing Engine</strong>
</p>

<h1 align="center">Recto Studio</h1>

<p align="center">
  Created by <a href="https://github.com/artificia1"><strong>Abhinav Sidhu</strong></a>
</p>

<p align="center">
  Open-source pure-Rust desktop publishing for books, magazines, zines, and print.
</p>

<p align="center">
  <a href="https://github.com/artificia1/recto-studio/releases/latest"><strong>Download desktop builds</strong></a> ·
  <a href="PUBLISHING.md">Publishing guide</a> ·
  <a href="PUBLISHING_AUTOMATION.md"><strong>MCP setup</strong></a>
</p>

[![Verify Pure Rust Workspace & Validators](https://github.com/artificia1/recto-studio/actions/workflows/deploy.yml/badge.svg?branch=main)](.github/workflows/deploy.yml)
[![MIT license](https://img.shields.io/badge/License-MIT-2a9d8f)](LICENSE)

Recto Studio is a local-first page layout editor. Set a manuscript in linked
frames, build a visual system with parent pages and styles, then prepare the
same publication for print, EPUB, or review. Recto is designed for independent
publishers and editorial designers, with the same canvas available for covers,
brochures, catalogs, and other short-form work.

## New · Local publishing through MCP

**Design once in Recto. Automate the next edition.** Connect a local Model
Context Protocol (MCP) client to a saved publication and use Recto’s layout
and export engines to prepare proofs, translations, and personalized runs.

| Try this | What Recto gives you |
| --- | --- |
| **Fix a crowded magazine page.** Check page 4 for overset and preview a small tracking adjustment. | Before-and-after layout and preflight findings. Save the approved edit as a separate editable draft. |
| **Review a translated catalog.** Bring in reviewed XLIFF translations and check reflow. | A new language edition with reported font and layout risks, while the source edition stays intact. |
| **Make 50 personalized event programs.** Merge a CSV and local speaker photos into one design. | An individual PDF per record and a manifest for the batch. |
| **Deliver a book interior.** Inspect chapter start pages and blanks, then compile a portable book archive. | A single interior PDF assembled from the saved chapter snapshots. |

The server is an opt-in CLI command with read-only access by default. It opens
the workspace folder you choose. The desktop and web editors launch as usual.

[**Set up Recto MCP and try the example prompts →**](PUBLISHING_AUTOMATION.md)

## Start a publication

1. **Choose the format.** Start from a blank document or a layout starter.
   Set trim, margins, bleed, guides, and facing pages.
2. **Place copy and artwork.** Import a Word, Markdown, or plain-text manuscript.
   Use linked text frames, parent pages, reusable artwork, and document fonts.
3. **Review and deliver.** Check overset and preflight issues, compare PDF
   proofs, and export a print PDF, EPUB, HTML flipbook, or publication package.

Keep a `.recto` project as your editable source. Use **Export → Save Editable
Project Archive** to back up all editions, including nonprinting material,
in one file. [Project archive and print package guide](PUBLISHING.md#project-archives-and-print-packages)

The native GPU desktop application (`recto-app`) runs completely locally with zero Chromium, WebView2, or Node.js runtime dependencies. The standalone CLI and stdio MCP server (`recto`) share the exact same pure-Rust typography, imposition, preflight, and export engines. See the [architecture overview](ARCHITECTURE.md) and [desktop guide](DESKTOP.md) for build and packaging details.

Use `V` for Selection, `T` for Type, `P` for Pen, and `W` for Preview.

Use the toolbar’s **Appearance** popup to choose Dark, Light, Midnight, or OLED themes and switch pasteboard tones. Quick Apply (`Ctrl+K`) and Find/Change (`Ctrl+F`) work across stories and frames.

Use **Share** to edit a publication with another Recto desktop user on a trusted
private network. Committed changes synchronize directly without a cloud account.
See the [collaboration guide](COLLABORATION.md) for invitation setup and current limits.

Use **Links → Bulk relink images** to match replacement files by filename and
review them before applying. Use **Templates → Saved layouts** to reuse
standalone artwork and text from a spread. Export a `.rectolayout` file to move
the layout to another device.

## What's in the editor

| Workflow | Shipped tools |
| --- | --- |
| **Long documents** | Book assembly with chapter refresh and cross-chapter references, automatic story pagination, section labels, tables of contents, multi-level indexes, footnotes and endnotes, and numbered figures and tables |
| **Typography** | Paragraph and character styles, baseline grids, column balancing, optical margins, copyfit, supported CJK composition, editable LaTeX equations, and variable-font controls |
| **Font files** | TTF, OTF, WOFF and WOFF2 import, face selection from TTC and OTC collections, document-wide font replacement, and searchable PDF embedding for supported static and variable fonts |
| **Artwork** | Bézier and freehand tools, editable linear and radial gradients, shape-to-path conversion, text wrap, reusable artwork, and alignment and distribution |
| **Tables and catalogs** | Linked table continuations, repeating headers and footers, row splitting and vertical merges, data merge, and conditional editions |
| **Press and review** | ICC conversion, separations and ink-coverage previews, printer profiles, spot inks, PDF/X candidates, approved book proofs with revision and cover checks, PDF comment import, and booklet imposition |
| **File handoff** | Editable Scribus 1.6 import, IDML import and export for supported features, IDML handoff findings, and an InDesign round-trip check script |
| **Translation** | XLIFF handoff, bilingual review, reusable translation memory, and editable language editions with layout and font checks |
| **Delivery** | Print and tagged PDFs, PDF/UA-1 export, EPUB 3, HTML flipbooks, publication packages, and headless batch publishing |

Some workflows have format-specific limits. The guides explain what carries
over, which checks run automatically, and what needs review before production.

## Pick a guide

- [Manuscripts and stories](MANUSCRIPTS.md)
- [Fonts, variable axes, and PDF embedding](FONTS.md)
- [Publishing, proof review, and prepress](PUBLISHING.md)
- [Compile Markdown or DOCX into an editable book and proof](MANUSCRIPT-COMPILATION.md)
- [InDesign and IDML handoff](INDESIGN_IMPORT.md)
- [Collaboration](COLLABORATION.md) · [Scripting](SCRIPTING.md)
- [Desktop installation](DESKTOP.md) · [Performance](PERFORMANCE.md)
- [Local publishing automation](PUBLISHING_AUTOMATION.md)
- [Source provenance](SOURCE_PROVENANCE.md)

## Architecture & Crates

Recto Studio is a single unified 6-crate pure-Rust Cargo workspace:

- **`crates/recto-core`**: Document schema, strict validation, undo/redo history, books, archives, crash-recovery journals, CRDT (`yrs`), XLIFF 2.0 translation, data merge, preflight, and bounded scripting.
- **`crates/recto-importers`**: Native IDML, Scribus (`.sla`/`.sla.gz`), INDD carving, DOCX/Markdown manuscript ingestion, and PSD parsers.
- **`crates/recto-layout`**: OpenType shaping (`rustybuzz`), SFNT/WOFF1/outlines (`skrifa`), `moxcms` ICC color transforms, FreeTone spot inks, Knuth-Plass composition, Liang hyphenation, wrap geometry, EAN-13/QR, and LaTeX math SVG rendering.
- **`crates/recto-export`**: Pure-Rust PDF/X-1a:2003, PDF/X-4, PDF/UA-1 (with `subsetter` + `hayro` transparency flattening), EPUB 3 (reflowable & fixed-layout), HTML5 flipbook, IDML interchange, and print handoff ZIP compiler.
- **`crates/recto-cli`**: Standalone CLI (`build`, `render`, `compile`, `book`, `preflight`, `inspect`, `mcp`) and sandboxed stdio MCP server (`cap-std`).
- **`crates/recto-app`**: GPU-accelerated desktop studio (`eframe`/`wgpu` + `tiny-skia` + `rfd` + `arboard`).

## Develop

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
cargo run -p recto-app --release
```

Run independent format validators against generated outputs:

```sh
python scripts/validate-exports.py --render
python scripts/validate-idml.py
python scripts/validate-epub.py
python scripts/validate-accessible-pdf.py
python scripts/validate-production.py --render
```

## Project and support

Recto Studio is released under the [MIT License](LICENSE).

Thanks to [shega2901](https://github.com/shega2901) for testing real InDesign
exports and reporting IDML import and startup issues.

- **UPI** · `artificiaisme@okhdfcbank`
- **Solana (SOL or USDC)** · `26Z52ETXSHwQWLZX6BdgVFyDaTPSeKMbxJeY9S7SVmE6` · [Address on Solscan](https://solscan.io/account/26Z52ETXSHwQWLZX6BdgVFyDaTPSeKMbxJeY9S7SVmE6)

<details>
<summary>Sponsorship tiers</summary>

| Monthly | Tier |
| --- | --- |
| $3 | Coffee |
| $10 | Indie Publisher, with a backer badge and documentation credit |
| $25 | Production Supporter, with priority bug triage |
| $100 | Studio or Agency, with a linked logo in the project documentation |

</details>

Recto Studio™ and the Recto logo are trademarks of Abhinav Sidhu.
