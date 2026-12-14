use std::borrow::Cow;
use std::io::Write;

use flate2::write::ZlibEncoder;
use flate2::Compression;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfVersion {
    V1_4,
    V1_6,
    V1_7,
}

impl PdfVersion {
    pub fn header(self) -> &'static [u8] {
        match self {
            Self::V1_4 => b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n",
            Self::V1_6 => b"%PDF-1.6\n%\xE2\xE3\xCF\xD3\n",
            Self::V1_7 => b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n",
        }
    }
}

pub fn escape_pdf_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        let code = ch as u32;
        if code > 0xFF {
            out.push('?');
            continue;
        }
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

pub fn encode_utf16be_hex(s: &str) -> String {
    let mut out = String::with_capacity(4 + s.len() * 4);
    out.push_str("FEFF");
    for unit in s.encode_utf16() {
        out.push_str(&format!("{unit:04X}"));
    }
    out
}

pub fn deflate_bytes(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    let _ = encoder.write_all(data);
    encoder.finish().unwrap_or_else(|_| data.to_vec())
}

pub struct PdfObjectStore {
    next_id: u32,
    objects: Vec<Option<Vec<u8>>>,
}

impl Default for PdfObjectStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfObjectStore {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            objects: vec![None], // 1-indexed convenience slot 0 unused
        }
    }

    pub fn alloc(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        while self.objects.len() <= id as usize {
            self.objects.push(None);
        }
        id
    }

    pub fn set(&mut self, id: u32, body: Vec<u8>) {
        if self.objects.len() <= id as usize {
            self.objects.resize(id as usize + 1, None);
        }
        self.objects[id as usize] = Some(body);
    }

    pub fn push(&mut self, body: Vec<u8>) -> u32 {
        let id = self.alloc();
        self.set(id, body);
        id
    }

    pub fn push_stream(&mut self, extra_dict: &str, data: &[u8], compress: bool) -> u32 {
        let id = self.alloc();
        let (filter, payload) = if compress {
            ("/Filter /FlateDecode ", Cow::Owned(deflate_bytes(data)))
        } else {
            ("", Cow::Borrowed(data))
        };
        let extra = extra_dict.trim();
        let mut buf = Vec::with_capacity(payload.len() + 128);
        if extra.is_empty() {
            buf.extend_from_slice(
                format!("<< /Length {} {filter}>>\nstream\n", payload.len()).as_bytes(),
            );
        } else {
            buf.extend_from_slice(
                format!("<< /Length {} {filter}{extra} >>\nstream\n", payload.len()).as_bytes(),
            );
        }
        buf.extend_from_slice(&payload);
        buf.extend_from_slice(b"\nendstream");
        self.set(id, buf);
        id
    }

    pub fn serialize(&self, version: PdfVersion, catalog_id: u32, info_id: Option<u32>) -> Vec<u8> {
        let count = self.objects.len();
        // Page and image streams are already built. Reserve for their actual
        // size and leave room for object headers, the xref table and trailer.
        let bodies: usize = self.objects.iter().flatten().map(Vec::len).sum();
        let mut out = Vec::with_capacity(bodies + count * 64 + 192);
        out.extend_from_slice(version.header());

        let mut offsets = vec![0usize; count];
        for (id, slot) in self.objects.iter().enumerate().skip(1) {
            offsets[id] = out.len();
            let body = slot.as_deref().unwrap_or(b"null");
            writeln!(out, "{id} 0 obj").expect("writing to a Vec cannot fail");
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }

        let xref_offset = out.len();
        writeln!(out, "xref\n0 {count}\n0000000000 65535 f ")
            .expect("writing to a Vec cannot fail");
        for off in offsets.iter().skip(1) {
            writeln!(out, "{off:010} 00000 n ").expect("writing to a Vec cannot fail");
        }

        let info_ref = info_id
            .map(|id| format!(" /Info {id} 0 R"))
            .unwrap_or_default();
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {count} /Root {catalog_id} 0 R{info_ref} >>\nstartxref\n{xref_offset}\n%%EOF\n"
            )
            .as_bytes(),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_valid_pdf_xref_and_flate_stream() {
        let mut store = PdfObjectStore::new();
        let pages_id = store.alloc();
        let page_id = store.alloc();
        let contents_id = store.push_stream("", b"0 0 0 1 k 0 0 100 100 re f", true);
        store.set(
            page_id,
            format!(
                "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 200 200] /Contents {contents_id} 0 R >>"
            )
            .into_bytes(),
        );
        store.set(
            pages_id,
            format!("<< /Type /Pages /Kids [{page_id} 0 R] /Count 1 >>").into_bytes(),
        );
        let cat_id = store.push(format!("<< /Type /Catalog /Pages {pages_id} 0 R >>").into_bytes());
        let bytes = store.serialize(PdfVersion::V1_4, cat_id, None);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("xref"));
        assert!(text.contains("/Filter /FlateDecode"));
        assert!(text.ends_with("%%EOF\n"));
    }
}
