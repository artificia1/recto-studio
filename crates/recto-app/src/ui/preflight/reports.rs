//! File evidence is per revision. Never launch a validator or follow a path from JSON.
use super::Key;
use recto_core::persistence::{fingerprint, sha256_hex};
use serde_json::Value;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant, SystemTime},
};

const INVALID: &str = "Invalid or unsupported Recto validator report.";
const LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Idml,
    Press,
    Native,
}

struct Attachment {
    key: Key,
    kind: Kind,
    report: PathBuf,
    artifact: PathBuf,
    stamps: [(u64, SystemTime); 2],
    artifact_hash: String,
    native_hash: Option<String>,
    matches: bool,
    review: bool,
    stale: bool,
}

fn stamp(path: &Path) -> Result<(u64, SystemTime), String> {
    let meta = path.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Select a regular file.".into());
    }
    Ok((meta.len(), meta.modified().map_err(|e| e.to_string())?))
}

fn hash(value: &Value) -> Result<String, String> {
    value
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| INVALID.into())
}

fn native_passed(json: &Value) -> bool {
    let groups = [
        "pages",
        "spreads",
        "parents",
        "layers",
        "stories",
        "artwork",
        "paragraphStyles",
        "characterStyles",
        "swatches",
    ];
    let review = &json["review"];
    json["status"] == "PASS"
        && json["roundTrip"] == "indesign-roundtrip.idml"
        && json["error"] == ""
        && review["oversetOpened"] == 0
        && review["oversetReopened"] == 0
        && ["missingFonts", "links"]
            .iter()
            .all(|k| review[k].as_array().is_some_and(Vec::is_empty))
        && json["checks"].as_array().is_some_and(|checks| {
            checks.len() == groups.len()
                && groups.iter().all(|g| {
                    checks.iter().any(|c| {
                        c["group"] == *g
                            && c["matches"] == true
                            && c["opened"].is_u64()
                            && c["opened"] == c["reopened"]
                    })
                })
        })
}

impl Attachment {
    fn read(key: Key, report: PathBuf, artifact: PathBuf) -> Result<Self, String> {
        let stamps = [stamp(&report)?, stamp(&artifact)?];
        if stamps[0].0 > LIMIT {
            return Err("Select a validator JSON report under 1 MiB.".into());
        }
        let mut bytes = Vec::new();
        File::open(&report)
            .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        let json: Value =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .map_err(|_| INVALID)?;
        if json["version"] != 1 || bytes.len() as u64 > LIMIT {
            return Err(INVALID.into());
        }
        let extension = artifact
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let mut native_hash = None;
        let mut review = false;
        let (kind, hashes) = if json["application"] == "Adobe InDesign" {
            if !matches!(json["status"].as_str(), Some("PASS" | "REVIEW" | "ERROR"))
                || !json["source"].is_string()
                || !json["sourceBytes"].is_u64()
            {
                return Err(INVALID.into());
            }
            review = !native_passed(&json);
            native_hash = Some(sha256_hex(&bytes));
            (Kind::Native, Vec::new())
        } else if let Some(candidates) = json["candidates"].as_array() {
            let checks = json["checksPerformed"].as_array().ok_or(INVALID)?;
            if candidates.is_empty()
                || ![
                    "Identification",
                    "CMYK output intent",
                    "Page boxes",
                    "Transparency resources",
                ]
                .iter()
                .all(|name| checks.iter().any(|v| v == name))
            {
                return Err(INVALID.into());
            }
            let mut hashes = Vec::new();
            for item in candidates {
                if !item["file"].is_string() || item["pages"].as_u64().unwrap_or(0) == 0 {
                    return Err(INVALID.into());
                }
                hashes.push(hash(&item["sha256"])?);
            }
            (Kind::Press, hashes)
        } else {
            let source = &json["source"];
            if !source["file"].is_string() || source["referencedParts"].as_u64().unwrap_or(0) == 0 {
                return Err(INVALID.into());
            }
            if let Some(native) = json.get("nativeRoundTrip") {
                native_hash = Some(hash(&native["reportSha256"])?);
            }
            (Kind::Idml, vec![hash(&source["sha256"])?])
        };
        if kind != Kind::Native
            && (json.get("status").is_some_and(|s| s != "PASS")
                || json.get("error").is_some_and(|s| s != ""))
        {
            return Err("The validator reported a failure.".into());
        }
        let file_type = if kind == Kind::Press { "pdf" } else { "idml" };
        if !extension.eq_ignore_ascii_case(file_type) {
            return Err(format!(
                "Choose the exported .{file_type} file for this report."
            ));
        }
        let artifact_hash: String = fingerprint(&artifact)
            .map_err(|_| "Cannot read export. Choose an existing file up to 128 MiB.")?
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let matches = if kind == Kind::Native {
            json["sourceBytes"] == stamps[1].0
                && artifact.file_name().and_then(|s| s.to_str()) == json["source"].as_str()
        } else {
            hashes.contains(&artifact_hash)
        };
        if [stamp(&report)?, stamp(&artifact)?] != stamps {
            return Err("Files changed during verification. Attach again.".into());
        }
        Ok(Self {
            key,
            kind,
            report,
            artifact,
            stamps,
            artifact_hash,
            native_hash,
            matches,
            review,
            stale: false,
        })
    }

    fn changed(&self) -> bool {
        stamp(&self.report).ok() != Some(self.stamps[0])
            || stamp(&self.artifact).ok() != Some(self.stamps[1])
    }
}

#[derive(Default)]
pub(super) struct Reports {
    entries: Vec<Attachment>,
    pending: Option<Receiver<Result<Attachment, String>>>,
    error: Option<String>,
    checked: Option<Instant>,
}

impl Reports {
    fn get(&self, kind: Kind) -> Option<&Attachment> {
        self.entries.iter().find(|e| e.kind == kind)
    }

    fn status(&self, kind: Kind, key: Key) -> &'static str {
        let Some(e) = self.get(kind) else {
            return "Not run";
        };
        if e.key.0 != key.0 {
            return "Not run";
        }
        if e.key != key || e.stale {
            return "Stale";
        }
        if !e.matches {
            return "Mismatch";
        }
        if e.review {
            return "Needs review";
        }
        if kind == Kind::Native {
            // The JSX report has only a name and length. The companion validator
            // must bind BOTH the original artifact and this exact report.
            let Some(idml) = self.get(Kind::Idml) else {
                return "Unverified";
            };
            if idml.stale || idml.key != key {
                return "Stale";
            }
            if idml.native_hash.is_none() {
                return "Unverified";
            }
            if !idml.matches
                || idml.artifact_hash != e.artifact_hash
                || idml.native_hash != e.native_hash
            {
                return "Mismatch";
            }
        }
        "Verified"
    }

    pub(super) fn invalidate_export(&mut self, label: &str) {
        for e in &mut self.entries {
            if (label == "IDML" && e.kind != Kind::Press)
                || (label == "PDF" && e.kind == Kind::Press)
            {
                e.stale = true;
            }
        }
        if matches!(label, "IDML" | "PDF") {
            self.pending = None;
        }
    }

    fn start(&mut self, ctx: &egui::Context, key: Key, report: PathBuf, artifact: PathBuf) {
        let (send, recv) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        self.error = None;
        match std::thread::Builder::new()
            .name("recto-validator-report".into())
            .spawn(move || {
                crate::lower_background_thread_priority();
                let _ = send.send(Attachment::read(key, report, artifact));
                ctx.request_repaint();
            }) {
            Ok(_) => self.pending = Some(recv),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub(super) fn update(&mut self, key: Key, force: bool) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("Report check stopped.".into())
                }
                Ok(Err(e)) => self.error = Some(e),
                Ok(Ok(entry)) => {
                    self.entries.retain(|e| e.kind != entry.kind);
                    self.entries.push(entry);
                }
            }
            self.pending = None;
        }
        self.entries.retain(|e| e.key.0 == key.0);
        if !self.entries.is_empty()
            && (force
                || self
                    .checked
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(2)))
        {
            self.checked = Some(Instant::now());
            for e in &mut self.entries {
                if !e.stale && e.key == key {
                    e.stale = e.changed();
                }
            }
        }
    }

    pub(super) fn panel(&mut self, ui: &mut egui::Ui, key: Key, busy: bool) {
        for (kind, label) in [
            (Kind::Press, "PDF press checks"),
            (Kind::Idml, "IDML structure"),
            (Kind::Native, "InDesign round-trip"),
        ] {
            let status = self.status(kind, key);
            ui.label(format!("{label} · {status}"));
            if let Some(e) = self.get(kind) {
                ui.weak(format!(
                    "{} · {}",
                    e.artifact.file_name().unwrap_or_default().to_string_lossy(),
                    e.report.file_name().unwrap_or_default().to_string_lossy()
                ))
                .on_hover_text(format!(
                    "{}\n{}",
                    e.artifact.display(),
                    e.report.display()
                ));
                if status == "Unverified" {
                    ui.weak("Attach idml-checks.json generated with --native-results for the same source IDML.");
                }
            }
        }
        if !self.entries.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_secs(2));
            ui.weak("Verified means the selected file matches the report. Review the pages and printer requirements separately.");
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking file…");
                if ui.button("Cancel").clicked() {
                    self.pending = None;
                }
            });
        } else if ui
            .add_enabled(!busy, egui::Button::new("Attach validator report…"))
            .clicked()
        {
            if let Some(report) = rfd::FileDialog::new()
                .set_title("Choose a Recto validator report")
                .add_filter("Validator report", &["json"])
                .pick_file()
            {
                if let Some(artifact) = rfd::FileDialog::new()
                    .set_title("Choose the original exported file")
                    .add_filter("Export", &["pdf", "idml"])
                    .pick_file()
                {
                    self.start(ui.ctx(), key, report, artifact);
                }
            }
        }
        if !self.entries.is_empty() && ui.small_button("Clear reports").clicked() {
            *self = Self::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    const KEY: Key = (7, (3, 1));

    fn idml(content: &[u8]) -> Value {
        json!({"version":1,"source":{"file":"proof.idml","referencedParts":11,"sha256":sha256_hex(content)}})
    }

    #[test]
    fn idml_attachment_checks_bytes_and_invalidates_on_revision_or_file_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proof.idml");
        let report = dir.path().join("idml-checks.json");
        fs::write(&path, b"sample").unwrap();
        fs::write(&report, idml(b"sample").to_string()).unwrap();
        let mut reports = Reports::default();
        assert_eq!(reports.status(Kind::Idml, KEY), "Not run");
        reports.start(&egui::Context::default(), KEY, report, path.clone());
        let deadline = Instant::now() + Duration::from_secs(10);
        while reports.pending.is_some() {
            assert!(Instant::now() < deadline);
            reports.update(KEY, false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(reports.status(Kind::Idml, KEY), "Verified");
        assert_eq!(reports.status(Kind::Idml, (7, (4, 1))), "Stale");
        assert_eq!(reports.status(Kind::Idml, (7, (3, 2))), "Stale");
        fs::write(path, b"changed").unwrap();
        reports.update(KEY, true);
        assert_eq!(reports.status(Kind::Idml, KEY), "Stale");
        reports.update((8, (3, 1)), false);
        assert!(reports.entries.is_empty());
    }

    #[test]
    fn press_attachment_matches_any_candidate_and_rejects_same_size_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pdfx4.pdf");
        let report = dir.path().join("press-checks.json");
        let json = json!({"version":1,"checksPerformed":["Identification","CMYK output intent","Page boxes","Transparency resources"],
            "candidates":[{"file":"first.pdf","pages":1,"sha256":sha256_hex(b"old")},
                          {"file":"pdfx4.pdf","pages":1,"sha256":sha256_hex(b"new")}]});
        fs::write(&report, json.to_string()).unwrap();
        let mut reports = Reports::default();
        for (content, status) in [(b"bad", "Mismatch"), (b"new", "Verified")] {
            fs::write(&path, content).unwrap();
            reports.entries = vec![Attachment::read(KEY, report.clone(), path.clone()).unwrap()];
            assert_eq!(reports.status(Kind::Press, KEY), status);
        }
        reports.invalidate_export("PDF");
        assert_eq!(reports.status(Kind::Press, KEY), "Stale");
    }

    #[test]
    fn malformed_reports_and_presets_never_verify() {
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("idml-checks.json");
        let path = dir.path().join("proof.idml");
        fs::write(&path, b"current").unwrap();
        let mut failed = idml(b"current");
        failed["status"] = json!("ERROR");
        let mut invalid = idml(b"current");
        invalid["source"]["sha256"] = json!("z".repeat(64));
        for content in [
            "{".to_owned(),
            json!({"version":1,"target":"PDF/X-4","status":"PASS"}).to_string(),
            invalid.to_string(),
            failed.to_string(),
        ] {
            fs::write(&report, content).unwrap();
            assert!(Attachment::read(KEY, report.clone(), path.clone()).is_err());
        }
    }

    #[test]
    fn native_pass_needs_a_matching_hash_for_both_source_and_report() {
        let dir = tempfile::tempdir().unwrap();
        let native = dir.path().join("roundtrip-report.json");
        let source = dir.path().join("proof.idml");
        let checks = dir.path().join("idml-checks.json");
        fs::write(&source, b"sample").unwrap();
        let groups = [
            "pages",
            "spreads",
            "parents",
            "layers",
            "stories",
            "artwork",
            "paragraphStyles",
            "characterStyles",
            "swatches",
        ];
        let mut json = json!({"version":1,"application":"Adobe InDesign","source":"proof.idml","sourceBytes":6,"status":"PASS","error":"",
          "roundTrip":"indesign-roundtrip.idml","checks":groups.map(|group|json!({"group":group,"matches":true,"opened":1,"reopened":1})),
          "review":{"missingFonts":[],"links":[],"oversetOpened":0,"oversetReopened":0}});
        let bytes = format!("\u{feff}{json}").into_bytes();
        fs::write(&native, &bytes).unwrap();
        let mut reports = Reports::default();
        reports
            .entries
            .push(Attachment::read(KEY, native.clone(), source.clone()).unwrap());
        assert_eq!(reports.status(Kind::Native, KEY), "Unverified");
        let mut proof = idml(b"sample");
        proof["nativeRoundTrip"] = json!({"reportSha256":sha256_hex(&bytes)});
        fs::write(&checks, proof.to_string()).unwrap();
        reports
            .entries
            .push(Attachment::read(KEY, checks, source.clone()).unwrap());
        assert_eq!(reports.status(Kind::Native, KEY), "Verified");
        fs::write(&native, json.to_string()).unwrap();
        reports.entries[0] = Attachment::read(KEY, native.clone(), source.clone()).unwrap();
        assert_eq!(reports.status(Kind::Native, KEY), "Mismatch");
        json["review"]["oversetOpened"] = json!(1);
        fs::write(&native, json.to_string()).unwrap();
        reports.entries[0] = Attachment::read(KEY, native, source).unwrap();
        assert_eq!(reports.status(Kind::Native, KEY), "Needs review");
    }
}
