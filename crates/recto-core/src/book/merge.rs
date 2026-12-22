use super::*;
use crate::model::types::{CharacterStyle, ObjectStyle, ParagraphStyle};

trait Style: Clone + PartialEq {
    fn id(&self) -> &str;
    fn rename(&mut self, id: String);
    fn parent(&self) -> Option<&str> {
        None
    }
    fn reparent(&mut self, _: &HashMap<String, String>) {}
}

macro_rules! inherited_style {
    ($ty:ty) => {
        impl Style for $ty {
            fn id(&self) -> &str {
                &self.id
            }
            fn rename(&mut self, id: String) {
                self.id = id;
            }
            fn parent(&self) -> Option<&str> {
                self.based_on_id.as_deref()
            }
            fn reparent(&mut self, map: &HashMap<String, String>) {
                remap_option(&mut self.based_on_id, map);
            }
        }
    };
}
inherited_style!(ParagraphStyle);
inherited_style!(CharacterStyle);
inherited_style!(ObjectStyle);

// A child with an identical definition can still inherit a different parent.
// Compute the whole affected set before rebinding in source order.
fn merge_styles<S: Style>(
    dest: &mut Vec<S>,
    src: &[S],
    chapter: &str,
    conflicts: &mut Vec<String>,
) -> Result<HashMap<String, String>, String> {
    let existing: HashMap<_, _> = dest.iter().map(|s| (s.id(), s)).collect();
    let mut used: HashSet<_> = existing.keys().map(|id| id.to_string()).collect();
    let mut local = HashSet::new();
    let mut changed = HashSet::new();
    for s in src {
        if !local.insert(s.id()) {
            return Err(format!("Duplicate style {} in {chapter}", s.id()));
        }
        used.insert(s.id().to_owned());
        if existing.get(s.id()).is_some_and(|old| *old != s) {
            changed.insert(s.id());
        }
    }
    loop {
        let before = changed.len();
        for s in src {
            if existing.contains_key(s.id()) && s.parent().is_some_and(|id| changed.contains(id)) {
                changed.insert(s.id());
            }
        }
        if changed.len() == before {
            break;
        }
    }
    let mut map = HashMap::new();
    for s in src.iter().filter(|s| changed.contains(s.id())) {
        let new = unique_id(&mut used, s.id(), chapter).unwrap();
        map.insert(s.id().to_owned(), new);
    }
    // Reuse an earlier import on a second refresh. Resolve parents first,
    // even when the source lists a child before its parent.
    loop {
        let mut reused = false;
        for s in src.iter().filter(|s| changed.contains(s.id())) {
            if existing.contains_key(map[s.id()].as_str()) {
                continue;
            }
            if let Some(old) = dest.iter().find(|old| {
                if local.contains(old.id()) || !old.id().starts_with(&format!("{chapter}-")) {
                    return false;
                }
                let mut candidate = s.clone();
                candidate.rename(old.id().to_owned());
                candidate.reparent(&map);
                *old == &candidate
            }) {
                if map[s.id()] != old.id() {
                    map.insert(s.id().to_owned(), old.id().to_owned());
                    reused = true;
                }
            }
        }
        if !reused {
            break;
        }
    }
    for s in src {
        if let Some(new) = map.get(s.id()) {
            conflicts.push(format!("Style {} imported as {new}", s.id()));
        }
    }
    let additions: Vec<_> = src
        .iter()
        .filter(|s| !existing.contains_key(map.get(s.id()).map_or(s.id(), String::as_str)))
        .cloned()
        .map(|mut s| {
            if let Some(new) = map.get(s.id()) {
                s.rename(new.clone());
            }
            s.reparent(&map);
            s
        })
        .collect();
    dest.extend(additions);
    Ok(map)
}

impl ChapterIds {
    pub(super) fn merge_metadata(
        &mut self,
        dest: &mut ProjectState,
        src: &ProjectState,
        chapter: &str,
        conflicts: &mut Vec<String>,
    ) -> Result<(), String> {
        let mut settings = src.settings.clone();
        settings.title.clone_from(&dest.settings.title);
        if settings != dest.settings
            || src.layers != dest.layers
            || src.master_spreads != dest.master_spreads
        {
            conflicts.push(format!(
                "{chapter} · kept book settings, layers and masters"
            ));
        }
        self.paragraph_styles = merge_styles(
            &mut dest.paragraph_styles,
            &src.paragraph_styles,
            chapter,
            conflicts,
        )?;
        if let Some(styles) = &src.character_styles {
            self.character_styles = merge_styles(
                dest.character_styles.get_or_insert_default(),
                styles,
                chapter,
                conflicts,
            )?;
        }
        if let Some(styles) = &src.object_styles {
            self.object_styles = merge_styles(
                dest.object_styles.get_or_insert_default(),
                styles,
                chapter,
                conflicts,
            )?;
        }
        for font in src.embedded_fonts.iter().flatten() {
            let fonts = dest.embedded_fonts.get_or_insert_default();
            if fonts.contains(font) {
                continue;
            }
            if fonts.iter().any(|f| {
                f.family.eq_ignore_ascii_case(&font.family)
                    || f.file_name.eq_ignore_ascii_case(&font.file_name)
            }) {
                conflicts.push(format!(
                    "Kept book font · {} ({})",
                    font.family, font.file_name
                ));
            } else {
                fonts.push(font.clone());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::FontAsset;

    #[test]
    fn book_metadata_reuses_imports_and_preserves_book_settings_and_fonts() {
        let mut base = ProjectState::default();
        let font = |family: &str, data: &str| FontAsset {
            family: family.into(),
            file_name: format!("{family}.ttf"),
            data: data.into(),
            variations: None,
        };
        base.embedded_fonts = Some(vec![font("Text", "original")]);
        base.paragraph_styles = vec![
            ParagraphStyle {
                id: "child".into(),
                based_on_id: Some("base".into()),
                ..Default::default()
            },
            ParagraphStyle {
                id: "base".into(),
                ..Default::default()
            },
        ];
        let mut incoming = base.clone();
        incoming.settings.width_mm += 10.;
        incoming.paragraph_styles[1].name = "Updated".into();
        incoming.embedded_fonts = Some(vec![font("Text", "different"), font("Title", "new")]);
        for _ in 0..2 {
            let mut ids = ChapterIds::default();
            let mut conflicts = Vec::new();
            ids.merge_metadata(&mut base, &incoming, "c", &mut conflicts)
                .unwrap();
            assert_eq!(base.paragraph_styles.len(), 4);
            assert_eq!(
                base.paragraph_styles[2].based_on_id.as_deref(),
                Some("c-base")
            );
            assert_eq!(ids.paragraph_styles["child"], "c-child");
            assert_ne!(base.settings.width_mm, incoming.settings.width_mm);
            assert!(conflicts.iter().any(|line| line.contains("book font")));
            assert_eq!(
                base.embedded_fonts.as_deref().unwrap(),
                [font("Text", "original"), font("Title", "new")]
            );
        }
    }
}
