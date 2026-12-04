//! Turning user files into chat attachments.
//!
//! The file type is decided from its content (magic bytes), not its name.
//! Images llama.cpp can decode (PNG, JPEG) are passed through unchanged; other
//! common formats (WebP, GIF, BMP, TIFF) are converted to PNG because
//! llama.cpp's image loader (stb_image) cannot read WebP or TIFF. Text files
//! are decoded with BOM / UTF-8 / legacy-encoding detection so Big5, GBK or
//! Shift-JIS files are not garbled. PDF (text layer) and DOCX text is
//! extracted. Nothing in a file is executed.

use base64::Engine;
use serde::Serialize;
use std::io::Read;
use std::path::Path;

/// Largest file accepted at all.
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Largest plain-text file (before decoding).
pub const MAX_TEXT_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Extracted text beyond this many characters is cut off (and the cut reported).
pub const MAX_TEXT_CHARS: usize = 400_000;
/// Uncompressed limit for the XML inside a DOCX (guards against zip bombs).
const MAX_DOCX_XML_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Image,
    Text,
}

/// What the UI gets back for one file.
#[derive(Debug, Clone, Serialize)]
pub struct Loaded {
    pub name: String,
    pub kind: Kind,
    /// `data:` URL for images, the text itself for text.
    pub data: String,
    /// What was detected, e.g. `webp→png`, `big5`, `pdf`, `docx`, `utf-8`.
    pub source: String,
    /// Text was longer than [`MAX_TEXT_CHARS`] and was cut.
    pub truncated: bool,
}

/// Why a file was not attached. `code` is stable for the UI to translate.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Refused {
    pub name: String,
    pub code: &'static str,
    pub detail: String,
}

fn refuse(name: &str, code: &'static str, detail: impl Into<String>) -> Refused {
    Refused { name: name.to_string(), code, detail: detail.into() }
}

/// Reads and converts one file from disk.
pub fn load_path(path: &Path) -> Result<Loaded, Refused> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    let meta = std::fs::metadata(path).map_err(|e| refuse(&name, "read_failed", e.to_string()))?;
    if !meta.is_file() {
        return Err(refuse(&name, "not_a_file", ""));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(refuse(&name, "too_large", format!("{} bytes", meta.len())));
    }
    let bytes = std::fs::read(path).map_err(|e| refuse(&name, "read_failed", e.to_string()))?;
    load_bytes(&name, &bytes)
}

/// Converts file contents that are already in memory.
pub fn load_bytes(name: &str, bytes: &[u8]) -> Result<Loaded, Refused> {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(refuse(name, "too_large", format!("{} bytes", bytes.len())));
    }
    match sniff(bytes) {
        Sniff::Png => Ok(image_passthrough(name, bytes, "image/png", "png")),
        Sniff::Jpeg => Ok(image_passthrough(name, bytes, "image/jpeg", "jpeg")),
        Sniff::Convert(fmt, label) => image_to_png(name, bytes, fmt, label),
        Sniff::Pdf => pdf_text(name, bytes),
        Sniff::Zip => docx_text(name, bytes),
        Sniff::Other => {
            if bytes.len() as u64 > MAX_TEXT_FILE_BYTES {
                return Err(refuse(name, "too_large", format!("{} bytes", bytes.len())));
            }
            let (text, enc) = decode_text(bytes).ok_or_else(|| refuse(name, "unsupported", "binary content"))?;
            Ok(text_result(name, text, enc.to_string()))
        }
    }
}

enum Sniff {
    Png,
    Jpeg,
    Convert(image::ImageFormat, &'static str),
    Pdf,
    Zip,
    Other,
}

fn sniff(b: &[u8]) -> Sniff {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Sniff::Png
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Sniff::Jpeg
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Sniff::Convert(image::ImageFormat::WebP, "webp")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Sniff::Convert(image::ImageFormat::Gif, "gif")
    } else if b.starts_with(b"BM") && b.len() > 26 {
        Sniff::Convert(image::ImageFormat::Bmp, "bmp")
    } else if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") {
        Sniff::Convert(image::ImageFormat::Tiff, "tiff")
    } else if b.starts_with(b"%PDF-") {
        Sniff::Pdf
    } else if b.starts_with(b"PK\x03\x04") {
        Sniff::Zip
    } else {
        Sniff::Other
    }
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn image_passthrough(name: &str, bytes: &[u8], mime: &str, label: &str) -> Loaded {
    Loaded { name: name.to_string(), kind: Kind::Image, data: data_url(mime, bytes), source: label.into(), truncated: false }
}

fn image_to_png(name: &str, bytes: &[u8], fmt: image::ImageFormat, label: &str) -> Result<Loaded, Refused> {
    let img = image::load_from_memory_with_format(bytes, fmt).map_err(|e| refuse(name, "decode_failed", e.to_string()))?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| refuse(name, "decode_failed", e.to_string()))?;
    Ok(Loaded {
        name: name.to_string(),
        kind: Kind::Image,
        data: data_url("image/png", out.get_ref()),
        source: format!("{label}→png"),
        truncated: false,
    })
}

fn text_result(name: &str, mut text: String, source: String) -> Loaded {
    let mut truncated = false;
    if let Some((cut, _)) = text.char_indices().nth(MAX_TEXT_CHARS) {
        text.truncate(cut);
        truncated = true;
    }
    Loaded { name: name.to_string(), kind: Kind::Text, data: text, source, truncated }
}

/// Decodes bytes as text. Returns `None` for content that is not text.
pub fn decode_text(b: &[u8]) -> Option<(String, &'static str)> {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(b) {
        let (s, _) = enc.decode_without_bom_handling(&b[bom_len..]);
        return Some((s.into_owned(), enc.name()));
    }
    if let Some(enc) = utf16_without_bom(b) {
        let (s, _) = enc.decode_without_bom_handling(b);
        return Some((s.into_owned(), enc.name()));
    }
    if looks_binary(b) {
        return None;
    }
    if let Ok(s) = std::str::from_utf8(b) {
        return Some((s.to_string(), "UTF-8"));
    }
    let mut det = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    det.feed(b, true);
    let enc = det.guess(None, chardetng::Utf8Detection::Deny);
    let (s, _, _) = enc.decode(b);
    Some((s.into_owned(), enc.name()))
}

/// UTF-16 without a BOM: almost every other byte is zero in ASCII-heavy text.
fn utf16_without_bom(b: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let n = b.len().min(4096) & !1;
    if n < 8 {
        return None;
    }
    let (mut even0, mut odd0) = (0, 0);
    for i in (0..n).step_by(2) {
        even0 += (b[i] == 0) as usize;
        odd0 += (b[i + 1] == 0) as usize;
    }
    let pairs = n / 2;
    if odd0 * 10 > pairs * 7 && even0 * 10 < pairs {
        Some(encoding_rs::UTF_16LE)
    } else if even0 * 10 > pairs * 7 && odd0 * 10 < pairs {
        Some(encoding_rs::UTF_16BE)
    } else {
        None
    }
}

fn looks_binary(b: &[u8]) -> bool {
    let head = &b[..b.len().min(8192)];
    if head.contains(&0) {
        return true;
    }
    let ctrl = head.iter().filter(|&&c| c < 0x20 && !matches!(c, b'\n' | b'\r' | b'\t' | 0x0C | 0x1B)).count();
    ctrl * 20 > head.len().max(1)
}

fn pdf_text(name: &str, bytes: &[u8]) -> Result<Loaded, Refused> {
    // pdf-extract panics on some malformed files; a bad PDF must not take the app down.
    let owned = bytes.to_vec();
    let res = std::panic::catch_unwind(move || pdf_extract::extract_text_from_mem(&owned));
    let text = match res {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return Err(refuse(name, "decode_failed", e.to_string())),
        Err(_) => return Err(refuse(name, "decode_failed", "the PDF parser could not read this file")),
    };
    let text = tidy_lines(&text);
    if text.trim().is_empty() {
        return Err(refuse(name, "no_text", "no text layer (scanned PDF?)"));
    }
    Ok(text_result(name, text, "pdf".into()))
}

fn docx_text(name: &str, bytes: &[u8]) -> Result<Loaded, Refused> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| refuse(name, "unsupported", e.to_string()))?;
    let mut xml = String::new();
    {
        let entry = zip.by_name("word/document.xml").map_err(|_| refuse(name, "unsupported", "ZIP archive that is not a Word document"))?;
        entry
            .take(MAX_DOCX_XML_BYTES)
            .read_to_string(&mut xml)
            .map_err(|e| refuse(name, "decode_failed", e.to_string()))?;
    }
    let text = docx_xml_to_text(&xml).map_err(|e| refuse(name, "decode_failed", e))?;
    if text.trim().is_empty() {
        return Err(refuse(name, "no_text", "the document has no text"));
    }
    Ok(text_result(name, text, "docx".into()))
}

/// Paragraphs become lines; tabs and line breaks are kept.
pub fn docx_xml_to_text(xml: &str) -> Result<String, String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) if &*e.local_name().into_inner() == "t" => in_text = true,
            Event::End(e) => match &*e.local_name().into_inner() {
                "t" => in_text = false,
                "p" => out.push('\n'),
                _ => {}
            },
            Event::Empty(e) => match &*e.local_name().into_inner() {
                "tab" => out.push('\t'),
                "br" | "cr" => out.push('\n'),
                _ => {}
            },
            Event::Text(t) if in_text => out.push_str(&t.xml10_content()),
            Event::GeneralRef(r) if in_text => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    out.push(c);
                } else {
                    let ent = format!("&{};", &*r);
                    out.push_str(&quick_xml::escape::unescape(&ent).unwrap_or(std::borrow::Cow::Borrowed("")));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

/// Collapses runs of blank lines that PDF extraction tends to produce.
fn tidy_lines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blanks = 0;
    for line in s.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
        } else {
            blanks = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big5_text_is_decoded() {
        let (bytes, _, _) = encoding_rs::BIG5.encode("繁體中文測試：模型載入與圖片上傳。這是一段比較長的句子，讓編碼偵測有足夠的資料。");
        let l = load_bytes("a.txt", &bytes).unwrap();
        assert_eq!(l.kind, Kind::Text);
        assert!(l.data.starts_with("繁體中文測試"), "{}", l.data);
        assert_eq!(l.source, "Big5");
    }

    #[test]
    fn utf8_and_bom_and_utf16() {
        assert_eq!(load_bytes("a", "héllo 你好".as_bytes()).unwrap().data, "héllo 你好");
        assert_eq!(load_bytes("a", b"\xEF\xBB\xBFabc").unwrap().data, "abc");
        let utf16: Vec<u8> = "hello world, 你好".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let mut with_bom = vec![0xFF, 0xFE];
        with_bom.extend_from_slice(&utf16);
        assert_eq!(load_bytes("a", &with_bom).unwrap().data, "hello world, 你好");
        assert_eq!(load_bytes("a", &utf16).unwrap().data, "hello world, 你好");
    }

    #[test]
    fn binary_is_refused() {
        let r = load_bytes("x.bin", &[0x4D, 0x5A, 0x90, 0x00, 0x03, 0x00, 0x00, 0x00]).unwrap_err();
        assert_eq!(r.code, "unsupported");
    }

    #[test]
    fn webp_becomes_png_and_png_passes_through() {
        let img = image::RgbImage::from_fn(8, 8, |x, _| if x < 4 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 0, 255]) });
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let l = load_bytes("a.png", png.get_ref()).unwrap();
        assert_eq!((l.kind, l.source.as_str()), (Kind::Image, "png"));
        assert!(l.data.starts_with("data:image/png;base64,"));

        let mut webp = std::io::Cursor::new(Vec::new());
        img.write_to(&mut webp, image::ImageFormat::WebP).unwrap();
        let l = load_bytes("a.webp", webp.get_ref()).unwrap();
        assert_eq!(l.source, "webp→png");
        let b64 = l.data.strip_prefix("data:image/png;base64,").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
        let back = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0]);
        assert_eq!(back.get_pixel(7, 0).0, [0, 0, 255]);
    }

    #[test]
    fn docx_xml() {
        let xml = r#"<w:document xmlns:w="x"><w:body><w:p><w:r><w:t>Hello</w:t></w:r><w:r><w:tab/><w:t xml:space="preserve"> A &amp; B</w:t></w:r></w:p><w:p><w:r><w:t>第二段</w:t></w:r></w:p></w:body></w:document>"#;
        assert_eq!(docx_xml_to_text(xml).unwrap(), "Hello\t A & B\n第二段\n");
    }

    #[test]
    fn long_text_is_cut_on_a_char_boundary() {
        let s = "字".repeat(MAX_TEXT_CHARS + 5);
        let l = load_bytes("a.txt", s.as_bytes());
        // 1.2 MB is under MAX_TEXT_FILE_BYTES, so it is read and then cut.
        let l = l.unwrap();
        assert!(l.truncated);
        assert_eq!(l.data.chars().count(), MAX_TEXT_CHARS);
    }
}
