use super::*;
use recto_core::model::types::ImageElement;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub enum ImageSource<'a> {
    Embedded(Vec<u8>, &'static str),
    External(&'a str),
    Invalid(&'static str),
}

pub fn image_source(src: &str) -> ImageSource<'_> {
    if src.trim().is_empty() {
        return ImageSource::Invalid("Missing image source");
    }
    if !src
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return ImageSource::External(src);
    }
    match embedded(src) {
        Some((bytes, ext)) => ImageSource::Embedded(bytes, ext),
        None => ImageSource::Invalid("Unreadable or unsupported embedded image"),
    }
}

fn embedded(src: &str) -> Option<(Vec<u8>, &'static str)> {
    let (header, payload) = src.split_once(',')?;
    let bytes = if header.split(';').any(|p| p.eq_ignore_ascii_case("base64")) {
        recto_layout::fonts::decode_base64(payload).ok()?
    } else {
        recto_core::raster::decode_uri_bytes(payload)?
    };
    let ext = match image::guess_format(&bytes) {
        Ok(format) => {
            let ext = match format {
                image::ImageFormat::Png => "png",
                image::ImageFormat::Jpeg => "jpg",
                image::ImageFormat::Gif => "gif",
                image::ImageFormat::WebP => "webp",
                _ => return None,
            };
            // Validate without transcoding or retaining a second copy of the pixels.
            image::ImageReader::with_format(Cursor::new(&bytes), format)
                .decode()
                .ok()?;
            ext
        }
        Err(_) => {
            let xml = roxmltree::Document::parse(std::str::from_utf8(&bytes).ok()?).ok()?;
            if !xml.root_element().has_tag_name("svg") {
                return None;
            }
            "svg"
        }
    };
    Some((bytes, ext))
}

#[derive(Default)]
pub(super) struct Assets {
    paths: HashSet<String>,
    index: usize,
}

impl Assets {
    pub(super) fn xml(&mut self, img: &ImageElement, files: &mut Vec<(String, Vec<u8>)>) -> String {
        let uri = match image_source(&img.src) {
            ImageSource::Embedded(bytes, ext) => {
                let path = format!("Links/{:x}.{ext}", Sha256::digest(&bytes));
                if self.paths.insert(path.clone()) {
                    files.push((path.clone(), bytes));
                }
                path
            }
            ImageSource::External(uri) => escape_xml(uri),
            ImageSource::Invalid(_) => return String::new(),
        };
        self.index += 1;
        let n = self.index;
        format!(
            r#"<Image Self="Image_u{n}"><Link Self="Link_u{n}" LinkResourceURI="{uri}"/></Image>"#
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uppercase_data_png_is_embedded() {
        let png = include_bytes!("../../../../public/logo-192.png");
        let uri = format!(
            "DATA:image/png;base64,{}",
            recto_layout::fonts::encode_base64(png)
        );
        assert!(matches!(image_source(&uri),ImageSource::Embedded(bytes,"png") if bytes==png));
    }

    #[test]
    fn embedded_artwork_recognizes_bytes_without_transcoding() {
        use image::{DynamicImage, ImageFormat};
        for (format, ext) in [
            (ImageFormat::Png, "png"),
            (ImageFormat::Jpeg, "jpg"),
            (ImageFormat::WebP, "webp"),
            (ImageFormat::Gif, "gif"),
        ] {
            let mut bytes = Cursor::new(Vec::new());
            DynamicImage::new_rgb8(2, 2)
                .write_to(&mut bytes, format)
                .unwrap();
            let src = format!(
                "data:application/octet-stream;base64,{}",
                recto_layout::fonts::encode_base64(bytes.get_ref())
            );
            assert_eq!(embedded(&src).unwrap(), (bytes.into_inner(), ext));
        }
        assert_eq!(
            embedded("data:image/svg+xml,%3Csvg%2F%3E").unwrap(),
            (b"<svg/>".to_vec(), "svg")
        );
        assert!(embedded("data:image/svg+xml,%3Csvg").is_none());
    }
}
