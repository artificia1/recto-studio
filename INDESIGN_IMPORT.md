# Opening InDesign documents

## Editable layouts: IDML

Open the original document in a compatible, licensed InDesign installation,
then use **File → Export → InDesign Markup (IDML)**. Import that `.idml` file
in Recto Studio. This uses InDesign's actual document conversion, followed by
Recto's existing IDML parser. It does not require cloud upload or a conversion
subscription. If you do not have InDesign, ask the document creator for IDML.

When you choose an INDD file in Recto, its import dialog offers an **IDML
conversion kit**. Save and extract the ZIP. Copy `Recto-Export-IDML.jsx` into
InDesign's user Scripts Panel folder, open the source document in InDesign,
and run the script from **Window → Utilities → Scripts**. Choose a separate
IDML destination, then return to Recto and choose **Import converted IDML**.
The script exports the active document without saving or closing the source.

Recto imports supported IDML page geometry, objects, text and styles. It is
not a promise of pixel-identical rendering: fonts, linked image files, effects,
unsupported typography and other advanced features may need relinking or
manual review. Preserve the source and compare important pages and exports.

## Export back to IDML

Choose **Export → Adobe InDesign Package (.idml)**. Recto writes one Story
for each linked chain, even when it crosses spreads. Each TextFrame references
the same story and its neighbours. Independent frames keep separate stories.
The head owns the full styled text. On import, Recto composes local ranges
and keeps any overset in the last frame for editing.

Named character styles are exported with their parent references. Direct
overrides remain on individual runs. Recto records which part of a combined
bold/italic face was inherited in an XML processing instruction. Other editors
may discard that hint. Check the resulting face and the installed fonts.

Rust tests inspect the XML and reimport generated packages. They check thread
counts, reciprocal links, overset, inherited character formatting and changes
to a parent style after reopening a project. Separate tests cover paragraph
styles, page markers and grid preferences. CI checks ZIP structure, mimetype,
manifest references and XML parsing. These checks do not establish Adobe
compatibility. Review fonts, artwork, swatches, complex effects and page breaks.

## Artwork and tables

Embedded PNG, JPEG, GIF, WebP and SVG payloads go into `Links/` under a
content hash. Repeated placements share one file. External references remain
links and need the original files. Check `embeddedImages` and `externalLinks`
for frame counts and `imageIssues` for empty or unreadable sources. Recto
tests cover a right-page placement, image borders, layers, nonprinting,
escaped filenames, byte equality and a missing external file.

Each supported table gets a dedicated story and frame. Both count in the
package totals. Recto restores the table as one editable object. Tests cover
merged cells, Unicode text, header and footer rows, explicit row and column
sizes, fills, a uniform border and padding through native save and reopen.
A processing instruction distinguishes inherited cell defaults from overrides.
Third-party editors may remove this hint. Check `tables` and `skippedTables`
before delivery. Linked, malformed or oversized grids (over 250,000 slots)
are omitted with individual handoff warnings. Import reports an error for
mixed prose and tables, nested tables or multiple frames sharing a table.

The ZIP and Recto round-trip checks do not verify visual placement in
InDesign. Inspect table breaks, cell styles, image cropping and link resolution
in a licensed installation. Mixed parent pages and object styles remain open.

## Check a Recto export in InDesign

1. Export **InDesign Validation Kit (.zip)** and extract it. Compare the
   story, threaded story, frame and named character style counts in
   `handoff.json` with the source. The `oversetHeads` list is a Recto estimate
   using local fonts. The `recto_check_idml_handoff` automation tool returns
   the same summary alongside its review findings.
2. Install the intended fonts, gather linked assets and run the included
   [validation script](public/conversion/Recto-Validate-IDML.jsx) in a licensed
   Adobe InDesign installation. Choose the exported IDML and a results folder.
3. Inspect `roundtrip-report.txt`, compare the pages visually and reopen
   `indesign-roundtrip.idml` in Recto. Check overset and missing fonts or
   links before approving the handoff. Keep the JSON report and both files.

To verify the container and record the result of that native check, run

```sh
python scripts/validate-idml.py handoff.idml --native-results path/to/results
```

## INDD recovery is not layout import

The binary INDD database is not decoded by Recto. Its optional content-recovery
mode reads an embedded preview, XMP metadata and heuristic Latin text fragments.
It cannot determine the original page geometry, reading order, styles or object
positions. Text may be missing, duplicated, stale or incomplete.

Recovery requires an explicit choice to replace the current document. The
result is labelled **Recovered content** and uses A4 recovery workspaces,
not reconstructed original pages. All detected text fragments remain in a
single text story; overset content can be inspected and paginated normally.
The original INDD file is never modified. Save the current Recto project before
opening a recovery or another document. If recovery finds no text or preview,
the current project is preserved and an error explains the IDML route.

The previous implementation incorrectly described this fragment extraction
as native layout import and synthesized a few pages. That behaviour has been
removed. Standalone native INDD reconstruction is not implemented in 1.2.4.

References: [Adobe's IDML export format](https://developer.adobe.com/indesign/uxp/dom/api/e/export-format/)
and [running InDesign scripts](https://helpx.adobe.com/ca/indesign/desktop/automation-and-scripting/document-automation/automate-workflows-with-scripts.html).
