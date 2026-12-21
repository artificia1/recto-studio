use super::*;
use crate::canvas::{element_layout_editable, looks_like_svg};
use recto_core::persistence::{fingerprint, Fingerprint};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const FINGERPRINT: &str = "linkedFileSha256";
pub(crate) type Key = (u64, (u64, u64));

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Filter {
    #[default]
    All,
    Embedded,
    External,
    Missing,
    Modified,
}
impl Filter {
    pub(crate) const ALL: [Self; 5] = [
        Self::All,
        Self::Embedded,
        Self::External,
        Self::Missing,
        Self::Modified,
    ];
    pub(crate) fn matches(self, status: Self) -> bool {
        self == Self::All || self == status || (self == Self::External && status != Self::Embedded)
    }
}

#[derive(Clone)]
pub(crate) struct Link {
    pub spread: usize,
    index: usize,
    pub id: String,
    pub name: String,
    pub location: String,
    pub details: String,
    pub status: Filter,
    pub duplicate: bool,
    pub editable: bool,
    pub source: Arc<str>,
}

fn local_path(src: &str) -> PathBuf {
    if let Some(uri) = src.strip_prefix("file://") {
        if let Some(path) =
            recto_core::raster::decode_uri_bytes(uri).and_then(|v| String::from_utf8(v).ok())
        {
            #[cfg(windows)]
            let path = path.trim_start_matches('/');
            return PathBuf::from(path);
        }
    }
    PathBuf::from(src)
}

fn status(img: &ImageElement, path: &Path) -> Filter {
    let Ok(meta) = path.metadata() else {
        return Filter::Missing;
    };
    if !meta.is_file() {
        return Filter::Missing;
    }
    if img.file_size.is_some_and(|size| size != meta.len()) {
        return Filter::Modified;
    }
    if let Some(hash) = img
        .extra
        .get(FINGERPRINT)
        .and_then(|v| serde_json::from_value::<Fingerprint>(v.clone()).ok())
    {
        match fingerprint(path) {
            Err(_) => return Filter::Missing,
            Ok(actual) if actual != hash => return Filter::Modified,
            _ => {}
        }
    }
    Filter::External
}

fn details(img: &ImageElement, path: &Path, status: Filter) -> String {
    let size = img.original_width.zip(img.original_height).or_else(|| {
        let (w, h) = match status {
            Filter::Embedded => {
                let (meta, data) = img.src.split_once(',')?;
                if !meta.contains(";base64") {
                    return None;
                }
                let bytes = recto_layout::fonts::decode_base64(data).ok()?;
                image::ImageReader::new(std::io::Cursor::new(bytes))
                    .with_guessed_format()
                    .ok()?
                    .into_dimensions()
                    .ok()?
            }
            Filter::Missing => return None,
            _ => image::image_dimensions(path).ok()?,
        };
        Some((w as f64, h as f64))
    });
    if let Some((w, h)) =
        size.filter(|(w, h)| *w > 0. && *h > 0. && img.width > 0. && img.height > 0.)
    {
        let (x, y) = (w * 25.4 / img.width, h * 25.4 / img.height);
        let dpi = if img.fit_mode == "fit" {
            x.max(y)
        } else {
            x.min(y)
        };
        format!("{w:.0} × {h:.0} px · {dpi:.0} dpi")
    } else {
        format!("{:.1} × {:.1} mm · DPI unavailable", img.width, img.height)
    }
}

impl StudioSession {
    pub(crate) fn link_key(&self) -> Key {
        (self.document_generation, self.document_revision())
    }

    pub(crate) fn document_links(&self) -> Vec<Link> {
        document_links(&self.state)
    }
}
fn document_links(state: &ProjectState) -> Vec<Link> {
    let mut rows = Vec::new();
    let mut names = HashMap::new();
    for (spread, sp) in state.spreads.iter().enumerate() {
        for (index, el) in sp.elements.iter().enumerate() {
            let CanvasElement::Image(img) = el else {
                continue;
            };
            let embedded = img
                .src
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                || looks_like_svg(img.src.as_bytes());
            let path = if embedded {
                PathBuf::new()
            } else {
                local_path(&img.src)
            };
            let status = if embedded {
                Filter::Embedded
            } else {
                status(img, &path)
            };
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .or_else(|| img.name.clone())
                .unwrap_or_else(|| img.id.clone());
            let page = sp
                .pages
                .iter()
                .find(|p| p.id == img.page_id)
                .map_or(0, |p| p.page_number);
            let key = name.to_lowercase();
            let (first, duplicate) = names.entry(key).or_insert((&img.src, false));
            *duplicate |= **first != img.src;
            rows.push(Link {
                spread,
                index,
                id: img.id.clone(),
                name,
                source: img.src.clone(),
                status,
                duplicate: false,
                location: format!("Sp. {} · p. {page}", spread + 1),
                details: details(img, &path, status),
                editable: element_layout_editable(el, &state.layers),
            });
        }
    }
    for row in &mut rows {
        row.duplicate = names[&row.name.to_lowercase()].1;
    }
    rows
}

#[derive(PartialEq, Eq)]
struct Match {
    spread: usize,
    index: usize,
    id: String,
    path: PathBuf,
    hash: Fingerprint,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Preview {
    key: Key,
    folder: PathBuf,
    matches: Vec<Match>,
    pub ambiguous: Vec<String>,
    pub missing: usize,
    pub locked: usize,
}
impl Preview {
    pub(crate) fn count(&self) -> usize {
        self.matches.len()
    }
    pub(crate) fn paths(&self) -> impl Iterator<Item = &Path> {
        self.matches.iter().map(|m| m.path.as_path())
    }
    pub(crate) fn new(
        key: Key,
        rows: &[Link],
        folder: &Path,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let mut hashes = HashMap::new();
        let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let mut dirs = vec![folder.to_owned()];
        // If a directory cannot be read, we cannot prove a match is unique.
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
                check_cancel(cancel)?;
                let entry = entry.map_err(|e| e.to_string())?;
                let ty = entry.file_type().map_err(|e| e.to_string())?;
                if ty.is_dir() {
                    dirs.push(entry.path());
                }
                if ty.is_file() {
                    if let Some(name) = entry.file_name().to_str() {
                        files
                            .entry(name.to_lowercase())
                            .or_default()
                            .push(entry.path());
                    }
                }
            }
        }
        let mut plan = Self {
            key,
            folder: folder.to_owned(),
            matches: Vec::new(),
            ambiguous: Vec::new(),
            missing: 0,
            locked: 0,
        };
        for row in rows.iter().filter(|row| row.status != Filter::Embedded) {
            check_cancel(cancel)?;
            if row.source.trim().is_empty() {
                plan.missing += 1;
                continue;
            }
            if !row.editable {
                plan.locked += 1;
                continue;
            }
            let candidates = files
                .get(&row.name.to_lowercase())
                .map_or(&[][..], Vec::as_slice);
            if row.duplicate || candidates.len() > 1 {
                plan.ambiguous.push(row.name.clone());
                continue;
            }
            if let [path] = candidates {
                let path = path.canonicalize().map_err(|e| e.to_string())?;
                let hash = if let Some(hash) = hashes.get(&path) {
                    *hash
                } else {
                    let hash = fingerprint(&path)?;
                    hashes.insert(path.clone(), hash);
                    hash
                };
                if path == local_path(&row.source) && row.status == Filter::External {
                    continue;
                }
                plan.matches.push(Match {
                    spread: row.spread,
                    index: row.index,
                    id: row.id.clone(),
                    path,
                    hash,
                });
            } else if row.status == Filter::Missing {
                plan.missing += 1;
            }
        }
        Ok(plan)
    }

    pub(crate) fn prepare(
        self,
        state: &ProjectState,
        cancel: &AtomicBool,
    ) -> Result<Staged, String> {
        check_cancel(cancel)?;
        if Self::new(self.key, &document_links(state), &self.folder, cancel)? != self {
            return Err("Document or folder changed. Preview the links again.".into());
        }
        if self.matches.is_empty() {
            return Err("No unique links to replace.".into());
        }
        // Stage all reads before changing the first frame.
        let mut staged = Vec::new();
        for m in &self.matches {
            check_cancel(cancel)?;
            let image = StudioSession::load_image_source_info(&m.path)?;
            if fingerprint(&m.path)? != m.hash {
                return Err("Replacement changed during relink.".into());
            }
            staged.push(image);
        }
        Ok(Staged {
            plan: self,
            images: staged,
        })
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Relink canceled.".into())
    } else {
        Ok(())
    }
}

pub(crate) struct Staged {
    plan: Preview,
    images: Vec<LoadedImageSource>,
}
impl Staged {
    pub(crate) fn apply(self, session: &mut StudioSession) -> Result<(), String> {
        if session.link_key()!=self.plan.key || !self.plan.matches.iter().all(|m|{
            matches!(session.state.spreads.get(m.spread).and_then(|s|s.elements.get(m.index)),Some(CanvasElement::Image(i)) if i.id==m.id)
        }){return Err("Document changed. Preview links again.".into());}
        for (m, image) in self.plan.matches.iter().zip(self.images) {
            let CanvasElement::Image(img) = &mut session.state.spreads[m.spread].elements[m.index]
            else {
                unreachable!("validated above")
            };
            image.apply(img);
        }
        session.commit_mutation(format!("Relinked {} frames.", self.plan.count()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_links_detect_changes_preview_ambiguity_and_undo_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let target = root.join("replacement");
        let other = target.join("nested");
        std::fs::create_dir_all(&other).unwrap();
        let png = include_bytes!("../../../../public/logo-192.png");
        for file in ["good.png", "gone.png", "changed.png", "other.png"] {
            std::fs::write(root.join(file), png).unwrap();
        }
        for file in ["gone.png", "other.png", "dup.png", "shared.png"] {
            std::fs::write(target.join(file), png).unwrap();
        }
        std::fs::write(other.join("dup.png"), png).unwrap();
        let mut session = StudioSession::default();
        session.state.spreads.truncate(2);
        for sp in &mut session.state.spreads {
            sp.elements.clear();
        }
        session.state.active_spread_index = 0;
        session.place_image_path(&root.join("good.png")).unwrap();
        session.place_image_path(&root.join("gone.png")).unwrap();
        session.place_image_path(&root.join("changed.png")).unwrap();
        session.state.active_spread_index = 1;
        session.place_image_path(&root.join("other.png")).unwrap();
        std::fs::rename(root.join("gone.png"), root.join("renamed.png")).unwrap();
        std::fs::rename(root.join("other.png"), root.join("moved.png")).unwrap();
        let mut modified = png.to_vec();
        modified[50] ^= 1;
        std::fs::write(root.join("changed.png"), modified).unwrap();
        let sp = &mut session.state.spreads[1];
        for path in ["dup.png", "a/shared.png", "b/shared.png", "unmatched.png"] {
            sp.elements.push(
                ImageElement {
                    id: path.into(),
                    page_id: sp.pages[0].id.clone(),
                    src: root.join(path).to_str().unwrap().into(),
                    ..Default::default()
                }
                .into(),
            );
        }
        sp.elements.push(
            ImageElement {
                id: "logo".into(),
                page_id: sp.pages[0].id.clone(),
                src: format!(
                    "data:image/png;base64,{}",
                    recto_layout::fonts::encode_base64(png)
                )
                .into(),
                ..Default::default()
            }
            .into(),
        );
        session.commit_mutation("Fixture");
        let before = session.state.spreads.clone();
        let rows = session.document_links();
        assert_eq!(
            Filter::ALL.map(|filter| rows.iter().filter(|r| filter.matches(r.status)).count()),
            [9, 1, 8, 6, 1]
        );
        assert_eq!(rows[0].status, Filter::External);
        assert!(rows[0].details.contains("192 × 192 px") && rows[0].details.ends_with("dpi"));
        assert_eq!(rows[2].status, Filter::Modified);
        assert_eq!(rows[3].spread, 1);
        assert_eq!(rows.iter().filter(|r| r.duplicate).count(), 2);
        let cancel = AtomicBool::new(false);
        let preview = || Preview::new(session.link_key(), &rows, &target, &cancel).unwrap();
        let plan = preview();
        assert_eq!(
            (plan.count(), plan.ambiguous.len(), plan.missing),
            (2, 3, 1)
        );
        let stale = preview();
        std::fs::write(other.join("gone.png"), png).unwrap();
        assert!(stale.prepare(&session.state, &cancel).is_err());
        assert_eq!(session.state.spreads, before);
        std::fs::rename(other.join("gone.png"), other.join("unused.png")).unwrap();
        plan.prepare(&session.state, &cancel)
            .unwrap()
            .apply(&mut session)
            .unwrap();
        let after = session.state.spreads.clone();
        let updated = session.document_links();
        for (i, row) in updated.iter().enumerate() {
            if i == 1 || i == 3 {
                assert_eq!(Path::new(&*row.source), target.join(&row.name));
            } else {
                assert_eq!(row.source, rows[i].source);
            }
        }
        assert!(session.undo());
        assert_eq!(session.state.spreads, before);
        assert!(session.redo());
        assert_eq!(session.state.spreads, after);
    }
}
