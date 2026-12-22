use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::model::defaults::initial_editorial_state;
use crate::model::types::{CanvasElement, ProjectState};
use crate::model::validation::parse_project;

pub const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
pub const CHUNK_BYTES: usize = 1024 * 1024;
const MAX_PROJECT_HANDLES: usize = 16;
const STALE_AFTER: Duration = Duration::from_secs(600);
const EXTERNAL_CHANGE: &str =
    "The project file changed on disk. Use Save As to keep your edits in a separate file.";

const ARCHIVE_FORMAT: &str = "recto-project-archive";
const ARCHIVE_MANIFEST_NAME: &str = "manifest.json";
const ARCHIVE_PROJECT_NAME: &str = "project.recto";

pub type Fingerprint = [u8; 32];

pub enum ProjectWrite {
    SaveAs,
    Existing {
        handle: String,
        expected: Fingerprint,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectFile {
    pub handle: String,
    pub name: String,
}

struct OpenProject {
    id: u64,
    path: PathBuf,
    fingerprint: Fingerprint,
}

#[derive(Default)]
pub struct ProjectFiles {
    next_id: u64,
    files: VecDeque<OpenProject>,
}

fn file_name(path: &Path) -> Result<String, String> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| "Invalid project file name.".into())
}

pub fn fingerprint(path: &Path) -> Result<Fingerprint, String> {
    if !path.is_file() {
        return Err(EXTERNAL_CHANGE.into());
    }
    let file = File::open(path).map_err(|_| EXTERNAL_CHANGE)?;
    let mut reader = file.take(MAX_FILE_BYTES + 1);
    let mut digest = Sha256::new();
    let mut bytes = [0; 32 * 1024];
    let mut total = 0;
    loop {
        let count = reader.read(&mut bytes).map_err(|_| EXTERNAL_CHANGE)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > MAX_FILE_BYTES {
            return Err(EXTERNAL_CHANGE.into());
        }
        digest.update(&bytes[..count]);
    }
    Ok(digest.finalize().into())
}

pub fn persist_file(
    path: &Path,
    bytes: &[u8],
    expected: Option<Fingerprint>,
) -> Result<(), String> {
    persist_file_with(path, expected, |file| {
        file.write_all(bytes).map_err(|error| error.to_string())
    })
}

pub fn persist_file_with(
    path: &Path,
    expected: Option<Fingerprint>,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    let parent = path.parent().ok_or("Invalid save location.")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let mut temporary = NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    write(temporary.as_file_mut())?;
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    if let Some(expected) = expected {
        if fingerprint(path)? != expected {
            return Err(EXTERNAL_CHANGE.into());
        }
    }
    temporary.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn is_native_project(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("recto"))
}

impl ProjectFiles {
    pub fn remember(&mut self, path: PathBuf, bytes: &[u8]) -> Result<ProjectFile, String> {
        self.remember_fingerprint(path, Sha256::digest(bytes).into())
    }

    pub fn remember_fingerprint(
        &mut self,
        path: PathBuf,
        fingerprint: Fingerprint,
    ) -> Result<ProjectFile, String> {
        let name = file_name(&path)?;
        self.next_id += 1;
        let id = self.next_id;
        self.files.push_back(OpenProject {
            id,
            path,
            fingerprint,
        });
        if self.files.len() > MAX_PROJECT_HANDLES {
            self.files.pop_front();
        }
        Ok(ProjectFile {
            handle: id.to_string(),
            name,
        })
    }

    pub fn save_target(&self, handle: &str) -> Result<(PathBuf, Fingerprint), String> {
        let id = handle
            .parse::<u64>()
            .map_err(|_| "Save this document once more before overwriting it.")?;
        let entry = self
            .files
            .iter()
            .find(|f| f.id == id)
            .ok_or("Save this document once more before overwriting it.")?;
        Ok((entry.path.clone(), entry.fingerprint))
    }

    pub fn update_handle(
        &mut self,
        handle: &str,
        path: PathBuf,
        bytes: &[u8],
    ) -> Result<ProjectFile, String> {
        let id = handle
            .parse::<u64>()
            .map_err(|_| "Invalid project handle.")?;
        let fp: Fingerprint = Sha256::digest(bytes).into();
        if let Some(entry) = self.files.iter_mut().find(|f| f.id == id) {
            entry.path = path.clone();
            entry.fingerprint = fp;
            let name = file_name(&path)?;
            return Ok(ProjectFile {
                handle: handle.to_string(),
                name,
            });
        }
        self.remember_fingerprint(path, fp)
    }
}

struct ReadSession {
    owner: String,
    path: PathBuf,
    file: File,
    length: u64,
    offset: u64,
    digest: Sha256,
    touched: Instant,
}

#[derive(Default)]
pub struct DocumentReaders {
    next: u64,
    sessions: HashMap<u64, ReadSession>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocumentRead {
    pub token: String,
    pub name: String,
    pub length: u64,
}

impl DocumentReaders {
    pub fn begin(&mut self, owner: String, path: PathBuf) -> Result<DocumentRead, String> {
        self.sessions
            .retain(|_, session| session.touched.elapsed() < STALE_AFTER);
        let file = File::open(&path).map_err(|error| error.to_string())?;
        let metadata = file.metadata().map_err(|error| error.to_string())?;
        let length = metadata.len();
        if !metadata.is_file() || length > MAX_FILE_BYTES {
            return Err("Please choose a document file within the 128 MB limit.".into());
        }
        let name = file_name(&path)?;
        self.next = self
            .next
            .checked_add(1)
            .ok_or("No document read tokens remain.")?;
        self.sessions.insert(
            self.next,
            ReadSession {
                owner,
                path,
                file,
                length,
                offset: 0,
                digest: Sha256::new(),
                touched: Instant::now(),
            },
        );
        Ok(DocumentRead {
            token: self.next.to_string(),
            name,
            length,
        })
    }

    pub fn read(&mut self, owner: &str, token: &str, offset: u64) -> Result<Vec<u8>, String> {
        let session = self.session(owner, token)?;
        if offset != session.offset || offset == session.length {
            return Err("Invalid document read position.".into());
        }
        let count = (session.length - offset).min(CHUNK_BYTES as u64) as usize;
        let mut bytes = vec![0; count];
        session
            .file
            .read_exact(&mut bytes)
            .map_err(|error| error.to_string())?;
        session.offset += count as u64;
        if is_native_project(&session.path) {
            session.digest.update(&bytes);
        }
        session.touched = Instant::now();
        Ok(bytes)
    }

    pub fn finish(
        &mut self,
        owner: &str,
        token: &str,
        projects: &mut ProjectFiles,
    ) -> Result<Option<ProjectFile>, String> {
        let session = self.session(owner, token)?;
        if session.offset != session.length
            || session
                .file
                .read(&mut [0])
                .map_err(|error| error.to_string())?
                != 0
        {
            return Err("The document changed while it was being read. Open it again.".into());
        }
        let id = token
            .parse::<u64>()
            .map_err(|_| "Invalid document read token.")?;
        let session = self
            .sessions
            .remove(&id)
            .ok_or("The document read is unavailable.")?;
        if is_native_project(&session.path) {
            return projects
                .remember_fingerprint(session.path, session.digest.finalize().into())
                .map(Some);
        }
        Ok(None)
    }

    fn session(&mut self, owner: &str, token: &str) -> Result<&mut ReadSession, String> {
        let id = token
            .parse::<u64>()
            .map_err(|_| "Invalid document read token.")?;
        self.sessions
            .get_mut(&id)
            .filter(|session| session.owner == owner)
            .ok_or_else(|| "The document read is unavailable.".into())
    }
}

struct PendingExport {
    owner: String,
    destination: PathBuf,
    file: NamedTempFile,
    expected: u64,
    written: u64,
    touched: Instant,
    project: Option<ProjectWrite>,
}

#[derive(Default)]
pub struct ExportStreams {
    next_id: u64,
    pending: HashMap<u64, PendingExport>,
}

impl ExportStreams {
    pub fn begin_file(
        &mut self,
        owner: String,
        path: PathBuf,
        expected: u64,
        project: Option<ProjectWrite>,
    ) -> Result<u64, String> {
        if expected > MAX_FILE_BYTES {
            return Err("This export exceeds the 128 MB desktop save limit.".into());
        }
        self.pending
            .retain(|_, export| export.touched.elapsed() < STALE_AFTER);
        let parent = path.parent().ok_or("Invalid save location.")?;
        let file = NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("No export tokens remain.")?;
        let id = self.next_id;
        self.pending.insert(
            id,
            PendingExport {
                owner,
                destination: path,
                file,
                expected,
                written: 0,
                touched: Instant::now(),
                project,
            },
        );
        Ok(id)
    }

    pub fn write(&mut self, owner: &str, id: u64, offset: u64, chunk: &[u8]) -> Result<(), String> {
        let export = self
            .pending
            .get_mut(&id)
            .filter(|export| export.owner == owner)
            .ok_or("The export save is unavailable.")?;
        if chunk.is_empty()
            || chunk.len() > CHUNK_BYTES
            || offset != export.written
            || chunk.len() as u64 > export.expected - export.written
        {
            return Err(
                "The export chunk does not match the expected file position or size.".into(),
            );
        }
        if let Err(error) = export.file.write_all(chunk) {
            self.pending.remove(&id);
            return Err(error.to_string());
        }
        export.written += chunk.len() as u64;
        export.touched = Instant::now();
        Ok(())
    }

    pub fn finish_file(
        &mut self,
        owner: &str,
        id: u64,
        projects: Option<&mut ProjectFiles>,
    ) -> Result<Option<ProjectFile>, String> {
        let export = self
            .pending
            .get(&id)
            .filter(|export| export.owner == owner)
            .ok_or("The export save is unavailable.")?;
        if export.written != export.expected {
            return Err("The export save is incomplete.".into());
        }
        let export = self
            .pending
            .remove(&id)
            .ok_or("The export save is unavailable.")?;
        export
            .file
            .as_file()
            .sync_all()
            .map_err(|error| error.to_string())?;
        if let Some(ProjectWrite::Existing { expected, .. }) = &export.project {
            if fingerprint(&export.destination)? != *expected {
                return Err(EXTERNAL_CHANGE.into());
            }
        }
        let dest = export.destination.clone();
        export
            .file
            .persist(&dest)
            .map_err(|error| error.to_string())?;
        if let (Some(project_write), Some(projects)) = (export.project, projects) {
            let bytes = std::fs::read(&dest).map_err(|error| error.to_string())?;
            return match project_write {
                ProjectWrite::SaveAs => projects.remember(dest, &bytes).map(Some),
                ProjectWrite::Existing { handle, .. } => {
                    projects.update_handle(&handle, dest, &bytes).map(Some)
                }
            };
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveManifest {
    format: String,
    version: u32,
    project_bytes: usize,
    sha256: String,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn archive_image_changes(elements: &[CanvasElement]) -> Result<Vec<(usize, bool)>, String> {
    let is_data = |source: &str| {
        source
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    };
    let mut changes = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        let CanvasElement::Image(img) = element else {
            continue;
        };
        let valid = if img.src.is_empty() {
            img.asset_id.is_none() && img.proxy_src.is_none()
        } else {
            is_data(&img.src)
        };
        if !valid {
            let label = img.name.as_deref().unwrap_or(&img.id);
            return Err(format!(
                "Embed or relink “{label}” from a local file before saving an editable archive."
            ));
        }
        let remove_proxy = img
            .proxy_src
            .as_deref()
            .is_some_and(|source| !is_data(source));
        // Keep unchanged spreads shared with the editor's snapshot.
        if img.asset_id.is_some() || remove_proxy {
            changes.push((index, remove_proxy));
        }
    }
    Ok(changes)
}

fn apply_archive_image_changes(elements: &mut [CanvasElement], changes: Vec<(usize, bool)>) {
    for (index, remove_proxy) in changes {
        if let CanvasElement::Image(img) = &mut elements[index] {
            img.asset_id = None;
            if remove_proxy {
                img.proxy_src = None;
            }
        }
    }
}

pub fn create_project_archive(source: &ProjectState) -> Result<Vec<u8>, String> {
    let mut output = Cursor::new(Vec::new());
    write_project_archive(source, &mut output)?;
    Ok(output.into_inner())
}

struct ProjectEntryWriter<W> {
    output: W,
    digest: Sha256,
    bytes: u64,
}

impl<W: Write> Write for ProjectEntryWriter<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() as u64 > MAX_FILE_BYTES - self.bytes {
            return Err(std::io::Error::other(
                "The editable archive exceeds the 128 MB file limit.",
            ));
        }
        let written = self.output.write(data)?;
        self.digest.update(&data[..written]);
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.output.flush()
    }
}

/// Apply the same embedded artwork rules to editable projects and book chapters.
pub fn portable_snapshot(source: &ProjectState) -> Result<ProjectState, String> {
    let mut state = source.clone();
    for spread in &mut state.spreads {
        let changes = archive_image_changes(&spread.elements)?;
        if !changes.is_empty() {
            apply_archive_image_changes(&mut spread.elements, changes);
        }
    }
    for master in &mut state.master_spreads {
        let changes = archive_image_changes(&master.elements)?;
        apply_archive_image_changes(&mut master.elements, changes);
    }

    Ok(state)
}

/// Writes a version 1 editable archive to a new, empty seekable destination.
pub fn write_project_archive(
    source: &ProjectState,
    output: impl Write + Seek,
) -> Result<u64, String> {
    let state = portable_snapshot(source)?;
    let mut writer = ZipWriter::new(output);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    writer
        .start_file(ARCHIVE_PROJECT_NAME, options)
        .map_err(|e| e.to_string())?;
    let (project_bytes, sha256) = {
        let entry = ProjectEntryWriter {
            output: &mut writer,
            digest: Sha256::new(),
            bytes: 0,
        };
        let mut buffered = BufWriter::with_capacity(128 * 1024, entry);
        serde_json::to_writer(&mut buffered, &state).map_err(|e| e.to_string())?;
        buffered.flush().map_err(|e| e.to_string())?;
        let entry = buffered.into_parts().0;
        (
            entry.bytes as usize,
            format!("{:x}", entry.digest.finalize()),
        )
    };
    let manifest = ArchiveManifest {
        format: ARCHIVE_FORMAT.to_string(),
        version: 1,
        project_bytes,
        sha256,
    };
    writer
        .start_file(ARCHIVE_MANIFEST_NAME, options)
        .map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut writer, &manifest).map_err(|e| e.to_string())?;
    let length = writer
        .finish()
        .map_err(|e| e.to_string())?
        .seek(SeekFrom::End(0))
        .map_err(|e| e.to_string())?;
    if length > MAX_FILE_BYTES {
        return Err("The editable archive exceeds the 128 MB file limit.".into());
    }
    Ok(length)
}

pub fn read_project_archive(bytes: &[u8]) -> Result<ProjectState, String> {
    read_project_archive_from_reader(Cursor::new(bytes))
}

/// Opens an archive without buffering its compressed contents in memory.
pub fn read_project_archive_from_reader(
    mut reader: impl Read + Seek,
) -> Result<ProjectState, String> {
    let length = reader
        .seek(SeekFrom::End(0))
        .map_err(|error| error.to_string())?;
    if length > MAX_FILE_BYTES {
        return Err("The editable archive exceeds the 128 MB file limit.".into());
    }
    reader.rewind().map_err(|error| error.to_string())?;
    let mut archive = ZipArchive::new(reader)
        .map_err(|_| "The editable project archive is incomplete or invalid.".to_string())?;
    if archive.len() != 2 {
        return Err(
            "The editable project archive must contain a manifest and project file.".into(),
        );
    }
    let mut names = HashSet::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        names.insert(name);
    }
    if !names.contains(ARCHIVE_MANIFEST_NAME) || !names.contains(ARCHIVE_PROJECT_NAME) {
        return Err(
            "The editable project archive must contain a manifest and project file.".into(),
        );
    }

    let manifest_bytes = {
        let f = archive
            .by_name(ARCHIVE_MANIFEST_NAME)
            .map_err(|e| e.to_string())?;
        if f.size() == 0 || f.size() > 4096 {
            return Err(
                "The editable project archive must contain a manifest and project file.".into(),
            );
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.take(4097)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        if buf.len() > 4096 {
            return Err("The editable project archive manifest is invalid.".into());
        }
        buf
    };
    let manifest: ArchiveManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| "The editable project archive manifest is invalid.".to_string())?;
    if manifest.format != ARCHIVE_FORMAT || manifest.version != 1 {
        return Err("Unsupported editable project archive format or version.".into());
    }

    let project_bytes = {
        let f = archive
            .by_name(ARCHIVE_PROJECT_NAME)
            .map_err(|e| e.to_string())?;
        if f.size() == 0 || f.size() > MAX_FILE_BYTES {
            return Err("The editable project archive exceeds the 128 MB limit.".into());
        }
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        if buf.len() as u64 > MAX_FILE_BYTES {
            return Err("The editable project archive exceeds the 128 MB limit.".into());
        }
        buf
    };
    if project_bytes.len() != manifest.project_bytes
        || sha256_hex(&project_bytes) != manifest.sha256
    {
        return Err("The editable project archive failed its checksum. Use an intact copy.".into());
    }
    let json = std::str::from_utf8(&project_bytes)
        .map_err(|_| "The project archive contains invalid UTF-8.".to_string())?;
    parse_project(json, &initial_editorial_state()).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryEntry {
    pub id: String,
    pub title: String,
    pub file_name: Option<String>,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryJournalRecord {
    pub entry: RecoveryEntry,
    pub state: ProjectState,
}

/// Pure-Rust filesystem crash-recovery journal (replaces browser IndexedDB autosave/desktopRecovery).
pub struct RecoveryJournal {
    dir: PathBuf,
}

impl RecoveryJournal {
    pub fn new(dir: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(Self { dir })
    }

    pub fn save_checkpoint(
        &self,
        session_id: &str,
        state: &ProjectState,
        updated_at: u64,
        file_name: Option<String>,
    ) -> Result<(), String> {
        let safe_id: String = session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if safe_id.is_empty() {
            return Err("Invalid recovery session ID.".into());
        }
        let record = RecoveryJournalRecord {
            entry: RecoveryEntry {
                id: safe_id.clone(),
                title: state.settings.title.clone(),
                file_name,
                updated_at,
            },
            state: state.clone(),
        };
        let bytes = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
        persist_file(
            &self.dir.join(format!("{safe_id}.recovery.json")),
            &bytes,
            None,
        )
    }

    pub fn list_checkpoints(&self) -> Result<Vec<RecoveryEntry>, String> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(rec) = serde_json::from_slice::<RecoveryJournalRecord>(&bytes) {
                    out.push(rec.entry);
                }
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        Ok(out)
    }

    pub fn load_checkpoint(&self, session_id: &str) -> Result<RecoveryJournalRecord, String> {
        let safe_id: String = session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let bytes = std::fs::read(self.dir.join(format!("{safe_id}.recovery.json")))
            .map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_image_sources_still_roundtrip_as_strings() {
        use crate::model::types::ImageElement;
        let source = "data:image/png;base64,AA==";
        let image = ImageElement {
            src: source.into(),
            ..Default::default()
        };
        let serialized = serde_json::to_value(&image).unwrap();
        assert_eq!(serialized["src"], source);
        let restored: ImageElement = serde_json::from_value(serialized).unwrap();
        assert_eq!(restored.src.as_ref(), source);
        assert!(std::sync::Arc::ptr_eq(&image.src, &image.clone().src));
    }

    #[test]
    fn failed_streaming_write_preserves_the_saved_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("project.recto");
        persist_file(&path, b"original", None).unwrap();
        let result = persist_file_with(&path, None, |output| {
            output.write_all(b"partial").unwrap();
            Err("Write interrupted".into())
        });
        assert_eq!(result.unwrap_err(), "Write interrupted");
        assert_eq!(std::fs::read(path).unwrap(), b"original");
    }

    #[test]
    fn partial_recovery_write_keeps_last_readable_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let journal = RecoveryJournal::new(dir.path().to_owned()).unwrap();
        let mut state = initial_editorial_state();
        state.settings.title = "Last complete version".into();
        journal.save_checkpoint("draft", &state, 1, None).unwrap();
        let path = dir.path().join("draft.recovery.json");
        let result = persist_file_with(&path, None, |file| {
            file.write_all(br#"{"entry":{"id":"draft"},"state":"#)
                .unwrap();
            file.sync_all().unwrap();
            assert_eq!(
                journal.load_checkpoint("draft").unwrap().entry.updated_at,
                1
            );
            Err("Interrupted".into())
        });
        assert!(result.is_err());
        assert_eq!(
            journal
                .load_checkpoint("draft")
                .unwrap()
                .state
                .settings
                .title,
            state.settings.title
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn roundtrips_project_archive_with_checksum_verification() {
        let mut state = initial_editorial_state();
        state.spreads.iter_mut().for_each(|sp| {
            sp.elements
                .retain(|el| !matches!(el, CanvasElement::Image(_)));
        });
        let zip = create_project_archive(&state).unwrap();
        let loaded = read_project_archive(&zip).unwrap();
        assert_eq!(loaded.settings.title, state.settings.title);
        assert_eq!(loaded.spreads.len(), state.spreads.len());

        let mut corrupted = zip.clone();
        let idx = corrupted.len() / 2;
        corrupted[idx] ^= 0x55;
        assert!(read_project_archive(&corrupted).is_err());
    }

    #[test]
    fn reads_and_persists_with_fingerprint_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.recto");
        persist_file(&path, b"first", None).unwrap();
        let mut files = ProjectFiles::default();
        let handle = files.remember(path.clone(), b"first").unwrap();
        let (_, fp) = files.save_target(&handle.handle).unwrap();
        persist_file(&path, b"second", Some(fp)).unwrap();
        assert!(persist_file(&path, b"third", Some(fp)).is_err());
    }
}
