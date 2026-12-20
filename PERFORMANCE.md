# Rust editor performance

Use the native editor's own tests when comparing changes. Keep the external inputs in one directory, separate from this checkout. The ignored diagnostic expects `nonfiction.rectobook`, `magazine.recto` and `editorial-interchange.idml`.

```sh
RECTO_FIXTURES=/path/to/benchmarks cargo test --locked -p recto-app --test publication_perf -- --ignored --nocapture
cargo test --locked -p recto-app --lib report_large_project_open_times -- --ignored --nocapture
cargo test --locked -p recto-app --lib report_warm_editor_frame_times -- --ignored --nocapture
```

Use `--release` on **both** revisions for release decisions. The fixture diagnostic warms each path, then reports a median of five synchronous session opens and 31 headless egui frames with the outline visible. Open includes session preparation. Frame time includes construction of the entire editor UI and excludes GPU presentation, tessellation and input latency. The diagnostic checks page counts and reports headings and editor preflight findings. It does not write to the inputs.

For a same-machine comparison, copy the test file into the older checkout's `crates/recto-app/tests/` directory if necessary. Keep hardware, toolchain, fonts, power mode and build profile fixed. Repeat after other builds finish. Use the [Rust development plan](RUST_ROADMAP.md) for follow-up profiling and proposed budgets.

## Undo history and embedded fonts

The desktop editor retains up to 80 document states. Each history entry shares unchanged spreads and document metadata with the preceding entry. Embedded font data is an immutable `Arc<str>` in Rust, so a metadata change such as renaming the publication can keep the same font payload. Project JSON still stores the original string. A history jump restores the selected state directly, without applying the intermediate edits.

Run `cargo test --workspace --locked --lib -- history` to check history navigation, branching, preflight and memory sharing. The 80-state test checks allocation identity for a synthetic 1 MiB font payload and two title versions. Total process memory also includes the document, artwork, caches and other state.

## Incremental reflow

When editing a linked story, Recto checks the stored frame ranges against the last verified layout. It reconsiders the paragraph before the edit because a heading can be set to stay with the following paragraph. Layout stops once the remaining styled text begins in the same frame as before. Insertions and deletions can shift later character offsets without changing the words on those pages. Both direct editing and Find / Change use this check.

The first edit after reopening a saved project can still need a full pass. Changed fonts, unverified geometry, a different thread, undo and inconsistent ranges also invalidate reuse. Text that no longer fits stays in the last frame for editing and preflight.

Run the regression tests and the separate timing diagnostic from the workspace root.

```sh
cargo test --workspace --locked --lib -- incremental_reflow
cargo test --workspace --locked --lib -- report_incremental_reflow --ignored --nocapture
```

The diagnostic adds two characters to the first paragraph of a generated 4,000-paragraph manuscript. It alternates full and incremental preparation on the same document, discards a warm-up pair, and checks equality of all frame updates on each run. It excludes installing the edits, history snapshots, preflight and rendering. Changes that move later text onto different pages may require reflow through the final frame.

On 18 December 2026 the Linux debug build generated 86 linked frames. The median first-paragraph edit took **222.83 ms** with full preparation and **11.36 ms** with incremental preparation across five measured pairs. This measures an edit that keeps the following pages intact. It does not establish end-to-end input latency or release performance.

## Text continuity during zoom

Run `cargo test --locked -p recto-app --lib gpu_canvas::tests::zoom_` to exercise rapid scale changes and a frame with no time left to prepare glyphs. The tests check that words keep their document positions, that visible text still produces vertices, and that a large zoom gets a sharper rendering once input stops.

During wheel or pinch zoom, the canvas scales the last complete spread while it still covers the viewport. When zooming reveals more of the page, the renderer can draw new lines while scaling previously prepared ones. After 120 ms without zoom input, the usual resolution limits apply again. Each line keeps at most one earlier rendering until its replacement is ready. A font atlas reset or a change in display pixel density still requires fresh glyphs.

For a visual check, zoom in and out quickly on a text-heavy page, reverse direction halfway through and pan to expose another column. Previously visible words should stay in place on the page. A brief change in sharpness is expected after a large zoom.

## Linux development measurements · 18 December 2026

The final comparison ran the branch, [1.6.2](https://github.com/artificia1/recto-studio/commit/0621f2d), then the branch again on an Intel Pentium B980 at 2.40 GHz. All three runs used the same files and an unoptimized Rust test build. The two branch medians are shown as a range. Times are in milliseconds. No builds or other test jobs were running during the comparison.

| Input | Open 1.6.2 | Open branch | Frame 1.6.2 | Frame branch |
| --- | ---: | ---: | ---: | ---: |
| 250-page book | 470 | 151–253 | 16.1 | 7.2–7.4 |
| 40-page magazine | 3,124 | 668–835 | 14.3 | 13.6–14.7 |
| 2-page IDML | 11.7 | 8.0–9.1 | 6.4 | 9.8–11.3 |

Both branch runs opened the book and magazine faster. Magazine frame times were close to the baseline. **The IDML frame regressed** by 3.4–4.9 ms. Profile the new toolbar, font resolution and canvas separately before tuning. Linux now resolves fonts that the old loader missed, so text metrics can differ even with identical installed fonts.

All three files retained their page counts and reported zero editor preflight findings. None contained tagged headings. The book result includes avoiding repeated scans of an empty outline. A separate regression test checks scrolling with 500 headings. These timings cover warm session work only. They do not establish release performance, print accuracy, Windows behavior or the time to first fully composed page.

## Historical browser measurements

The remainder of this document describes the retired JavaScript build. Its npm commands, browser timings and memory budgets apply to that edition only. The Rust workspace builds with Cargo.

# Startup performance

This report measures the production build, including scripts referenced directly by
HTML and all static dependencies of the entry module. Deferred tools still have
to be downloaded when first used.

## Measured change

Local production builds on Windows with Node 24.18, using the same installed
dependencies:

| Startup JavaScript | Before | After | Reduction |
| --- | ---: | ---: | ---: |
| Minified bytes | 1,604,272 | 766,290 | 52% |
| Gzip bytes | 486,353 | 219,031 | 55% |

The baseline consisted of a 1,239,809-byte application bundle plus a
364,463-byte vendored jsPDF script. The new build loads one application bundle
initially. Gzip figures are calculated locally, not observed network transfer;
actual compression depends on the hosting server.

PDF, EPUB, flipbook, IDML export, document packaging, booklet imposition, cover
design, InDesign import, and manuscript import load through dynamic imports.
The duplicate HTML jsPDF script is no longer loaded. Table rendering shares
lightweight PDF color helpers without importing the PDF generator. Existing
PDF helper exports remain available for callers.

Print dialogs show loading/cancel and failure/close states. Export loading errors
are shown without replacing the document. Drag-and-drop import failures are also
reported. Existing font decoding, collaboration, and script-interpreter chunks
remain deferred.

## Repeat the measurements

```sh
npm run build
npm run analyze:bundle
npm run test:e2e
```

`analyze:bundle` reads Vite's manifest and built HTML, follows static imports,
and totals raw and gzip bytes. It exits unsuccessfully above 1,000,000 raw bytes
or 300,000 gzip bytes. CI checks this budget after every build. The budget leaves
headroom for editor development while detecting a return to eager PDF loading.

The startup browser test logs `STARTUP_METRICS` using the public Performance API,
checks the initial resource size, and checks that named export/import/print chunks
are absent. Other browser tests open print tools, import manuscripts/IDML, and
download PDF/EPUB files, exercising their first-use loading paths. An aborted EPUB
module request checks failure feedback and document preservation.

## Large-publication benchmarks

`npm run benchmark:publications -- --ci` generates a 250-page threaded book and
a 40-page magazine with three raster placements per page. It measures parsing,
composition, preflight, opening, spread navigation, a Story Editor commit and
PDF generation. The same Windows x64 and Node 24.18 setup produced these local
measurements with the original benchmark fixture before and after the changes.

| Operation | Before | After |
| --- | ---: | ---: |
| Open the 250-page book | 7.59 s | 4.49 s |
| Commit a story edit and reflow the book | 7.86 s | 0.27 s |
| Export the 40-page magazine PDF | 62.84 s | 30.24 s |
| Peak benchmark process resident memory | 741 MiB | 727 MiB |

The editor reuses a composed layout when publication references are current.
PDF export reuses raster metadata and image aliases within a single export.
The generated PDFs, timings and editable fixtures are written to
`build/production-benchmark/`. Run `python scripts/validate-production.py` after
installing `pypdf` to check geometry, text and raster placement independently.
Add `--render` with `pypdfium2` and `Pillow` installed to save two rendered samples.

Set `RECTO_MEASURE_PUBLICATIONS=1` when running Playwright against a built editor
to measure project opening, navigation, typing, commit and browser heap usage.
The browser timings are diagnostic. Font loading, host load, caches and document
content affect results. CI saves metrics as an artifact and sets time and memory
ceilings on the standalone benchmark to catch stalled operations.

## Remaining work

The Rust raster module processes larger RGBA buffers one MiB at a time and
caps its WebAssembly memory at three MiB. Tone adjustment, straight-alpha
restoration, ICC sample preparation and compositing onto white share the same
kernels. The app can hand off consumed ICC buffers to its color worker and
releases PDF tile surfaces after each render. Decoded source images still need
their own buffers.

PDF downloads serialize into byte chunks using the existing writers' object
offset and cross-reference calculations. Tagged and press exports parse the
initial render from those chunks and share one PDF object graph through
finalization. PDF.js receives byte ranges for transparency rendering and proof
review. Its worker owns any document-sized buffer required by its renderer.
ZIP packages and headless PDF writers accept the original PDF chunks.
Callers requesting `output('arraybuffer')` receive a contiguous buffer for
compatibility.

Desktop project open and save use one MiB transfers. Project saves serialize
JSON in batches and stage it in a temporary file. Rust checks for external
edits before replacing a bound project. The editor builds and validates the
project object from UTF-8 chunks, including for files opened in the browser.
The parsed project still needs to fit in editor memory. Older desktop shells
support the legacy commands.

To regenerate the bundled raster module, run `rustup target add
wasm32-unknown-unknown` and then `node scripts/build-raster-wasm.mjs`. Normal
web builds use the bundled module.

The editor bundle remains above Vite's 500 kB warning threshold; the warning is
retained. Photoshop support still contributes an eager dependency because current
layer operations use synchronous APIs. Change that boundary only with dedicated
PSD workflow checks. See PUBLISHING.md for independent export validation, publishing limitations, and
the dependency audit enforced by CI.

## 20 December 2026 · Synthetic IDML warm frames, release

Pentium B980, Linux, 1366 × 768 headless References view. With `RECTO_FIXTURES` unset, the diagnostic used `crates/recto-app/tests/fixtures/synthetic-thread.idml` (two pages, threaded styled text and an embedded image). This measures CPU work before presentation. It cannot establish a change against the 18 December editorial document.

```sh
cargo test --release --locked -p recto-app --lib ui::idml_perf::report_idml_warm_sections -- --ignored --nocapture
```

Median open after warmup was **1.964 ms**. Across 155 warm frames, median time was **0.501 ms** and p95 was **0.636 ms**. The run recorded **0 warm outline scans** and **52 canvas face lookups**.

| Section | Median (µs) | p95 (µs) |
| --- | ---: | ---: |
| Main toolbar | 197.408 | 251.032 |
| Status bar | 85.518 | 101.031 |
| Inspector | 54.020 | 70.165 |
| Contextual controls | 45.309 | 57.653 |
| Tool palette | 44.492 | 51.090 |
| Canvas and dialogs | 27.061 | 42.290 |
| Worker results | 1.136 | 1.974 |
| Document and input | 0.856 | 1.534 |
| Theme and font sync | 0.363 | 0.582 |

Profile the toolbar (about 39% of the median frame) and status bar (17%) first. Separate menu, title and navigation costs on the original document before changing widget work.
The counts provide no evidence that an outline or font cache change would help.

## 20 December 2026 · Synthetic IDML before and after the UI experiment

Pentium B980, Linux release build, 1366 × 768, References inspector, `synthetic-thread.idml`. Both runs used `cargo test --release --locked -p recto-app --lib ui::idml_perf::report_idml_warm_sections -- --ignored --nocapture`. Before is the logged 155-frame run above. After is the same diagnostic on the assets and tables build with the proposed toolbar and footer caches enabled.

| Section (µs) | Before median | After median | Before p95 | After p95 |
|---|---:|---:|---:|---:|
| All 155 warm frames | 501.234 | 555.646 | 636.141 | 908.627 |
| Main toolbar | 197.408 | 218.301 | 251.032 | 343.536 |
| Status bar | 85.518 | 90.778 | 101.031 | 112.747 |
| Inspector | 54.020 | 61.591 | 70.165 | 84.929 |
| Contextual controls | 45.309 | 50.930 | 57.653 | 79.633 |
| Tool palette | 44.492 | 49.480 | 51.090 | 68.876 |
| Canvas and dialogs | 27.061 | 29.437 | 42.290 | 47.034 |
| Worker results | 1.136 | 0.905 | 1.974 | 2.207 |
| Document and input | 0.856 | 1.034 | 1.534 | 2.209 |
| Theme and font sync | 0.363 | 0.352 | 0.582 | 0.648 |

Median open changed from 1.964356 to 1.473454 ms. Both runs recorded zero warm outline scans and 52 canvas face lookups. The experiment reused formatted labels and the two turn-arrow meshes. Tests verified label invalidation and exact mesh equality at three display scales.

**Decision · Removed the toolbar and status bar changes.** The candidate missed the no-regression requirement. Unchanged sections also slowed and the five groups varied significantly. These two observations cannot isolate the cause. The after column describes the rejected candidate. The delivered app uses the previous toolbar and footer. For the next performance test, alternate builds on a fixed power profile with the same document and measure allocations separately.
