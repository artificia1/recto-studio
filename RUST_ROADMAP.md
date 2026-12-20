# Recto Studio · Rust development plan

18 December 2026 · Based on [1.6.2 at 0621f2d](https://github.com/artificia1/recto-studio/commit/0621f2d)

**Proposed next milestone — Edit a book without losing formatting or waiting on the interface.** Start with text integrity, then measure reflow and fix the import differences that move text between pages. Keep the magazine and IDML samples in every regression run.

## Work in this branch

| Workflow | Change | How to check |
| --- | --- | --- |
| Familiar workspace | Restore the web toolbar, contextual strip, narrow tool rail, seven inspector tabs, Templates, overview, floating spread switcher and footer in native Rust | Compare the editor with [the last web implementation](https://github.com/artificia1/recto-studio/tree/7d26555) at 1280 × 720 and 960 × 600. Check the second action row at narrow widths. |
| Edit text safely | Literal Unicode search, per-occurrence previews, single and batch changes, linked-story reflow and revision checks | Match across different character styles, include a locked continuation, undo and redo, then edit during a search. |
| Navigate edit history | Jump between retained states, keep redo until a new edit, and reach crash recovery from the same panel. Share unchanged metadata and embedded font bytes across undo states. | Jump back across a page addition, redo it, then create a branch. Run the 80-state font test and reopen an archive with an embedded face. |
| Reflow linked text | Reuse verified frames before an edit and stop at the first frame whose remaining styled text matches. Shift stored ranges after insertions or deletions. | Compare against full composition for early and late edits, notes, paragraph deletion, overset, undo and Find/Change. Run the [reflow diagnostic](PERFORMANCE.md#incremental-reflow). |
| Keep chapters independent | Remap duplicate frame, page, spread and story IDs across chapters. Update text and table links, anchors, captions and chapter references. | Assemble two copies of the same linked template. Each continuation must point into its own chapter. |
| IDML typography | Resolve paragraph inheritance, point and automatic leading, tracking, font styles, grid preferences, page markers and paragraph breaks. Export styled runs and paragraph assignments. | Run the IDML import and round-trip tests. Check that hiding baseline guides in Setup leaves snapping active. |
| Render artwork and text | Resolve common Linux system fonts, respect generic bold and italic fallbacks, reuse available fonts for SVG text | Inspect the sample article, the pull quote and the SVG label. Test machines with no usable system faces too. |
| New Publication | Five trim presets, page count, facing pages, live size and spread preview, and a warning before discarding edits | Create a six-page Digest book. Expect four blank spreads, starting with page 1 on the right. |
| Open a book | Read chapter JSON directly, share unchanged spread content, and assemble, preflight and prepare fonts on the existing background worker | Open the 10-chapter archive. Edit the original document while opening another copy. The newer edit must survive. |
| Find a destination | Ctrl+G opens a searchable outline. Enter a physical page, printed section label or heading. Click a Book row for the chapter opening. | Try page 250, a prefixed Roman numeral and a heading on a later linked frame. A new project must clear the previous chapter list. |
| Keep the editor responsive | Cache the outline by document revision, draw visible rows, and use a bounded fast path for JSON files under 32 MiB | Run the [fixture diagnostic](PERFORMANCE.md). Check that a narrow panel draws only the visible portion of 500 headings. |
| Understand status | Distinguish unsaved documents, pending operations and saved files. Separate error and warning counts. | Open a new publication, save it, change it and inspect preflight. |

## Priority order

### 1. Protect styled text and saved work

- **Verified · Find/Change.** The [canvas overlay](crates/recto-app/src/ui/find.rs) highlights the selected words on both sides of a linked frame break. Edits and locked frames invalidate stale highlights.
- **Verified · PDF reading order.** The [linked-story test](crates/recto-app/src/studio/find.rs) combines styled runs, protected notes, Unicode case changes and a cross-frame replacement. It checks save/reopen and independent PDF text extraction. Exact visual positions still need proofing.
- **Verified · Save and recovery.** Open, import, recovery and close use [unsaved-work checks](crates/recto-app/src/ui/unsaved.rs). Tests cover failed saves, interrupted writes and edits while a worker runs. The previous file survives and newer edits remain unsaved.

### 2. Make performance measurable on the two target machines

- Record release builds on Linux and Windows with fixed fonts and the same input files. Separate file read, validation, font activation, preflight, first usable frame, first fully composed spread and PDF export. Include peak resident memory and cold versus warm runs.
- Run the existing drag, overview, resize and open diagnostics. Profile the slowest stage before changing cache sizes or adding workers. Next isolate the cost of history snapshots and applying shifted ranges on the UI thread. Test repeated image decoding in PDF export separately. Compare page counts, text and raster placements after every change.
- **Proposed targets** are a warm p95 CPU frame below 16.7 ms during navigation at 1366 × 768 and no more than 10% regression in median open time or peak memory on a fixed runner. Establish a repeatable baseline before enforcing either threshold. A CPU frame benchmark alone cannot establish 60 FPS.

### 3. Match imported typography on the page and in output

- The [import tests](crates/recto-importers/tests/import_parity.rs) now cover synthetic cases from [issue #6](https://github.com/artificia1/recto-studio/issues/6). The [round-trip test](crates/recto-app/tests/studio_e2e.rs) checks text runs, page markers, grid, color and alignment inside Recto. Test a real InDesign export and open the resulting package in InDesign before claiming compatibility.
- **Verified · Threaded IDML.** Each linked chain owns one story. Recto round trips retain links, overset, named character styles, inheritance and effective formatting.
- **Verified · IDML fixes.** [Package tests](crates/recto-importers/tests/import_parity.rs) check facing-page artwork coordinates, stable frame IDs across two round trips, design-map story paths and the sorted fallback. The handoff counts embedded and external artwork, flags image problems and reports skipped tables.
- **Verified · Assets and tables.** Identical embedded artwork shares a ZIP entry. Right-page frames, escaped filenames and external links round-trip. A standalone table retains merged cells, headers, footers, Unicode and basic styling through native save/reopen and a second export.
- **Verified · Spaces.** Tests cover styled Find/Change, trailing spaces, cursor and selection offsets across frames, and PDF line order for U+00A0, U+202F and U+2007. Poppler normalizes space widths.
- **Open.** Test native Adobe InDesign handoff, mixed parent pages, object-style strokes and fills, linked and mixed-content tables, paragraph indents, Russian language mapping and licensed hyphenation patterns.
- **Exit check** — record line breaks, page labels, overflow and style IDs for a known manuscript before and after IDML import, save/reopen and PDF generation. Report unsupported features visibly.

### 4. Finish the native publishing panels

Keep [the web editor at 7d26555](https://github.com/artificia1/recto-studio/tree/7d26555) as the visual reference. Capture both implementations at matching zoom and viewport sizes for a blank document, selected text and image frames, an open menu, and a print preview. Review differences in rulers, typography, icon geometry, focus, dialogs and panel contents. Test keyboard-only use, high DPI and long translated labels. The current rail uses direct selection in the old pencil position. History shows session edits and links to recovery checkpoints. Other native panels remain under File → Panels.

The footer shows approximate process plates from the RGB proof, spot frame markers and frame-color ink warnings. Actual ink separations, per-pixel coverage and overprint require independent print-output checks.

| Current Rust behavior | Next addition | Done when |
| --- | --- | --- |
| Links now checks every spread, filters missing and modified files and previews folder matches | Review renamed files manually and test large folders on Windows | Verified ambiguity refusal, one undo and redo across spreads and zero rescans on unchanged frames. |
| Book assembles archived chapters into a project and shows their imported positions | Refresh one chapter, compare changes, merge document-level metadata and save a portable archive | Two chapters created from the same template retain distinct destinations and linked text after round-trip. |
| The outline uses paragraph tags and jumps to frames | Jump to the precise paragraph, add collapsed sections and distinguish repeated printed labels | A long chapter with two headings in one frame and repeated page labels opens the chosen destination. |
| Native proof, preflight, ICC and PDF presets exist | Group findings by cause, add next/previous, and show a pre-export checklist with validator results | A user can fix an issue and confirm its removal. Separate generated files, validation results and printer approval. |
| Two-editor collaboration uses a trusted private connection | Prioritize transport protection, reconnect and conflict recovery before richer presence | Reconnect tests preserve edits and prevent an older snapshot from replacing a newer one. |

Windows Direct3D runtime testing and licensed Adobe InDesign visual checks remain open.

### Later, with dedicated fixtures

- Vertical CJK composition, ruby and tate-chu-yoko need licensed fonts and equivalent canvas/PDF samples.
- Split long footnotes, nested transforms and Boolean paths each need independent layout, undo and output tests.
- Gate DeviceLink, spectral inks, trapping and packaging work on available press profiles, reference output and printer review. Do not infer standards conformance from preset names or the archived PDFs.

## Scope and evidence

The November notes span the former browser editor and the Rust transition. Several older tasks already have native implementations, including threaded text, manuscript import, parent assignment, individual relinking, preflight, ICC controls, PDF export and collaboration. Some older product descriptions promise more than the current desktop panels expose. Check [the UI](crates/recto-app/src/ui.rs), [book assembly](crates/recto-core/src/book.rs), [story layout](crates/recto-layout/src/story_layout.rs) and [collaboration limits](COLLABORATION.md) before marking a workflow complete.

Keep external manuscripts, old binaries and reference exports outside Git. Use the archived PDFs for comparison and run independent validators on fresh Rust exports. The book and magazine reference PDFs contain 250 and 40 A4 pages respectively.
