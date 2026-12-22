# Recto Studio release checklist

Record the candidate commit, tester, date and evidence for each gate. Keep the version and tags unchanged until the candidate passes.

## Release gates

- [ ] Confirm the candidate diff contains no generated results or private manuscripts. Verify a clean [deploy.yml](.github/workflows/deploy.yml) run on that exact commit. Check formatting, strict Clippy, locked tests, optimized build, PDF renders, veraPDF, EPUBCheck and IDML. Save the run link and validator reports.
- [ ] On Windows x64, launch the portable Direct3D (D3D) build. Import a font, zoom text, pan, resize, compare and cancel a chapter, then refresh and undo. Close an edited copy without saving and check the original. Reopen a saved copy and export a PDF. Record GPU, driver and scaling.
- [ ] In licensed Adobe InDesign with the intended fonts and links, run [Recto-Validate-IDML.jsx](public/conversion/Recto-Validate-IDML.jsx) on the InDesign Validation Kit. Follow the [native check](INDESIGN_IMPORT.md#check-a-recto-export-in-indesign). Retain both IDMLs and reports. Compare parents, swatches, line breaks, overset, labels and tables visually.
- [ ] In Preflight → Pre-export checklist → Attach validator report, select the original IDML and its report. For the native check, use the InDesign report and matching `idml-checks.json` generated with `--native-results`. Confirm Verified for matching evidence, Mismatch for an altered file and Stale after editing the document. Review reading order, alternative descriptions and printer proofs separately.
- [ ] Run [encrypted collaboration](COLLABORATION.md#encrypted-transport-and-limits) on **two physical computers** with matching builds on a trusted LAN. Use an RFC1918 address. For `RECTO-LIVE-3` with Noise `NNpsk0`, first try a wrong 64-hex key. Confirm rejection before any snapshot arrives and verify the host’s unsaved edits remain intact.
- [ ] Host again with a fresh invitation. Join with the correct key, edit from both machines, interrupt the connection and confirm both local copies survive. Save both copies and reconnect manually. Keep keys out of recordings and logs. Tailscale/CGNAT (`100.64.0.0/10`) remains blocked pending separate review.
- [ ] After CI and human sign-off, bump the workspace and lockfile to `1.7.0`, prepare release notes, signed packages and checksums, and verify CI on the final commit before tagging `v1.7.0`.

## Launch materials

- [ ] Record a 45–60 second demo using shareable content. Spend 10 seconds opening a book, 15 comparing a chapter and undoing, 10 on smooth zoom and type, then 15 exporting and matching a report.
- [ ] **Show HN** · Lead with a runnable native build, short demo and one concrete limitation. Ask for reproduction steps.
- [ ] **r/rust** · Explain the six-crate design, background comparison, fixture-based typography test and measurements.
- [ ] **r/selfpublish** · Show chapter updates, page numbering and print proof review. Explain where human checks remain.
- [ ] **r/zines** · Show a small illustrated spread and booklet workflow. Offer a sample file with cleared artwork rights.

Review each community’s posting rules before sharing. Publish only after release approval.
