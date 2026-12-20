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
the workspace folder you choose. The desktop editor runs independently.

[**Set up Recto MCP and try the example prompts →**](PUBLISHING_AUTOMATION.md)

## Start a publication

1. **Choose the format.** Use **File → New Publication** to preview a blank document with up to 500 pages, or insert a starter spread from **Templates**.
   Set trim, margins, bleed, guides, and facing pages.
2. **Place copy and artwork.** Import a Word, Markdown, or plain-text manuscript.
   Use linked text frames, parent pages, reusable artwork, and document fonts.
3. **Review and deliver.** Check overset and preflight issues, compare PDF
   proofs, and export a print PDF, EPUB, HTML flipbook, or publication package.

Keep a `.recto` project as your editable source. Use the **Export PDF** menu’s **Editable
Archive** option to back up all editions, including nonprinting material,
in one file. [Project archive and print package guide](PUBLISHING.md#project-archives-and-print-packages)

The native GPU desktop application (`recto-app`) runs completely locally with zero Chromium, WebView2, or Node.js runtime dependencies. The standalone CLI and stdio MCP server (`recto`) share the exact same pure-Rust typography, imposition, preflight, and export engines. See the [architecture overview](ARCHITECTURE.md) and [desktop guide](DESKTOP.md) for build and packaging details.

Press **Ctrl+G** to search the **Document outline** by heading, page number or printed section label. Press Enter to open a matching page or the first matching heading. Use **File → Panels → Book** to open a portable book archive and jump to chapter openings. Save the assembled publication as a separate project.

Use `V` for Selection, `T` for Type, `P` for Pen, and `W` for Preview.

Use the toolbar’s **Appearance** popup to choose Dark, Light, Midnight, or OLED themes and switch pasteboard tones. Use **Ctrl+K** for Quick Apply.

Open **History** on the toolbar to review the last 80 document states in the current session. Select any entry to jump directly to it. **Current** marks the active state. You can return to newer entries with **Redo** until you make a new edit. Opening another document starts a new history. For saved recovery points, use **Recovery checkpoints** in this panel or **File → Crash Recovery**.

Press **Ctrl+F** for **Find / Change**. Enter a phrase and press **Enter** or click **Find matches**. Use **Previous** and **Next** to review each occurrence in context, including phrases that cross a linked frame boundary. The canvas highlights each visible part of the selected match. Expand **Skipped entries** to see why some text is protected.

**Change** edits the highlighted occurrence and advances to the next one. **Replace All** applies the editable matches in one undo step. A blank replacement switches the actions to **Delete match** and **Delete all**. Searches are literal and stay within a paragraph. A replacement inherits the first matched character’s style. Linked stories reflow together. If the publication changes during a search, run the search again.

In **Setup**, adjust the baseline grid spacing in points and its starting position in millimetres. Turn off **Show baseline guides** to hide the lines while keeping paragraph snapping active.

IDML export writes one story per linked chain, including overset text, and one per independent frame. Recto’s round-trip tests check frame links, named character style inheritance, paragraph typography, grid preferences and page markers. CI also checks package structure. [Check the handoff](INDESIGN_IMPORT.md) in a licensed copy of InDesign before relying on page breaks or visual fidelity.

Use **Display** in the status bar for fast image outlines, the typical editable view or a high-quality PDF proof. The **Plates** selector simulates process inks from the RGB proof and marks spot-tagged frames. **TAC Heatmap** flags frame colors over the configured ink limit. Check image pixels, overlaps and final separations with a print validator.

Use **Collaborate** to edit a publication with another Recto desktop user on a trusted
private network. Committed changes synchronize directly without a cloud account.
See the [collaboration guide](COLLABORATION.md) for invitation setup and current limits.

Use **Links** to review artwork across all spreads. Click a page badge to locate a frame.
**External** includes missing and modified files. Use **Refresh** after changes on disk.
**Match folder** previews unique filename matches across the document, including subfolders.
Duplicate names require a manual **Choose…**. Apply the batch once and undo it in one step.

IDML includes shared embedded image files and standalone tables with merged cells.
External paths still need their files. Check the [handoff report](INDESIGN_IMPORT.md)
for missing artwork and skipped tables. Native InDesign visual verification is pending.
Use the **Pages** panel to export or import a `.rectolayout` file.

See the [Rust development plan](RUST_ROADMAP.md) for current desktop gaps and proposed priorities.

## What's in the editor

| Workflow | Shipped tools |
| --- | --- |
| **Long documents** | Book assembly with chapter refresh and cross-chapter references, automatic story pagination, section labels, tables of contents, multi-level indexes, footnotes and endnotes, and numbered figures and tables |
| **Typography** | Paragraph and character styles, baseline grids, column balancing, optical margins, copyfit, supported CJK composition, editable LaTeX equations, and variable-font controls |
| **Font files** | Search installed faces, batch import TTF, OTF, WOFF, WOFF2, TTC and OTC, and embed permitted document fonts for offline use |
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
