# Working with fonts

In the Rust editor, open **File → Font library** or **Browse fonts…** under
Typeface. Search installed families and styles, then add a face to the document.
You can also select several files at once or drop them into the editor. Use the
file picker's All files filter for renamed or extensionless font files.

Recto reads scalable TTF and OTF fonts, WOFF and WOFF2 web fonts, and TTC and
OTC collections. Importing a collection adds all eligible faces (up to 256).
Choose an installed face to add only that style. Each import is one undo step.
Repeated copies of the same decoded font are skipped. Distinct faces with matching
names get separate entries. The library reports skipped files and faces.

Files and decoded faces are limited to 64 MiB each, with 128 MiB of decoded
fonts per batch. The project stores standalone font data so it can reopen offline.
Only embed fonts licensed for editable documents. Recto rejects restricted
embedding, bitmap-only fonts and files without supported outlines. Legacy Type 1,
DFONT and EOT files need conversion by the font provider. Variable fonts open
at their default settings. Check coverage and exported output for your script.

The normal PDF exporter subsets supported TrueType and CFF OpenType faces in text
frames, master text, footnotes and tables. Embedded CID fonts include Unicode
mappings for search and copying. Shaped runs that need different visual and logical
ordering use outlines with a searchable Unicode layer where the font covers the
characters. Embedding and subsetting permissions still apply. Use the accessible
preset when the PDF also needs a semantic structure tree.
Custom outline paragraphs currently use left, center, or right placement; full
justification and tracking need further work.
Specialized cover and imposition exporters retain their existing text handling.

EPUB packages include font files and font declarations. Flipbooks embed font data.
Reader/browser support and font licensing still apply. EPUB readers may override
publisher fonts in their own settings.

For static TrueType and CFF OpenType faces that permit embedding and prohibit
subsetting, supported PDF exports keep the complete font program. Standalone
TrueType uses the original sfnt bytes. CFF uses the untouched CFF table from
OTF, WOFF, or WOFF2, including its original glyphs, hints and subroutines. Name-keyed CFF uses searchable
single-byte encodings that share the same program. CID-keyed CFF uses its
original CID mapping. CFF2 and variable TrueType require a static instance when
subsetting is permitted.
