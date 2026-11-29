use cap_std::fs::{Dir, OpenOptions};
use recto_core::model::defaults::initial_editorial_state;
use recto_core::model::types::ProjectState;
use recto_core::model::validation::parse_project;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;

pub const MAX_PROJECT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_DATASET_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_EXCHANGE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PROOF_IMAGE_BYTES: usize = 3 * 1024 * 1024;
pub const MAX_PDF_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_BATCH_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_PAGES: usize = 500;
pub const MAX_RECORDS: usize = 100;

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn workspace_parts<'a>(
    path: &'a str,
    extensions: Option<&[&str]>,
) -> Result<Vec<&'a str>, String> {
    let parts: Vec<_> = path.split('/').collect();
    if path.is_empty()
        || path.len() > 1024
        || parts.iter().any(|part| {
            let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || ((base.starts_with("COM") || base.starts_with("LPT"))
                    && base.get(3..).is_some_and(|suffix| {
                        matches!(
                            suffix,
                            "0" | "1"
                                | "2"
                                | "3"
                                | "4"
                                | "5"
                                | "6"
                                | "7"
                                | "8"
                                | "9"
                                | "¹"
                                | "²"
                                | "³"
                        )
                    }));
            part.is_empty()
                || *part == "."
                || *part == ".."
                || part.ends_with(['.', ' '])
                || reserved
                || part
                    .chars()
                    .any(|character| character.is_control() || "\\:<>\"|?*".contains(character))
        })
    {
        return Err(
            "Use a workspace-relative path with forward slashes and ordinary file names.".into(),
        );
    }
    if let Some(exts) = extensions {
        let low = parts.last().copied().unwrap_or("").to_ascii_lowercase();
        if !exts
            .iter()
            .any(|ext| low.ends_with(&ext.to_ascii_lowercase()))
        {
            return Err(format!("Expected a {} file.", exts.join(" or ")));
        }
    }
    Ok(parts)
}

fn check_no_hardlinks(file: &cap_std::fs::File) -> Result<(), String> {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        let meta = file
            .metadata()
            .map_err(|_| "Could not inspect the selected file.")?;
        if meta.nlink() > 1 {
            return Err("Choose a regular workspace file without hard links.".into());
        }
    }
    #[cfg(windows)]
    {
        use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0
            || unsafe { info.assume_init() }.nNumberOfLinks > 1
        {
            return Err("Choose a regular workspace file without hard links.".into());
        }
    }
    Ok(())
}

pub struct LoadedProject {
    pub file: String,
    pub revision: String,
    pub source: ProjectState,
}

pub struct PublishingWorkspace {
    pub root: Dir,
    pub writable: bool,
}

impl PublishingWorkspace {
    pub fn open(dir: &Path, writable: bool) -> Result<Self, String> {
        let root = Dir::open_ambient_dir(dir, cap_std::ambient_authority())
            .map_err(|_| "Choose an existing project directory.".to_string())?;
        Ok(Self { root, writable })
    }

    pub fn assert_writable(&self) -> Result<(), String> {
        if !self.writable {
            return Err(
                "This server is read-only. Start it with --allow-write to save drafts or exports."
                    .into(),
            );
        }
        Ok(())
    }

    pub fn open_dir_chain(&self, parents: &[&str], create_parents: bool) -> Result<Dir, String> {
        let mut directory = self
            .root
            .try_clone()
            .map_err(|_| "The publishing workspace is unavailable.")?;
        for parent in parents {
            match directory.symlink_metadata(parent) {
                Ok(entry) => {
                    if !entry.is_dir() || entry.is_symlink() {
                        return Err("Choose an ordinary workspace folder.".into());
                    }
                }
                Err(_) if create_parents => {
                    directory
                        .create_dir(parent)
                        .map_err(|_| "Could not create the workspace output folder.")?;
                }
                Err(_) => return Err("A selected file or parent folder is missing.".into()),
            }
            directory = directory
                .open_dir(parent)
                .map_err(|_| "Could not open the workspace folder.")?;
        }
        Ok(directory)
    }

    pub fn read_bytes(
        &self,
        rel_path: &str,
        extensions: Option<&[&str]>,
        limit: usize,
    ) -> Result<(Vec<u8>, String), String> {
        let parts = workspace_parts(rel_path, extensions)?;
        let (name, parents) = parts.split_last().ok_or("Choose a file.")?;
        let directory = self.open_dir_chain(parents, false)?;
        let entry = directory
            .symlink_metadata(name)
            .map_err(|_| "The selected file or parent folder is missing.")?;
        if !entry.is_file() || entry.is_symlink() {
            return Err("Choose a regular workspace file.".into());
        }
        let file = directory
            .open(name)
            .map_err(|_| "Could not open the selected file.")?;
        let meta = file
            .metadata()
            .map_err(|_| "Could not inspect the selected file.")?;
        if !meta.is_file() || meta.len() > limit as u64 {
            return Err(
                "The selected file exceeds the supported size or is not a regular file.".into(),
            );
        }
        check_no_hardlinks(&file)?;
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Could not read the selected file.")?;
        if bytes.len() > limit {
            return Err("The selected file exceeds the supported size.".into());
        }
        let hash = sha256_hex(&bytes);
        Ok((bytes, hash))
    }

    pub fn check_output(&self, rel_path: &str, ext: Option<&str>) -> Result<(), String> {
        let exts = ext.map(|e| [e]);
        let parts = workspace_parts(rel_path, exts.as_ref().map(|e| e.as_slice()))?;
        let mut directory = self
            .root
            .try_clone()
            .map_err(|_| "The publishing workspace is unavailable.")?;
        for (i, part) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            match directory.symlink_metadata(part) {
                Ok(entry) => {
                    if last {
                        return Err("The destination already exists. Choose a new path.".into());
                    }
                    if !entry.is_dir() || entry.is_symlink() {
                        return Err("Choose an ordinary workspace folder.".into());
                    }
                    directory = directory
                        .open_dir(part)
                        .map_err(|_| "Could not open the workspace folder.")?;
                }
                Err(_) => {
                    if !last {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    pub fn write_new_file(
        &self,
        rel_path: &str,
        expected_ext: Option<&str>,
        bytes: &[u8],
    ) -> Result<Value, String> {
        self.assert_writable()?;
        self.check_output(rel_path, expected_ext)?;
        let exts = expected_ext.map(|e| [e]);
        let parts = workspace_parts(rel_path, exts.as_ref().map(|e| e.as_slice()))?;
        let (name, parents) = parts.split_last().ok_or("Choose an output file.")?;
        let directory = self.open_dir_chain(parents, true)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        let mut file = directory
            .open_with(name, &opts)
            .map_err(|_| "The destination already exists or could not be created.")?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("Failed writing output: {e}"))?;
        Ok(json!({
            "output": rel_path,
            "bytes": bytes.len(),
            "sha256": sha256_hex(bytes),
        }))
    }

    pub fn write_batch(&self, dir_path: &str, files: &[(&str, Vec<u8>)]) -> Result<Value, String> {
        self.assert_writable()?;
        self.check_output(dir_path, None)?;
        let parts = workspace_parts(dir_path, None)?;
        let (dir_name, parents) = parts.split_last().ok_or("Choose an output folder.")?;
        let parent_dir = self.open_dir_chain(parents, true)?;
        parent_dir
            .create_dir(dir_name)
            .map_err(|_| "Could not create the output directory.")?;
        let target_dir = parent_dir
            .open_dir(dir_name)
            .map_err(|_| "Could not open the output directory.")?;
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        let mut manifest_entries = Vec::with_capacity(files.len());
        for (name, data) in files {
            workspace_parts(name, None)?;
            let mut file = target_dir
                .open_with(name, &opts)
                .map_err(|_| format!("Could not create batch output {name}."))?;
            file.write_all(data)
                .and_then(|_| file.sync_all())
                .map_err(|e| format!("Failed writing {name}: {e}"))?;
            manifest_entries.push(json!({
                "file": format!("{dir_path}/{name}"),
                "bytes": data.len(),
                "sha256": sha256_hex(data),
            }));
        }
        Ok(json!({
            "output": dir_path,
            "files": manifest_entries,
        }))
    }

    pub fn load_project(
        &self,
        rel_path: &str,
        expected_rev: Option<&str>,
    ) -> Result<LoadedProject, String> {
        let (bytes, revision) =
            self.read_bytes(rel_path, Some(&[".recto", ".json"]), MAX_PROJECT_BYTES)?;
        if expected_rev.is_some_and(|exp| exp != revision) {
            return Err("The publication changed. Read it again and repeat the preview.".into());
        }
        let source = validate_project_bytes(&bytes)?;
        Ok(LoadedProject {
            file: rel_path.to_string(),
            revision,
            source,
        })
    }

    pub fn confirm_revision(&self, rel_path: &str, expected: &str) -> Result<(), String> {
        let (_, rev) = self.read_bytes(rel_path, Some(&[".recto", ".json"]), MAX_PROJECT_BYTES)?;
        if rev != expected {
            return Err("The publication changed. Read it again and repeat the preview.".into());
        }
        Ok(())
    }
}

pub fn validate_project_bytes(bytes: &[u8]) -> Result<ProjectState, String> {
    if bytes.len() > MAX_PROJECT_BYTES {
        return Err("The publication exceeds 32 MiB.".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "The publication is not valid UTF-8.")?;
    let source = parse_project(text, &initial_editorial_state()).map_err(|e| e.to_string())?;
    let pages: usize = source.spreads.iter().map(|s| s.pages.len()).sum();
    if pages > MAX_PAGES {
        return Err("This server supports publications up to 500 pages.".into());
    }
    Ok(source)
}

pub fn inspect_workspace(
    root: &Dir,
    path: &str,
    revision: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<Value, String> {
    let parts = workspace_parts(path, Some(&[".recto", ".json"]))?;
    let (name, parents) = parts.split_last().ok_or("Choose a project.")?;
    let mut directory = root
        .try_clone()
        .map_err(|_| "The publishing workspace is unavailable.")?;
    for parent in parents {
        let entry = directory
            .symlink_metadata(parent)
            .map_err(|_| "A selected file or folder is missing.")?;
        if !entry.is_dir() || entry.is_symlink() {
            return Err("Choose an ordinary workspace folder.".into());
        }
        directory = directory
            .open_dir(parent)
            .map_err(|_| "Could not open the workspace folder.")?;
    }
    let entry = directory
        .symlink_metadata(name)
        .map_err(|_| "The selected project is missing.")?;
    if !entry.is_file() || entry.is_symlink() {
        return Err("Choose a regular workspace file.".into());
    }
    let file = directory
        .open(name)
        .map_err(|_| "Could not open the selected project.")?;
    let metadata = file
        .metadata()
        .map_err(|_| "Could not inspect the selected project.")?;
    check_no_hardlinks(&file)?;
    inspect(
        file,
        metadata.is_file(),
        metadata.len(),
        revision,
        offset,
        limit,
    )
}

pub fn inspect(
    file: impl Read,
    is_file: bool,
    length: u64,
    expected: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<Value, String> {
    if !is_file || length > MAX_PROJECT_BYTES as u64 {
        return Err("Choose a regular publication file up to 32 MiB.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_PROJECT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the publication.")?;
    if bytes.len() > MAX_PROJECT_BYTES {
        return Err("The publication exceeds 32 MiB.".into());
    }
    let revision = sha256_hex(&bytes);
    if expected.is_some_and(|value| value != revision) {
        return Err("The publication changed. Read it again.".into());
    }
    let source: Value =
        serde_json::from_slice(&bytes).map_err(|_| "The publication is not valid JSON.")?;
    let spreads = source
        .get("spreads")
        .and_then(Value::as_array)
        .ok_or("The publication has no spread inventory.")?;
    let mut page_count = 0usize;
    let mut element_count = 0usize;
    let mut rows = Vec::new();
    for (index, spread) in spreads.iter().enumerate() {
        let pages = spread
            .get("pages")
            .and_then(Value::as_array)
            .ok_or("A spread has invalid pages.")?;
        let elements = spread
            .get("elements")
            .and_then(Value::as_array)
            .ok_or("A spread has invalid elements.")?;
        page_count = page_count
            .checked_add(pages.len())
            .ok_or("Too many pages.")?;
        element_count = element_count
            .checked_add(elements.len())
            .ok_or("Too many elements.")?;
        if page_count > 500 || spreads.len() > 500 {
            return Err("Inspection supports up to 500 spreads and pages.".into());
        }
        if index >= offset && rows.len() < limit {
            let pages: Vec<_> = pages
                .iter()
                .map(|page| json!({ "id": page["id"].as_str(), "number": page["pageNumber"].as_u64() }))
                .collect();
            rows.push(json!({ "id": spread["id"].as_str(), "number": index + 1, "pages": pages, "elementCount": elements.len() }));
        }
    }
    Ok(json!({
        "revision": revision, "title": source["settings"]["title"].as_str(),
        "pageCount": page_count, "spreadCount": spreads.len(), "elementCount": element_count, "spreads": rows,
        "nextOffset": (offset + rows.len() < spreads.len()).then_some(offset + rows.len()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escapes_and_windows_devices() {
        for input in [
            "../a.recto",
            "/a.recto",
            "a\\b.recto",
            "CON.recto",
            "COM¹.recto",
            "x/../a.recto",
        ] {
            assert!(
                workspace_parts(input, Some(&[".recto"])).is_err(),
                "{input}"
            );
        }
        assert_eq!(
            workspace_parts("book/chapter.recto", Some(&[".recto"])).unwrap(),
            ["book", "chapter.recto"]
        );
    }
}
