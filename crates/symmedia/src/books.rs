//! Books and audiobooks (Stufe 2, R27, R28): what a file says about itself.
//!
//! E-books are EPUB (metadata from the package document, chapters from the navigation document
//! or the NCX) or PDF (title and author from its info dictionary, when it names them). Audiobooks
//! are audio files whose tags and chapter marks come from ffprobe. A Calibre `metadata.opf`
//! beside the file wins over the file itself; the folder names (`Author/Title/…`) fill what is
//! still missing. Nothing here touches the network.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use quick_xml::events::Event;
use serde::{Deserialize, Serialize};

use crate::probe::Probe;

pub const EBOOK_EXTENSIONS: &[&str] = &["epub", "pdf"];
pub const AUDIO_EXTENSIONS: &[&str] = &["m4b", "m4a", "mp3", "aac", "ogg", "oga", "opus", "flac"];

/// Package documents, navigation and container files are small; a larger one is not read.
pub(crate) const MAX_XML: u64 = 4 * 1024 * 1024;

pub use symmedia_domain::books::BookFormat as Format;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub title: String,
    /// E-book: path inside the archive, with `#fragment` when the chapter starts mid-document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    /// Audiobook: start in seconds within the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
    /// E-book: depth in the book's contents, 0 for the top (part, chapter of a flat book).
    #[serde(default, skip_serializing_if = "is_top")]
    pub level: u8,
}

pub(crate) fn is_top(level: &u8) -> bool {
    *level == 0
}

/// Stored as JSON in `media_file.book`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BookMeta {
    pub format: Format,
    pub title: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    /// Primary language subtag as the file says it (`de`, `en`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// ISBN-13 (ISBN-10 converted) when the file names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isbn: Option<String>,
    #[serde(default)]
    pub chapters: Vec<Chapter>,
    /// Encrypted content (Adobe, Readium LCP, Apple): never opened, shown as such.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drm: bool,
    /// Order inside a multi-file audiobook: disc * 1000 + track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<u32>,
    /// Where title and authors came from: `embedded`, `calibre` or `folder`.
    pub source: String,
}

impl BookMeta {
    fn new(format: Format) -> Self {
        Self {
            format,
            title: None,
            authors: Vec::new(),
            language: None,
            isbn: None,
            chapters: Vec::new(),
            drm: false,
            track: None,
            source: "embedded".into(),
        }
    }
}

pub fn is_ebook(rel_path: &str) -> bool {
    has_extension(rel_path, EBOOK_EXTENSIONS)
}

pub fn has_extension(rel_path: &str, extensions: &[&str]) -> bool {
    Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.contains(&e.to_ascii_lowercase().as_str()))
}

/// Reads an e-book: `(container, meta)`. An EPUB that cannot be read is an error; the scan keeps
/// it as a failed probe and retries on the next scan.
pub fn read_ebook(root: &Path, rel_path: &str) -> Result<(String, BookMeta), String> {
    let path = root.join(rel_path);
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut meta = if ext == "epub" {
        read_epub(&path)?
    } else {
        let mut head = [0u8; 5];
        std::fs::File::open(&path)
            .and_then(|mut f| f.read_exact(&mut head))
            .map_err(|e| format!("cannot read: {e}"))?;
        if &head != b"%PDF-" {
            return Err("not a PDF file".into());
        }
        let mut meta = BookMeta::new(Format::Ebook);
        if let Some((title, authors)) = pdf_info(&path) {
            meta.title = title;
            meta.authors = authors;
        }
        meta
    };
    complete(&mut meta, root, rel_path);
    Ok((ext, meta))
}

// ---------------------------------------------------------------------------------------------
// PDF info dictionary

/// Last bytes read for the trailer: the cross-reference and `/Info` sit at the end, and an
/// incremental update appends its own trailer there.
const PDF_TAIL: u64 = 1 << 20;
/// First bytes read for the info object: Word and LaTeX write it near the start.
const PDF_HEAD: u64 = 4 << 20;
/// An info dictionary is a few hundred bytes; a larger object is not read.
const PDF_MAX_DICT: usize = 64 * 1024;

/// `/Title` and `/Author` of a PDF's info dictionary, cleaned. `None` when the file has no info
/// dictionary at all.
///
/// shortcut: only a classic trailer's `/Info N 0 R` is followed, within the last [`PDF_TAIL`]
/// bytes, and the object is only looked for in the first [`PDF_HEAD`] and last [`PDF_TAIL`]
/// bytes; a dictionary behind an xref stream or further inside is missed, and the Calibre sidecar
/// or the file name decides.
fn pdf_info(path: &Path) -> Option<(Option<String>, Vec<String>)> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let tail_start = len.saturating_sub(PDF_TAIL);
    let tail = read_span(&mut file, tail_start, len - tail_start)?;
    // An incremental update appends its trailer: the last `/Info` wins.
    let at = rfind_from(&tail, b"/Info")? + b"/Info".len();
    let number = pdf_reference(&tail[at..])?;
    let dict = pdf_object(&mut file, &tail, &number, len)?;
    let title = pdf_entry(&dict, "Title").as_deref().and_then(pdf_title);
    let authors = pdf_entry(&dict, "Author")
        .as_deref()
        .and_then(pdf_author)
        .unwrap_or_default();
    Some((title, authors))
}

/// `len` bytes of the file at `from`.
fn read_span(file: &mut std::fs::File, from: u64, len: u64) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; usize::try_from(len).ok()?];
    file.seek(SeekFrom::Start(from)).ok()?;
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn find_from(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    (haystack.len() >= needle.len() && !needle.is_empty())
        .then(|| haystack.windows(needle.len()).position(|w| w == needle))
        .flatten()
}

fn rfind_from(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    (haystack.len() >= needle.len() && !needle.is_empty())
        .then(|| haystack.windows(needle.len()).rposition(|w| w == needle))
        .flatten()
}

fn skip_space(bytes: &[u8]) -> &[u8] {
    let at = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    &bytes[at..]
}

/// The object number after `/Info`: `N` of `N 0 R`.
fn pdf_reference(bytes: &[u8]) -> Option<String> {
    let rest = skip_space(bytes);
    let end = rest.iter().position(|b| !b.is_ascii_digit())?;
    let number = std::str::from_utf8(&rest[..end]).ok()?;
    (!number.is_empty()).then(|| number.to_owned())
}

/// The bytes of the object `N 0 obj …`, from the head or the tail window of the file.
fn pdf_object(file: &mut std::fs::File, tail: &[u8], number: &str, len: u64) -> Option<Vec<u8>> {
    let start = format!("{number} 0 obj");
    let head = read_span(file, 0, len.min(PDF_HEAD)).unwrap_or_default();
    // An object written twice (an incremental update) is the later one; the tail is later.
    let (window, at) = match rfind_from(tail, start.as_bytes()) {
        Some(at) => (tail, at),
        None => (head.as_slice(), rfind_from(&head, start.as_bytes())?),
    };
    let body = &window[at..];
    let end = find_from(body, b"endobj")
        .unwrap_or(body.len())
        .min(PDF_MAX_DICT);
    Some(body[..end].to_vec())
}

/// The text value of `key` in a PDF dictionary: a literal `(…)` or a hex `<…>` string. Names,
/// numbers and references are no text and leave `None`.
fn pdf_entry(dict: &[u8], key: &str) -> Option<String> {
    let mut needle = vec![b'/'];
    needle.extend_from_slice(key.as_bytes());
    let mut from = 0;
    while let Some(offset) = find_from(&dict[from..], &needle) {
        let at = from + offset;
        from = at + needle.len();
        // `/Title` must end here: `/TitleFoo` is another key.
        if dict.get(from).is_some_and(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let value = skip_space(&dict[from..]);
        let &first = value.first()?;
        let bytes = match first {
            b'(' => pdf_literal(&value[1..]),
            b'<' if value.get(1) != Some(&b'<') => pdf_hex(&value[1..]),
            _ => None,
        };
        if let Some(bytes) = bytes {
            return Some(pdf_text(&bytes));
        }
    }
    None
}

/// A literal string after its `(`: escapes, octal codes, line continuations and balanced
/// parentheses.
fn pdf_literal(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut depth = 1usize;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        i += 1;
        match byte {
            b'\\' => {
                let escape = *bytes.get(i)?;
                i += 1;
                match escape {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'0'..=b'7' => {
                        let mut value = u16::from(escape - b'0');
                        for _ in 0..2 {
                            match bytes.get(i) {
                                Some(d @ b'0'..=b'7') => {
                                    value = value * 8 + u16::from(d - b'0');
                                    i += 1;
                                }
                                _ => break,
                            }
                        }
                        out.push(value as u8);
                    }
                    // An escaped end of line continues the string.
                    b'\r' => {
                        if bytes.get(i) == Some(&b'\n') {
                            i += 1;
                        }
                    }
                    b'\n' => {}
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(byte);
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(out);
                }
                out.push(byte);
            }
            // An unescaped end of line is one newline, whatever the file uses.
            b'\r' => {
                if bytes.get(i) == Some(&b'\n') {
                    i += 1;
                }
                out.push(b'\n');
            }
            other => out.push(other),
        }
    }
    None
}

/// A hex string after its `<`: pairs of digits, an odd last digit counts as `d0`.
fn pdf_hex(bytes: &[u8]) -> Option<Vec<u8>> {
    let end = bytes.iter().position(|b| *b == b'>')?;
    let digits: Vec<u8> = bytes[..end]
        .iter()
        .copied()
        .filter(u8::is_ascii_hexdigit)
        .collect();
    let mut out = Vec::with_capacity(digits.len() / 2 + 1);
    for pair in digits.chunks(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = pair.get(1).map_or(Some(0), |b| (*b as char).to_digit(16))?;
        out.push((high * 16 + low) as u8);
    }
    Some(out)
}

/// A PDF string as text: UTF-16BE with a byte order mark (Word writes it), else
/// PDFDocEncoding, which is Latin-1 for everything a title or a name holds.
fn pdf_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|c| u16::from_be_bytes([c[0], c.get(1).copied().unwrap_or(0)]))
            .collect();
        return String::from_utf16_lossy(&units).trim().to_owned();
    }
    bytes
        .iter()
        .map(|b| *b as char)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// File name endings a title field often holds instead of a title.
const DOC_EXTENSIONS: &[&str] = &[
    "doc", "docx", "pdf", "indd", "rtf", "odt", "txt", "tex", "qxd", "psd", "ppt", "pptx", "xls",
    "xlsx",
];

/// A title the PDF named: trimmed, without Word's `Microsoft Word - ` prefix, and not a file
/// name or a placeholder.
fn pdf_title(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let (title, word) = match raw.strip_prefix("Microsoft Word - ") {
        Some(rest) => (rest.trim(), true),
        None => (raw, false),
    };
    let lower = title.to_lowercase();
    let filename = DOC_EXTENSIONS
        .iter()
        .any(|ext| lower.ends_with(&format!(".{ext}")));
    let placeholder = matches!(
        lower.as_str(),
        "untitled" | "unbenannt" | "unbekannt" | "importiert" | "dokument" | "document"
    ) || (word
        && (lower.starts_with("dokument") || lower.starts_with("document")));
    (!title.is_empty() && !filename && !placeholder).then(|| title.to_owned())
}

/// The author names a PDF named. A single token (`Stan`, the Word user account) is no name.
fn pdf_author(raw: &str) -> Option<Vec<String>> {
    let raw = raw.trim();
    let person = raw.contains(',') || raw.split_whitespace().count() >= 2;
    person
        .then(|| split_names(raw))
        .filter(|names| !names.is_empty())
}

/// Book meta of an audio file from its probe.
pub fn from_audio(probe: &Probe, root: &Path, rel_path: &str) -> BookMeta {
    let tag = |k: &str| probe.tags.get(k).cloned();
    let mut meta = BookMeta::new(Format::Audiobook);
    // A multi-file audiobook names the book in `album` and the part in `title`.
    meta.title = tag("album").or_else(|| tag("title"));
    meta.authors = tag("album_artist")
        .or_else(|| tag("artist"))
        .map(|a| split_names(&a))
        .unwrap_or_default();
    meta.language = tag("language").and_then(|l| language(&l));
    let number = |k: &str| -> Option<u32> {
        tag(k)?
            .split('/')
            .next()?
            .trim()
            .parse()
            .ok()
            .filter(|n| *n < 1000)
    };
    meta.track = number("track").map(|t| number("disc").unwrap_or(0) * 1000 + t);
    meta.chapters = probe
        .chapters
        .iter()
        .enumerate()
        .map(|(i, c)| Chapter {
            title: c.title.clone().unwrap_or_else(|| format!("{}", i + 1)),
            href: None,
            start: Some(c.start),
            level: 0,
        })
        .collect();
    complete(&mut meta, root, rel_path);
    meta
}

/// Calibre sidecar first, then the folder names for what is still missing.
fn complete(meta: &mut BookMeta, root: &Path, rel_path: &str) {
    let dir = root.join(rel_path);
    let dir = dir.parent().unwrap_or(root);
    if let Some(calibre) = std::fs::read(dir.join("metadata.opf"))
        .ok()
        .and_then(|b| parse_package(&b).ok())
    {
        if calibre.title.is_some() {
            meta.title = calibre.title;
            meta.source = "calibre".into();
        }
        if !calibre.authors.is_empty() {
            meta.authors = calibre.authors;
        }
        meta.isbn = calibre.isbn.or(meta.isbn.take());
        meta.language = calibre.language.or(meta.language.take());
    }
    let parts: Vec<&str> = rel_path.split('/').collect();
    let file_stem = Path::new(parts[parts.len() - 1])
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    // `Author/Title/file` names the book; a folder the server made up for what it did not know
    // (`Importiert/`) names nothing, so the file names itself, maybe as `Author - Title`.
    let folder = (parts.len() >= 2)
        .then(|| parts[parts.len() - 2])
        .filter(|folder| !is_placeholder_folder(folder));
    if meta.title.is_none() {
        meta.source = "folder".into();
        if let Some(folder) = folder {
            meta.title = Some(clean_folder(folder));
        } else if let Some((author, title)) = file_stem.split_once(" - ") {
            meta.title = Some(title.trim().to_owned());
            if meta.authors.is_empty() {
                meta.authors = split_names(author);
            }
        } else {
            meta.title = Some(file_stem.to_owned());
        }
    }
    if meta.authors.is_empty() && parts.len() >= 3 && !is_placeholder_folder(parts[0]) {
        meta.authors = split_names(parts[0]);
    }
}

/// Folder names this server creates for files whose data it does not know; they are shared by
/// many files and never name a book or an author.
pub(crate) const PLACEHOLDER_FOLDERS: &[&str] = &["Importiert", "Unbekannt"];

pub(crate) fn is_placeholder_folder(name: &str) -> bool {
    PLACEHOLDER_FOLDERS
        .iter()
        .any(|p| p.eq_ignore_ascii_case(name.trim()))
}

/// The book a file's folder names (`Author/Title/part.mp3`), for multi-file audiobooks whose
/// parts carry their own titles.
pub fn folder_title(rel_path: &str) -> Option<String> {
    let parts: Vec<&str> = rel_path.split('/').collect();
    (parts.len() >= 2).then(|| clean_folder(parts[parts.len() - 2]))
}

/// `01 - Title` and `Title (2008)` as folder names: number and year are not part of the title.
fn clean_folder(name: &str) -> String {
    let name = name.trim();
    let name = match name.split_once(" - ") {
        Some((n, rest)) if n.chars().all(|c| c.is_ascii_digit()) => rest,
        _ => name,
    };
    // ` (1901)` is a year, ` (123)` the id Calibre appends to every book folder.
    let name = match name.rsplit_once(" (") {
        Some((rest, id)) => match id.strip_suffix(')') {
            Some(digits) if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) => {
                rest
            }
            _ => name,
        },
        _ => name,
    };
    name.trim().to_owned()
}

/// `A & B`, `A; B`, `A, B` (but not `Kafka, Franz`) as separate names.
fn split_names(value: &str) -> Vec<String> {
    let parts: Vec<String> = value
        .split([';', '&', '/'])
        .flat_map(|p| p.split(" und ").flat_map(|q| q.split(" and ")))
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect();
    parts
}

fn language(value: &str) -> Option<String> {
    let primary = value.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    (!primary.is_empty() && primary.len() <= 3 && primary.bytes().all(|b| b.is_ascii_lowercase()))
        .then_some(primary)
}

// ---------------------------------------------------------------------------------------------
// EPUB

fn read_entry(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    let mut entry = match archive.by_name(name) {
        Ok(e) => e,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(format!("EPUB entry {name}: {e}")),
    };
    if entry.size() > MAX_XML {
        return Err(format!("EPUB entry {name} is too large"));
    }
    let mut buf = Vec::new();
    entry
        .read_to_end(&mut buf)
        .map_err(|e| format!("EPUB entry {name}: {e}"))?;
    Ok(Some(buf))
}

/// Joins an href relative to the document at `base` (a path inside the archive). `..` that
/// leaves the archive gives `None`.
pub fn resolve(base: &str, href: &str) -> Option<String> {
    let (path, fragment) = match href.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (href, None),
    };
    if path.contains("://") || path.starts_with('/') {
        return None;
    }
    // `#part` alone points into the document itself (some navigation documents carry chapters).
    if path.is_empty() {
        return Some(match fragment {
            Some(f) if !f.is_empty() => format!("{base}#{f}"),
            _ => base.to_owned(),
        });
    }
    let mut parts: Vec<String> = base
        .rsplit_once('/')
        .map(|(dir, _)| dir.split('/').map(str::to_owned).collect())
        .unwrap_or_default();
    for seg in percent_decode(path).split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s.to_owned()),
        }
    }
    let joined = parts.join("/");
    Some(match fragment {
        Some(f) if !f.is_empty() => format!("{joined}#{f}"),
        _ => joined,
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One document of the reading order with the size reading needs for its progress share.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SpineDoc {
    /// Archive path of the document.
    pub path: String,
    /// Uncompressed size of the document; 0 when the archive cannot say.
    pub size: u64,
}

/// The structure of an EPUB that reading needs: reading order and table of contents.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Epub {
    pub package: PackageMeta,
    /// The documents in reading order (linear items only).
    pub spine: Vec<SpineDoc>,
    pub toc: Vec<Chapter>,
    pub drm: bool,
}

pub fn open_epub(path: &Path) -> Result<Epub, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("cannot read: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("not an EPUB: {e}"))?;
    let container = read_entry(&mut archive, "META-INF/container.xml")?
        .ok_or("not an EPUB: META-INF/container.xml is missing")?;
    let container = tree(&container)?;
    let opf_path = container
        .find_all("rootfile")
        .into_iter()
        .find_map(|r| r.attr("full-path"))
        .ok_or("EPUB container names no package document")?
        .to_owned();
    let opf = read_entry(&mut archive, &opf_path)?
        .ok_or_else(|| format!("EPUB package document {opf_path} is missing"))?;
    let doc = tree(&opf)?;
    let package = package_meta(&doc);
    let mut manifest = BTreeMap::new();
    let mut nav = None;
    for item in doc.find_all("item") {
        let (Some(id), Some(href)) = (item.attr("id"), item.attr("href")) else {
            continue;
        };
        let Some(full) = resolve(&opf_path, href) else {
            continue;
        };
        if item
            .attr("properties")
            .is_some_and(|p| p.split_whitespace().any(|x| x == "nav"))
        {
            nav = Some(full.clone());
        }
        manifest.insert(
            id.to_owned(),
            (full, item.attr("media-type").unwrap_or_default().to_owned()),
        );
    }
    let spine_el = doc.find_all("spine").into_iter().next();
    let spine_paths: Vec<String> = spine_el
        .map(|s| {
            s.find_all("itemref")
                .into_iter()
                .filter(|r| r.attr("linear") != Some("no"))
                .filter_map(|r| manifest.get(r.attr("idref")?).map(|(p, _)| p.clone()))
                .collect()
        })
        .unwrap_or_default();
    // Reading shares progress by text amount, not by chapter count: the uncompressed size of
    // each document is what the device weighs its chapters with.
    let spine: Vec<SpineDoc> = spine_paths
        .into_iter()
        .map(|path| {
            let size = archive.by_name(&path).map(|e| e.size()).unwrap_or(0);
            SpineDoc { path, size }
        })
        .collect();
    let ncx = spine_el
        .and_then(|s| s.attr("toc"))
        .and_then(|id| manifest.get(id))
        .map(|(p, _)| p.clone())
        .or_else(|| {
            manifest
                .values()
                .find(|(_, t)| t == "application/x-dtbncx+xml")
                .map(|(p, _)| p.clone())
        });
    // The table of contents is optional: one that is too large (a Bible with an entry per
    // verse) or broken leaves the book without chapters instead of making it unreadable.
    let mut toc = Vec::new();
    if let Some(nav) = &nav
        && let Ok(Some(bytes)) = read_entry(&mut archive, nav)
        && let Ok(doc) = tree(&bytes)
    {
        toc = nav_toc(&doc, nav);
    }
    if toc.is_empty()
        && let Some(ncx) = &ncx
        && let Ok(Some(bytes)) = read_entry(&mut archive, ncx)
        && let Ok(doc) = tree(&bytes)
    {
        toc = ncx_toc(&doc, ncx);
    }
    let drm = match read_entry(&mut archive, "META-INF/encryption.xml")? {
        Some(bytes) => encrypted_content(&tree(&bytes)?),
        None => false,
    } || archive.by_name("META-INF/rights.xml").is_ok()
        || archive.by_name("META-INF/license.lcpl").is_ok()
        || archive.by_name("META-INF/sinf.xml").is_ok();
    Ok(Epub {
        package,
        spine,
        toc,
        drm,
    })
}

fn read_epub(path: &Path) -> Result<BookMeta, String> {
    let epub = open_epub(path)?;
    let mut meta = BookMeta::new(Format::Ebook);
    meta.title = epub.package.title;
    meta.authors = epub.package.authors;
    meta.language = epub.package.language;
    meta.isbn = epub.package.isbn;
    meta.chapters = epub.toc;
    meta.drm = epub.drm;
    Ok(meta)
}

/// Font obfuscation (IDPF, Adobe) also lives in `encryption.xml` but leaves the text readable.
fn encrypted_content(doc: &Node) -> bool {
    const FONT_OBFUSCATION: [&str; 2] = [
        "http://www.idpf.org/2008/embedding",
        "http://ns.adobe.com/pdf/enc#RC",
    ];
    doc.find_all("EncryptedData").into_iter().any(|d| {
        d.find_all("EncryptionMethod")
            .into_iter()
            .filter_map(|m| m.attr("Algorithm"))
            .any(|a| !FONT_OBFUSCATION.contains(&a))
    })
}

/// Title, authors, language and ISBN of an OPF package document (EPUB or Calibre sidecar).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PackageMeta {
    pub title: Option<String>,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub isbn: Option<String>,
}

pub fn parse_package(bytes: &[u8]) -> Result<PackageMeta, String> {
    Ok(package_meta(&tree(bytes)?))
}

fn package_meta(doc: &Node) -> PackageMeta {
    let Some(metadata) = doc.find_all("metadata").into_iter().next() else {
        return PackageMeta::default();
    };
    // EPUB 3 refines roles in `meta`; EPUB 2 and Calibre use `opf:role` on the creator.
    let mut roles: BTreeMap<String, String> = BTreeMap::new();
    for m in metadata.find_all("meta") {
        if m.attr("property") == Some("role")
            && let Some(target) = m.attr("refines")
        {
            roles.insert(target.trim_start_matches('#').to_owned(), m.text());
        }
    }
    let authors = metadata
        .find_all("creator")
        .into_iter()
        .filter(|c| {
            let role = c
                .attr("role")
                .map(str::to_owned)
                .or_else(|| c.attr("id").and_then(|id| roles.get(id).cloned()));
            role.is_none_or(|r| r == "aut")
        })
        .map(|c| c.text())
        .filter(|n| !n.is_empty())
        .collect();
    let title = metadata
        .find_all("title")
        .into_iter()
        .map(|t| t.text())
        .find(|t| !t.is_empty());
    let language = metadata
        .find_all("language")
        .into_iter()
        .find_map(|l| language(&l.text()));
    let isbn = metadata.find_all("identifier").into_iter().find_map(|i| {
        let scheme_isbn = i
            .attr("scheme")
            .is_some_and(|s| s.eq_ignore_ascii_case("isbn"));
        let text = i.text();
        let value = text
            .strip_prefix("urn:isbn:")
            .or_else(|| text.strip_prefix("isbn:"))
            .map(str::to_owned)
            .or_else(|| scheme_isbn.then(|| text.clone()))?;
        isbn13(&value)
    });
    PackageMeta {
        title,
        authors,
        language,
        isbn,
    }
}

/// A valid ISBN-10 or ISBN-13 as ISBN-13 digits; anything else is `None`.
pub fn isbn13(value: &str) -> Option<String> {
    let chars: Vec<char> = value
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x')
        .collect();
    match chars.len() {
        13 if chars.iter().all(char::is_ascii_digit) => {
            let digits: Vec<u32> = chars.iter().filter_map(|c| c.to_digit(10)).collect();
            let sum: u32 = digits
                .iter()
                .enumerate()
                .map(|(i, d)| if i % 2 == 0 { *d } else { d * 3 })
                .sum();
            sum.is_multiple_of(10).then(|| chars.iter().collect())
        }
        10 => {
            let mut sum = 0;
            for (i, c) in chars.iter().enumerate() {
                let d = match (i, c) {
                    (9, 'X' | 'x') => 10,
                    (_, c) => c.to_digit(10)?,
                };
                sum += d * (10 - i as u32);
            }
            if !sum.is_multiple_of(11) {
                return None;
            }
            let mut body: Vec<u32> = vec![9, 7, 8];
            body.extend(chars[..9].iter().filter_map(|c| c.to_digit(10)));
            let check = (10
                - body
                    .iter()
                    .enumerate()
                    .map(|(i, d)| if i % 2 == 0 { *d } else { d * 3 })
                    .sum::<u32>()
                    % 10)
                % 10;
            body.push(check);
            Some(
                body.iter()
                    .map(|d| char::from_digit(*d, 10).unwrap_or('0'))
                    .collect(),
            )
        }
        _ => None,
    }
}

/// EPUB 3 navigation document: the `nav` with `epub:type="toc"`, entries in document order with
/// their depth in the nested lists.
fn nav_toc(doc: &Node, nav_path: &str) -> Vec<Chapter> {
    let navs = doc.find_all("nav");
    let toc = navs
        .iter()
        .find(|n| {
            n.attr("type")
                .is_some_and(|t| t.split_whitespace().any(|x| x == "toc"))
        })
        .or(navs.first());
    let Some(toc) = toc else { return Vec::new() };
    let mut out = Vec::new();
    nav_items(toc, 0, nav_path, &mut out);
    out
}

/// One `li` is one entry: its link (outside nested lists) and, one level deeper, its `ol`. A
/// heading without a link adds no entry; its children keep its level.
fn nav_items(node: &Node, level: u8, nav_path: &str, out: &mut Vec<Chapter>) {
    for child in &node.children {
        if child.name != "li" {
            nav_items(child, level, nav_path, out);
            continue;
        }
        let link = child
            .children
            .iter()
            .filter(|c| c.name != "ol" && c.name != "ul")
            .find_map(|c| {
                if c.name == "a" {
                    Some(c)
                } else {
                    c.find_all("a").into_iter().next()
                }
            });
        let entry = link.and_then(|a| {
            let title = clean_title(&a.text());
            let href = resolve(nav_path, a.attr("href")?)?;
            (!title.is_empty()).then_some(Chapter {
                title,
                href: Some(href),
                start: None,
                level,
            })
        });
        let deeper = if entry.is_some() {
            level.saturating_add(1)
        } else {
            level
        };
        out.extend(entry);
        for list in child
            .children
            .iter()
            .filter(|c| c.name == "ol" || c.name == "ul")
        {
            nav_items(list, deeper, nav_path, out);
        }
    }
}

/// EPUB 2 NCX: `navPoint`s in document order, nested ones after their parent one level deeper.
fn ncx_toc(doc: &Node, ncx_path: &str) -> Vec<Chapter> {
    let mut out = Vec::new();
    if let Some(map) = doc.find_all("navMap").into_iter().next() {
        ncx_points(map, 0, ncx_path, &mut out);
    }
    out
}

fn ncx_points(node: &Node, level: u8, ncx_path: &str, out: &mut Vec<Chapter>) {
    for point in node.children.iter().filter(|c| c.name == "navPoint") {
        let label = point
            .children
            .iter()
            .find(|c| c.name == "navLabel")
            .map(|l| clean_title(&l.text()))
            .unwrap_or_default();
        let href = point
            .children
            .iter()
            .find(|c| c.name == "content")
            .and_then(|c| c.attr("src"))
            .and_then(|src| resolve(ncx_path, src));
        let entry = href.filter(|_| !label.is_empty()).map(|href| Chapter {
            title: label,
            href: Some(href),
            start: None,
            level,
        });
        let deeper = if entry.is_some() {
            level.saturating_add(1)
        } else {
            level
        };
        out.extend(entry);
        ncx_points(point, deeper, ncx_path, out);
    }
}

/// A contents title without control characters (PDF and EPUB tools pad with NUL or leave
/// stray bytes), with its whitespace collapsed and without the brackets some publishers put
/// around front matter ("[Cover]").
pub fn clean_title(title: &str) -> String {
    let plain = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    match plain.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
        Some(inner) if !inner.is_empty() && !inner.contains(['[', ']']) => inner.trim().to_owned(),
        _ => plain,
    }
}

// ---------------------------------------------------------------------------------------------
// A tiny XML tree: local names, attributes by local name, text. Enough for OPF, NCX and nav.

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Text of this node and all descendants, whitespace collapsed.
    pub fn text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn collect_text(&self, out: &mut String) {
        out.push_str(&self.text);
        for c in &self.children {
            out.push(' ');
            c.collect_text(out);
        }
    }

    /// All descendants (and self) with this local name, in document order.
    pub fn find_all(&self, name: &str) -> Vec<&Node> {
        let mut out = Vec::new();
        self.walk(name, &mut out);
        out
    }

    fn walk<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        if self.name == name {
            out.push(self);
        }
        for c in &self.children {
            c.walk(name, out);
        }
    }
}

fn local(name: &str) -> String {
    name.rsplit(':').next().unwrap_or(name).to_owned()
}

pub fn tree(bytes: &[u8]) -> Result<Node, String> {
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut stack = vec![Node::default()];
    let mut buf = Vec::new();
    let start = |e: &quick_xml::events::BytesStart<'_>| -> Node {
        Node {
            name: local(e.name().as_ref()),
            attrs: e
                .attributes()
                .flatten()
                .filter_map(|a| {
                    let v = a
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .ok()?
                        .into_owned();
                    Some((local(a.key.as_ref()), v))
                })
                .collect(),
            ..Node::default()
        }
    };
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| format!("not valid XML: {e}"))?;
        match event {
            Event::Start(e) => {
                if stack.len() > 256 {
                    return Err("XML nested too deeply".into());
                }
                stack.push(start(&e));
            }
            Event::Empty(e) => {
                let node = start(&e);
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Event::Text(t) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&t.xml10_content());
                }
            }
            Event::CData(t) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&t.into_inner());
                }
            }
            Event::GeneralRef(r) => {
                let resolved = match r.resolve_char_ref() {
                    Ok(Some(c)) => c.to_string(),
                    _ => match &*r {
                        "amp" => "&".into(),
                        "lt" => "<".into(),
                        "gt" => ">".into(),
                        "quot" => "\"".into(),
                        "apos" => "'".into(),
                        "nbsp" => " ".into(),
                        // XHTML entities without a DTD: the text loses them, nothing else.
                        _ => String::new(),
                    },
                };
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&resolved);
                }
            }
            Event::End(_) => {
                if stack.len() > 1 {
                    let node = stack.pop().unwrap_or_default();
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(node);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    while stack.len() > 1 {
        let node = stack.pop().unwrap_or_default();
        if let Some(parent) = stack.last_mut() {
            parent.children.push(node);
        }
    }
    Ok(stack.pop().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Project Gutenberg #22367, see tests/fixtures/README.md.
    const VERWANDLUNG: &[u8] = include_bytes!("../tests/fixtures/verwandlung.epub");

    fn write(dir: &Path, rel: &str, bytes: &[u8]) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn real_epub_gives_title_author_language_and_chapters() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "Kafka/Die Verwandlung.epub", VERWANDLUNG);
        let (container, meta) = read_ebook(dir.path(), "Kafka/Die Verwandlung.epub").unwrap();
        assert_eq!(container, "epub");
        assert_eq!(meta.format, Format::Ebook);
        assert_eq!(meta.title.as_deref(), Some("Die Verwandlung"));
        assert_eq!(meta.authors, vec!["Franz Kafka"]);
        assert_eq!(meta.language.as_deref(), Some("de"));
        assert_eq!(meta.source, "embedded");
        assert!(!meta.drm);
        let titles: Vec<&str> = meta.chapters.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles[..4], ["DIE VERWANDLUNG", "I.", "II.", "III."]);
        assert!(
            meta.chapters[1]
                .href
                .as_deref()
                .is_some_and(|h| h.starts_with("OEBPS/") && h.ends_with("#pgepubid00001")),
            "{:?}",
            meta.chapters[1]
        );
        let epub = open_epub(&dir.path().join("Kafka/Die Verwandlung.epub")).unwrap();
        assert_eq!(epub.spine.len(), 4, "{:?}", epub.spine);
        assert!(
            epub.spine.iter().all(|p| p.path.starts_with("OEBPS/")),
            "{:?}",
            epub.spine
        );
        assert!(
            epub.spine.iter().all(|p| p.size > 0),
            "the devices weigh chapters by document size: {:?}",
            epub.spine
        );
    }

    fn epub(files: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            let stored = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(b"application/epub+zip").unwrap();
            for (name, body) in files {
                zip.start_file(*name, stored).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    const CONTAINER: &str = r#"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;

    #[test]
    fn epub2_with_ncx_isbn_and_roles() {
        let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf" version="2.0">
          <metadata><dc:title>Der Schwarm</dc:title>
            <dc:creator opf:role="aut">Frank Schätzing</dc:creator>
            <dc:creator opf:role="trl">Jemand Anderes</dc:creator>
            <dc:identifier opf:scheme="ISBN">3-596-16453-2</dc:identifier>
            <dc:language>de-DE</dc:language></metadata>
          <manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
            <item id="c1" href="text/c%201.xhtml" media-type="application/xhtml+xml"/></manifest>
          <spine toc="ncx"><itemref idref="c1"/></spine></package>"#;
        let ncx = r#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/"><navMap>
          <navPoint id="a"><navLabel><text>Prolog &amp; Anfang</text></navLabel><content src="text/c%201.xhtml"/>
            <navPoint id="b"><navLabel><text>Teil 1</text></navLabel><content src="text/c%201.xhtml#t1"/></navPoint>
          </navPoint></navMap></ncx>"#;
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "s.epub",
            &epub(&[
                ("META-INF/container.xml", CONTAINER),
                ("content.opf", opf),
                ("toc.ncx", ncx),
            ]),
        );
        let (_, meta) = read_ebook(dir.path(), "s.epub").unwrap();
        assert_eq!(meta.authors, vec!["Frank Schätzing"]);
        assert_eq!(meta.isbn.as_deref(), Some("9783596164530"));
        assert_eq!(meta.language.as_deref(), Some("de"));
        let toc: Vec<(&str, &str)> = meta
            .chapters
            .iter()
            .map(|c| (c.title.as_str(), c.href.as_deref().unwrap()))
            .collect();
        assert_eq!(
            toc,
            vec![
                ("Prolog & Anfang", "text/c 1.xhtml"),
                ("Teil 1", "text/c 1.xhtml#t1")
            ]
        );
    }

    #[test]
    fn an_oversized_table_of_contents_leaves_the_book_readable() {
        let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" version="2.0">
          <metadata><dc:title>Die Bibel</dc:title></metadata>
          <manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
            <item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/></manifest>
          <spine toc="ncx"><itemref idref="c1"/></spine></package>"#;
        let ncx = format!("<ncx>{}</ncx>", " ".repeat(MAX_XML as usize + 1));
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "b.epub",
            &epub(&[
                ("META-INF/container.xml", CONTAINER),
                ("content.opf", opf),
                ("toc.ncx", &ncx),
            ]),
        );
        let (_, meta) = read_ebook(dir.path(), "b.epub").unwrap();
        assert_eq!(meta.title.as_deref(), Some("Die Bibel"));
        assert!(meta.chapters.is_empty());
    }

    #[test]
    fn drm_is_recognised_but_font_obfuscation_is_not() {
        let opf = r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>T</dc:title></metadata><manifest/><spine/></package>"#;
        let enc = |alg: &str| {
            format!(
                r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="{alg}"/></enc:EncryptedData></encryption>"#
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let fonts = enc("http://www.idpf.org/2008/embedding");
        write(
            dir.path(),
            "fonts.epub",
            &epub(&[
                ("META-INF/container.xml", CONTAINER),
                ("content.opf", opf),
                ("META-INF/encryption.xml", &fonts),
            ]),
        );
        let aes = enc("http://www.w3.org/2001/04/xmlenc#aes128-cbc");
        write(
            dir.path(),
            "drm.epub",
            &epub(&[
                ("META-INF/container.xml", CONTAINER),
                ("content.opf", opf),
                ("META-INF/encryption.xml", &aes),
            ]),
        );
        assert!(!read_ebook(dir.path(), "fonts.epub").unwrap().1.drm);
        assert!(read_ebook(dir.path(), "drm.epub").unwrap().1.drm);
    }

    #[test]
    fn broken_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "x.epub", b"not a zip");
        write(dir.path(), "x.pdf", b"<html>");
        assert!(read_ebook(dir.path(), "x.epub").is_err());
        assert!(read_ebook(dir.path(), "x.pdf").is_err());
    }

    /// A small PDF: its info object and a classic trailer that points at it.
    fn pdf(object: &str) -> Vec<u8> {
        format!("%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n{object}\ntrailer\n<< /Size 3 /Root 1 0 R /Info 2 0 R >>\nstartxref\n9\n%%EOF\n").into_bytes()
    }

    fn hex16(text: &str) -> String {
        let mut out = String::from("FEFF");
        for unit in text.encode_utf16() {
            out.push_str(&format!("{unit:04X}"));
        }
        out
    }

    /// A PDF's info dictionary is read: literal strings with escapes and parentheses, hex
    /// strings in UTF-16BE, and the trailer that an incremental update appended at the end.
    #[test]
    fn a_pdf_names_its_title_and_author() {
        let dir = tempfile::tempdir().unwrap();
        let literal = pdf(r"2 0 obj
<< /Title (Die \(Verwandlung\)\nund andere Erzaehlungen) /Author (Franz Kafka) >>
endobj");
        write(dir.path(), "Kafka/Die Verwandlung.pdf", &literal);
        let (_, meta) = read_ebook(dir.path(), "Kafka/Die Verwandlung.pdf").unwrap();
        assert_eq!(
            meta.title.as_deref(),
            Some("Die (Verwandlung)\nund andere Erzaehlungen")
        );
        assert_eq!(meta.authors, ["Franz Kafka"]);
        assert_eq!(meta.source, "embedded", "the file said it");

        // Word writes the title as UTF-16BE hex; an older trailer before the last one is stale.
        let mut updated = pdf(r"2 0 obj
<< /Title (alt) /Author (Stan) >>
endobj");
        updated.extend_from_slice(
            format!(
                "2 0 obj\n<< /Title <{}> /Author (A. B. Autor; Carla Muster) >>\nendobj\n\
                 trailer\n<< /Size 3 /Info 2 0 R >>\nstartxref\n99\n%%EOF\n",
                hex16("CPRE Foundation Level")
            )
            .as_bytes(),
        );
        write(dir.path(), "Importiert/cpre.pdf", &updated);
        let (_, meta) = read_ebook(dir.path(), "Importiert/cpre.pdf").unwrap();
        assert_eq!(meta.title.as_deref(), Some("CPRE Foundation Level"));
        assert_eq!(meta.authors, ["A. B. Autor", "Carla Muster"]);
    }

    /// A single token is an account name, not an author; a file name or a placeholder is no
    /// title. The file then names itself or its own folder.
    #[test]
    fn pdf_placeholders_fall_back_to_the_file_name() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Importiert/Bugreport.pdf",
            &pdf("2 0 obj\n<< /Title (Microsoft Word - Bugreport.doc) /Author (Stan) >>\nendobj"),
        );
        let (_, meta) = read_ebook(dir.path(), "Importiert/Bugreport.pdf").unwrap();
        assert_eq!(meta.title.as_deref(), Some("Bugreport"));
        assert!(meta.authors.is_empty(), "{:?}", meta.authors);
        assert_eq!(meta.source, "folder");

        write(
            dir.path(),
            "Unbekannt/Titel/x.epub",
            &epub(&[
                ("META-INF/container.xml", CONTAINER),
                (
                    "content.opf",
                    r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Titel</dc:title></metadata><manifest/><spine/></package>"#,
                ),
            ]),
        );
        let (_, meta) = read_ebook(dir.path(), "Unbekannt/Titel/x.epub").unwrap();
        assert_eq!(meta.title.as_deref(), Some("Titel"));
        assert!(meta.authors.is_empty(), "{:?}", meta.authors);
    }

    #[test]
    fn pdf_titles_and_author_names_are_cleaned() {
        assert_eq!(pdf_title("  Der Prozess  ").as_deref(), Some("Der Prozess"));
        assert_eq!(
            pdf_title("Microsoft Word - Der Prozess"),
            Some("Der Prozess".into())
        );
        for junk in [
            "Unbenannt",
            "Untitled",
            "Microsoft Word - Dokument1",
            "Bericht.doc",
            "Buch.INDD",
            " ",
        ] {
            assert_eq!(pdf_title(junk), None, "{junk}");
        }
        assert_eq!(pdf_author("Franz Kafka"), Some(vec!["Franz Kafka".into()]));
        assert_eq!(
            pdf_author("Kafka, Franz"),
            Some(vec!["Kafka, Franz".into()])
        );
        assert_eq!(pdf_author(" Stan "), None);
        assert_eq!(pdf_author(""), None);
        // PDFDocEncoding is Latin-1 for the umlauts a German title has.
        assert_eq!(pdf_text(&[0x47, 0x72, 0xfc, 0x6e]), "Grün");
    }

    #[test]
    fn calibre_sidecar_wins_and_folders_fill_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Kafka/Der Process (12)/Der Process - Kafka.pdf",
            b"%PDF-1.4",
        );
        write(
            dir.path(),
            "Kafka/Der Process (12)/metadata.opf",
            r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Der Proceß</dc:title><dc:creator>Franz Kafka</dc:creator><dc:identifier scheme="ISBN">9783150096765</dc:identifier><dc:language>deu</dc:language></metadata></package>"#
                .as_bytes(),
        );
        let (_, meta) =
            read_ebook(dir.path(), "Kafka/Der Process (12)/Der Process - Kafka.pdf").unwrap();
        assert_eq!(meta.title.as_deref(), Some("Der Proceß"));
        assert_eq!(meta.authors, vec!["Franz Kafka"]);
        assert_eq!(meta.isbn.as_deref(), Some("9783150096765"));
        assert_eq!(meta.language.as_deref(), Some("deu"));
        assert_eq!(meta.source, "calibre");

        write(
            dir.path(),
            "Thomas Mann/Buddenbrooks (1901)/b.pdf",
            b"%PDF-1.4",
        );
        let (_, meta) = read_ebook(dir.path(), "Thomas Mann/Buddenbrooks (1901)/b.pdf").unwrap();
        assert_eq!(meta.title.as_deref(), Some("Buddenbrooks"));
        assert_eq!(meta.authors, vec!["Thomas Mann"]);
        assert_eq!(meta.source, "folder");

        write(dir.path(), "Theodor Fontane - Effi Briest.pdf", b"%PDF-1.4");
        let (_, meta) = read_ebook(dir.path(), "Theodor Fontane - Effi Briest.pdf").unwrap();
        assert_eq!(meta.title.as_deref(), Some("Effi Briest"));
        assert_eq!(meta.authors, vec!["Theodor Fontane"]);
    }

    #[test]
    fn audio_tags_and_chapters() {
        let mut probe = crate::probe::parse(include_bytes!(
            "../tests/fixtures/ffprobe_audiobook_m4b.json"
        ))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let meta = from_audio(&probe, dir.path(), "x/y/Buch.m4b");
        assert_eq!(meta.format, Format::Audiobook);
        assert_eq!(meta.title.as_deref(), Some("Die Verwandlung"));
        assert_eq!(meta.authors, vec!["Franz Kafka"]);
        let chapters: Vec<(&str, f64)> = meta
            .chapters
            .iter()
            .map(|c| (c.title.as_str(), c.start.unwrap()))
            .collect();
        assert_eq!(chapters, vec![("I.", 0.0), ("II.", 4.0), ("III.", 8.0)]);
        probe.tags.clear();
        probe.tags.insert("title".into(), "Kapitel 2".into());
        probe.tags.insert("album".into(), "Effi Briest".into());
        probe.tags.insert("artist".into(), "Theodor Fontane".into());
        probe.tags.insert("track".into(), "2/36".into());
        probe.tags.insert("disc".into(), "1".into());
        let meta = from_audio(&probe, dir.path(), "Fontane/Effi Briest/02.mp3");
        assert_eq!(meta.title.as_deref(), Some("Effi Briest"));
        assert_eq!(meta.track, Some(1002));
        probe.tags.clear();
        let meta = from_audio(&probe, dir.path(), "Fontane/Effi Briest/02.mp3");
        assert_eq!(
            (
                meta.title.as_deref(),
                meta.authors.as_slice(),
                meta.source.as_str()
            ),
            (Some("Effi Briest"), &["Fontane".to_owned()][..], "folder")
        );
    }

    /// A real scan of both kinds: real ffprobe on the M4B fixture, the EPUB fixture, a broken
    /// EPUB that is reported and other files that are not listed.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn scan_reads_books_and_audiobooks() {
        use crate::server::router;
        use crate::server::testing::*;
        use serde_json::{Value, json};
        let (_dir, state) = state();
        let state = state.with_ffprobe("ffprobe".into());
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let books = media.path().join("Bücher");
        let audio = media.path().join("Hörbücher");
        write(
            &books,
            "Franz Kafka/Die Verwandlung/Die Verwandlung.epub",
            VERWANDLUNG,
        );
        write(&books, "kaputt.epub", b"PK no zip");
        write(&books, "Franz Kafka/Die Verwandlung/cover.jpg", b"x");
        write(
            &audio,
            "Franz Kafka/Die Verwandlung/Die Verwandlung.m4b",
            include_bytes!("../tests/fixtures/verwandlung.m4b"),
        );
        write(&audio, "Franz Kafka/Die Verwandlung/film.mkv", b"x");
        let mut ids = Vec::new();
        for (name, kind, path) in [
            ("Bücher", "book", &books),
            ("Hörbücher", "audiobook", &audio),
        ] {
            let (status, created) = send(
                &app,
                request(
                    "POST",
                    "/api/v1/libraries",
                    Some(&owner),
                    json!({"name": name, "kind": kind, "path": path}),
                ),
            )
            .await;
            assert_eq!(status, axum::http::StatusCode::CREATED, "{created}");
            ids.push(created["id"].as_i64().unwrap());
        }
        let report = scan(&app, &state, &owner, ids[0]).await;
        assert_eq!(report["added"], 2, "{report}");
        assert_eq!(report["failed"][0]["path"], "kaputt.epub");
        let report = scan(&app, &state, &owner, ids[1]).await;
        assert_eq!(report["added"], 1, "{report}");
        let files = |id: i64| {
            let app = app.clone();
            let owner = owner.clone();
            async move {
                let uri = format!("/api/v1/libraries/{id}/files");
                send(&app, request("GET", &uri, Some(&owner), Value::Null))
                    .await
                    .1
            }
        };
        let list = files(ids[0]).await;
        let epub = list["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["container"] == "epub")
            .unwrap()
            .clone();
        assert_eq!(epub["book"]["format"], "ebook");
        assert_eq!(epub["book"]["title"], "Die Verwandlung");
        assert_eq!(epub["book"]["authors"], json!(["Franz Kafka"]));
        let list = files(ids[1]).await;
        let m4b = &list["files"][0];
        assert_eq!(m4b["book"]["format"], "audiobook");
        assert_eq!(m4b["book"]["chapters"][2]["title"], "III.");
        assert!(
            (m4b["duration"].as_f64().unwrap() - 12.0).abs() < 0.2,
            "{m4b}"
        );
    }

    #[test]
    fn hrefs_stay_inside_the_archive() {
        assert_eq!(
            resolve("OEBPS/content.opf", "text/a.xhtml").unwrap(),
            "OEBPS/text/a.xhtml"
        );
        assert_eq!(
            resolve("OEBPS/text/nav.xhtml", "../c.xhtml#x").unwrap(),
            "OEBPS/c.xhtml#x"
        );
        assert_eq!(resolve("content.opf", "a%20b.xhtml").unwrap(), "a b.xhtml");
        assert_eq!(resolve("content.opf", "../evil"), None);
        assert_eq!(resolve("content.opf", "/etc/passwd"), None);
        assert_eq!(resolve("content.opf", "https://x/y"), None);
        // A bare anchor points into the same document (De Gruyter keeps the preface in nav).
        assert_eq!(
            resolve("OEBPS/content/toc.xhtml", "#pre").unwrap(),
            "OEBPS/content/toc.xhtml#pre"
        );
    }

    #[test]
    fn contents_keep_their_levels() {
        // Real shapes: parts with chapters (nav), a heading without a link, a page-number link
        // beside the title, and an NCX with nested navPoints and a stray DEL in a label.
        let nav = tree(
            br##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
            <nav epub:type="landmarks"><ol><li><a href="c.xhtml">Cover</a></li></ol></nav>
            <nav epub:type="toc"><ol>
              <li><a href="cover.xhtml">[Cover]</a></li>
              <li><a href="p1.xhtml">Teil I</a><ol>
                <li><a href="p1.xhtml#k1">Kapitel 1</a> <a href="p1.xhtml#s3">3</a></li>
                <li><a href="k2.xhtml">Kapitel 2</a><ol><li><a href="k2.xhtml#d">21. September</a></li></ol></li>
              </ol></li>
              <li><span>Anhang</span><ol><li><a href="#notes">Anmerkungen</a></li></ol></li>
            </ol></nav></body></html>"##,
        )
        .unwrap();
        let got: Vec<(String, u8)> = nav_toc(&nav, "OPS/nav.xhtml")
            .into_iter()
            .map(|c| (c.title, c.level))
            .collect();
        let want = [
            ("Cover", 0),
            ("Teil I", 0),
            ("Kapitel 1", 1),
            ("Kapitel 2", 1),
            ("21. September", 2),
            ("Anmerkungen", 0),
        ];
        assert_eq!(got, want.map(|(t, l)| (t.to_owned(), l)));
        let ncx = tree(
            "<ncx><navMap><navPoint><navLabel><text>Vorwort\u{7f}\u{7f}</text></navLabel><content src=\"a.xhtml\"/></navPoint>\
             <navPoint><navLabel><text>1 Grundlagen</text></navLabel><content src=\"b.xhtml\"/>\
             <navPoint><navLabel><text>1.1 Begriffe</text></navLabel><content src=\"b.xhtml#x\"/></navPoint></navPoint></navMap></ncx>"
                .as_bytes(),
        )
        .unwrap();
        let got: Vec<(String, u8, String)> = ncx_toc(&ncx, "OEBPS/toc.ncx")
            .into_iter()
            .map(|c| (c.title, c.level, c.href.unwrap_or_default()))
            .collect();
        assert_eq!(
            got,
            [
                ("Vorwort".to_owned(), 0, "OEBPS/a.xhtml".to_owned()),
                ("1 Grundlagen".to_owned(), 0, "OEBPS/b.xhtml".to_owned()),
                ("1.1 Begriffe".to_owned(), 1, "OEBPS/b.xhtml#x".to_owned()),
            ]
        );
    }

    #[test]
    fn isbn_checks() {
        assert_eq!(
            isbn13("978-3-15-009676-5").as_deref(),
            Some("9783150096765")
        );
        assert_eq!(isbn13("3-596-16453-2").as_deref(), Some("9783596164530"));
        assert_eq!(isbn13("978-3-15-009676-4"), None);
        assert_eq!(isbn13("http://www.gutenberg.org/22367"), None);
        assert_eq!(isbn13("080442957X").as_deref(), Some("9780804429573"));
    }
}
