use super::*;
use std::io::Read;
use write_fonts::{read::CollectionRef, FontBuilder};

const MAX_FACE: usize = 64 * 1024 * 1024;
const MAX_BATCH: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct FontBatch {
    faces: Vec<ImportedFont>,
    skipped: Vec<String>,
    decoded: usize,
}

struct ImportedFont {
    asset: FontAsset,
    font: LoadedFont,
}

impl FontBatch {
    // An installed face has an explicit collection index. File imports
    // unpack all the faces, including distinct styles in the same file.
    pub(crate) fn read(files: Vec<(PathBuf, Option<u32>)>) -> Self {
        let mut batch = Self::default();
        for (path, index) in files {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if let Err(error) = batch.read_file(&path, index) {
                batch.skipped.push(format!("{name} · {error}"));
            }
            if batch.decoded > MAX_BATCH {
                break;
            }
        }
        batch
    }

    fn read_file(&mut self, path: &Path, index: Option<u32>) -> Result<(), String> {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(MAX_FACE as u64 + 1).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        if bytes.len() > MAX_FACE {
            return Err("Font files must be 64 MiB or smaller.".into());
        }
        // Inspect the signature. Renamed fonts and extensionless files work.
        if bytes.starts_with(b"wOF2") {
            bytes = wuff::decompress_woff2(&bytes)
                .map_err(|e| format!("Cannot decode WOFF2: {e:?}"))?;
        } else if bytes.starts_with(b"wOFF") {
            bytes = recto_layout::fonts::unpack_woff1_to_sfnt(&bytes)?;
        }
        if !bytes.starts_with(b"ttcf") {
            if index.unwrap_or_default() != 0 {
                return Err("The installed font collection changed. Refresh the list.".into());
            }
            return self.add_face(&stem, bytes);
        }
        let collection =
            CollectionRef::new(&bytes).map_err(|e| format!("Invalid font collection: {e}"))?;
        let range = if let Some(i) = index {
            if i >= collection.len() {
                return Err("The installed face is no longer available.".into());
            }
            i..i + 1
        } else {
            if collection.is_empty() || collection.len() > 256 {
                return Err("Choose individual faces from this collection in Browse fonts.".into());
            }
            0..collection.len()
        };
        for i in range {
            let name = format!("{stem}-{}", i + 1);
            let result =
                standalone_face(&collection, i).and_then(|bytes| self.add_face(&name, bytes));
            if let Err(error) = result {
                self.skipped.push(format!("{name} · {error}"));
            }
            if self.decoded > MAX_BATCH {
                break;
            }
        }
        Ok(())
    }

    fn add_face(&mut self, stem: &str, bytes: Vec<u8>) -> Result<(), String> {
        if bytes.len() > MAX_FACE {
            return Err("Decoded font exceeds 64 MiB.".into());
        }
        self.decoded += bytes.len();
        if self.decoded > MAX_BATCH {
            return Err(
                "Import exceeds 128 MiB of decoded fonts. Import the remaining faces separately."
                    .into(),
            );
        }
        let mut font = LoadedFont::from_bytes(stem.to_string(), bytes, Default::default())?;
        if font.units_per_em == 0 || !(font.has_glyf || font.has_cff || font.has_cff2) {
            return Err("Missing scalable TrueType or OpenType outlines.".into());
        }
        if font.permissions.no_embedding
            || font.permissions.bitmap_only
            || !font.permissions.editable
        {
            return Err("The font does not permit embedding in editable documents.".into());
        }
        let original = font.display_name().unwrap_or_else(|| stem.to_owned());
        let cleaned = original.replace(
            |ch: char| ch.is_control() || matches!(ch, ',' | '"' | '\'' | '\\'),
            " ",
        );
        let name: String = cleaned.trim().chars().take(200).collect();
        font.family = if name.is_empty() {
            "Imported Font".into()
        } else {
            name
        };
        let extension = if font.has_cff || font.has_cff2 {
            "otf"
        } else {
            "ttf"
        };
        let asset = FontAsset {
            family: font.family.clone(),
            file_name: format!("{stem}.{extension}"),
            data: encode_base64(&font.sfnt_bytes).into(),
            variations: None,
        };
        self.faces.push(ImportedFont { asset, font });
        Ok(())
    }
}

// Collection records refer to shared tables using absolute offsets. Build
// a new directory and checksums for each face so every export can use index 0.
fn standalone_face(collection: &CollectionRef<'_>, index: u32) -> Result<Vec<u8>, String> {
    let face = collection
        .get(index)
        .map_err(|e| format!("Invalid face: {e}"))?;
    let tables = face.table_directory().table_records();
    if tables.is_empty() || tables.len() > 4095 {
        return Err("Invalid table count.".into());
    }
    let mut size = 12 + tables.len() * 16;
    let mut builder = FontBuilder::new();
    for record in tables {
        let tag = record.tag();
        let data = face
            .table_data(tag)
            .ok_or_else(|| format!("Missing {tag} table."))?;
        size = size.saturating_add(data.as_bytes().len().next_multiple_of(4));
        if size > MAX_FACE {
            return Err("Collection face exceeds 64 MiB.".into());
        }
        builder.add_raw(tag, data.as_bytes());
    }
    Ok(builder.build())
}

impl StudioSession {
    pub(crate) fn add_document_fonts(&mut self, batch: FontBatch) -> Vec<String> {
        let mut skipped = batch.skipped;
        let mut imported = Vec::new();
        let manager = Arc::new(self.fonts.snapshot());
        for mut face in batch.faces {
            let embedded = self.state.embedded_fonts.get_or_insert_with(Vec::new);
            if let Some(existing) = embedded.iter().find(|a| a.data == face.asset.data) {
                skipped.push(format!("{} · already in this document", existing.family));
                continue;
            }
            let base = face.asset.family.clone();
            let mut suffix = 2;
            while manager.has_exact_family(&face.asset.family)
                || embedded
                    .iter()
                    .any(|a| a.family.eq_ignore_ascii_case(&face.asset.family))
            {
                face.asset.family = format!("{base} ({suffix})");
                suffix += 1;
            }
            let filename = Path::new(&face.asset.file_name);
            let stem = filename
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let extension = filename
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let mut suffix = 2;
            while embedded
                .iter()
                .any(|a| a.file_name.eq_ignore_ascii_case(&face.asset.file_name))
            {
                face.asset.file_name = format!("{stem}-{suffix}.{extension}");
                suffix += 1;
            }
            face.font.family.clone_from(&face.asset.family);
            imported.push(face.asset.family.clone());
            manager.register_loaded_font(face.font);
            embedded.push(face.asset);
        }
        if imported.is_empty() {
            self.status_message = skipped
                .first()
                .cloned()
                .unwrap_or_else(|| "No fonts imported.".into());
        } else {
            self.font_defs = build_egui_font_definitions(
                &self.system_fonts,
                self.state.embedded_fonts.as_deref().unwrap_or_default(),
                &manager,
            );
            self.fonts = manager;
            self.fonts_dirty = true;
            let label = if imported.len() == 1 {
                imported[0].clone()
            } else {
                format!("{} fonts", imported.len())
            };
            self.record_document_change(format!("Imported {label}. Choose under Typeface."));
        }
        skipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A collection's table offsets are relative to the file, not each face.
    fn collection() -> Vec<u8> {
        let faces: [&[u8]; 2] = [
            include_bytes!("../../../recto-export/tests/fixtures/fonts/OpenSans-Regular.ttf"),
            include_bytes!("../../../recto-export/tests/fixtures/fonts/SourceSansPro-Regular.otf"),
        ];
        let mut data = b"ttcf\0\x01\0\0\0\0\0\x02".to_vec();
        data.resize(20, 0);
        for (i, face) in faces.iter().enumerate() {
            data.resize(data.len().next_multiple_of(4), 0);
            let base = data.len();
            data[12 + i * 4..16 + i * 4].copy_from_slice(&(base as u32).to_be_bytes());
            data.extend_from_slice(face);
            for table in 0..u16::from_be_bytes([face[4], face[5]]) {
                let offset = base + 20 + usize::from(table) * 16;
                let field = &mut data[offset..offset + 4];
                let absolute = u32::from_be_bytes(field.try_into().unwrap()) + base as u32;
                field.copy_from_slice(&absolute.to_be_bytes());
            }
        }
        data
    }

    #[test]
    fn mixed_collection_and_bad_files_form_one_undo_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("collection");
        std::fs::write(&path, collection()).unwrap();
        let bad = dir.path().join("broken.woff2");
        std::fs::write(&bad, b"wOF2").unwrap();
        let single = FontBatch::read(vec![(path.clone(), Some(1))]);
        assert_eq!(single.faces.len(), 1, "{:?}", single.skipped);
        assert!(single.faces[0].font.has_cff);
        let mut session = StudioSession::default();
        let batch = FontBatch::read(vec![(bad, None), (path.clone(), None), (path, Some(2))]);
        let skipped = session.add_document_fonts(batch);
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        let assets = session.state.embedded_fonts.clone().unwrap();
        assert_eq!(assets.len(), 2);
        assert!(assets[0].file_name.ends_with(".ttf"));
        assert!(assets[1].file_name.ends_with(".otf"));
        assert!(session.add_document_fonts(single)[0].contains("already"));
        let saved = dir.path().join("mixed.recto");
        session.save_project_path(&saved).unwrap();
        assert!(session.undo());
        assert!(session
            .state
            .embedded_fonts
            .as_deref()
            .unwrap_or_default()
            .is_empty());
        assert!(session.redo());
        assert!(Arc::ptr_eq(
            &assets[0].data,
            &session.state.embedded_fonts.as_ref().unwrap()[0].data
        ));
        session.open_project_path(&saved).unwrap();
        for asset in assets {
            assert!(session.fonts.has_exact_family(&asset.family));
        }
    }

    #[test]
    #[ignore = "requires RECTO_WOFF2 pointing at an embeddable local WOFF2 font"]
    fn woff2_import() {
        let path = PathBuf::from(std::env::var_os("RECTO_WOFF2").unwrap());
        let batch = FontBatch::read(vec![(path, None)]);
        assert_eq!(batch.faces.len(), 1, "{:?}", batch.skipped);
        let face = &batch.faces[0];
        assert!(!face.font.sfnt_bytes.starts_with(b"wOF2"));
        let family = face.asset.family.clone();
        let mut session = StudioSession::default();
        assert!(session.add_document_fonts(batch).is_empty());
        assert!(session.fonts.has_exact_family(&family));
    }
}
