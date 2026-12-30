//! 7z archives: posts pack a release as `x.7z` or cut that into `x.7z.001`, `x.7z.002` …
//!
//! Extraction runs in the helper process like that of RAR sets (`crate::unrar`); this module
//! gives it the parts as one file. A film an archive only stores lies in it in one piece, so it
//! plays while it downloads: [`stored`] says where. Its table is at the end of the archive.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

use sevenz_rust2::{Archive, EncoderMethod, Error, Password};

use crate::rar_layout::{NO_PASSWORD, WRONG_PASSWORD};

const MAGIC: &[u8] = b"7z\xBC\xAF\x27\x1C";
/// The packed data begins behind the signature header.
const DATA: u64 = 32;
/// Memory one table or one dictionary may take; 7-Zip's strongest preset needs 64 MB.
pub const MEMORY_KB: usize = 512 << 10;

/// A 7z archive, or the first part of one, by its signature.
pub fn is_7z(head: &[u8]) -> bool {
    head.starts_with(MAGIC)
}

/// The biggest file of an archive that only stores it.
#[derive(Debug, PartialEq, Eq)]
pub struct Stored {
    pub name: String,
    /// Where it begins in the archive.
    pub offset: u64,
    pub size: u64,
}

/// Finds the biggest file of an archive; an error when it is compressed or encrypted.
pub fn stored(archive: &mut (impl Read + Seek)) -> Result<Stored, String> {
    let len = archive
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("7z: {e}"))?;
    let table = Archive::read_with_memory_limit(archive, &Password::empty(), MEMORY_KB)
        .map_err(|e| refuse(&e, false))?;
    let files = table.files.iter().enumerate().filter(|(_, f)| f.has_stream);
    let (i, film) = files.max_by_key(|(_, f)| f.size).ok_or("empty archive")?;
    if table.is_file_encrypted(i) {
        return Err(NO_PASSWORD.into());
    }
    let map = &table.stream_map;
    let place = || {
        let block = (*map.file_block_index.get(i)?)?;
        let [coder] = table.blocks.get(block)?.coders.as_slice() else {
            return None;
        };
        if coder.encoder_method_id() != EncoderMethod::ID_COPY {
            return None;
        }
        // Files of one block follow each other.
        let first = *map.block_first_file_index.get(block)?;
        let before = table.files.get(first..i)?.iter().filter(|f| f.has_stream);
        let stream = *map.block_first_pack_stream_index().get(block)?;
        let mut offset = DATA.checked_add(table.pack_pos())?;
        for size in table.pack_sizes().get(..stream)? {
            offset = offset.checked_add(*size)?;
        }
        for file in before {
            offset = offset.checked_add(file.size)?;
        }
        Some(offset)
    };
    let offset = place().ok_or("compressed archive")?;
    if offset.checked_add(film.size).is_none_or(|end| end > len) {
        return Err("the archive is shorter than its table says".into());
    }
    Ok(Stored {
        name: film.name.clone(),
        offset,
        size: film.size,
    })
}

/// Why an archive cannot be read, as [`crate::unrar`] tells it.
pub fn refuse(e: &Error, had_password: bool) -> String {
    match e {
        Error::PasswordRequired => NO_PASSWORD.to_owned(),
        Error::MaybeBadPassword(_) if had_password => WRONG_PASSWORD.to_owned(),
        Error::MaybeBadPassword(_) => NO_PASSWORD.to_owned(),
        other => format!("7z: {other}"),
    }
}

/// The parts of an archive as one file.
pub struct Joined {
    /// Each part with the offset it begins at.
    parts: Vec<(u64, File)>,
    len: u64,
    pos: u64,
}

impl Joined {
    pub fn new(files: Vec<File>) -> io::Result<Self> {
        let mut len = 0;
        let mut parts = Vec::new();
        for file in files {
            let size = file.metadata()?.len();
            parts.push((len, file));
            len += size;
        }
        Ok(Self { parts, len, pos: 0 })
    }
}

impl Read for Joined {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use std::os::unix::fs::FileExt;
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        // The last part that begins at or before here: empty ones share its offset.
        let i = self.parts.partition_point(|(at, _)| *at <= self.pos) - 1;
        let end = self.parts.get(i + 1).map_or(self.len, |(at, _)| *at);
        let want = (buf.len() as u64).min(end - self.pos) as usize;
        let (at, file) = &self.parts[i];
        let n = file.read_at(&mut buf[..want], self.pos - at)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Joined {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.len.checked_add_signed(by),
            SeekFrom::Current(by) => self.pos.checked_add_signed(by),
        };
        self.pos = to.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

#[cfg(test)]
pub mod testing {
    use std::io::Cursor;

    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};

    /// A 7z archive that stores `files`, cut into parts of `part` bytes.
    pub fn parts(files: &[(&str, &[u8])], part: usize) -> Vec<Vec<u8>> {
        let mut writer = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
        writer.set_content_methods(vec![EncoderMethod::COPY.into()]);
        for (name, data) in files {
            let entry = ArchiveEntry::new_file(name);
            writer.push_archive_entry(entry, Some(*data)).unwrap();
        }
        let archive = writer.finish().unwrap().into_inner();
        archive.chunks(part).map(<[u8]>::to_vec).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const FILM: &[u8] = include_bytes!("../tests/fixtures/subtitles_indexed.mkv");

    fn fixture(name: &str) -> Vec<u8> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sevenz/");
        std::fs::read(format!("{dir}{name}")).unwrap()
    }

    /// Archives of the real 7-Zip: a stored film is found where it lies, what is packed or
    /// locked is refused for what it is.
    #[test]
    fn a_stored_film_is_found_in_the_archive() {
        let archive = fixture("stored.7z");
        assert!(is_7z(&archive) && !is_7z(FILM));
        let found = stored(&mut Cursor::new(&archive)).unwrap();
        assert_eq!(
            (found.name.as_str(), found.size),
            ("Film.mkv", FILM.len() as u64)
        );
        let at = found.offset as usize;
        assert!(archive[at..at + FILM.len()] == *FILM);

        let why = |name: &str| stored(&mut Cursor::new(fixture(name))).unwrap_err();
        assert_eq!(why("packed.7z"), "compressed archive");
        assert_eq!(why("locked.7z"), NO_PASSWORD);
        assert!(why("film.nfo").starts_with("7z: "));
        let cut = &archive[..archive.len() - 200];
        assert!(stored(&mut Cursor::new(cut)).is_err());
    }

    /// Files stored behind each other in one block, and ones in blocks of their own.
    #[test]
    fn the_offset_counts_what_lies_before() {
        let small = [7u8; 500];
        let files = [
            ("a.nfo", &small[..]),
            ("Film/film.mkv", FILM),
            ("z.txt", &small),
        ];
        let archive = testing::parts(&files, usize::MAX).remove(0);
        let found = stored(&mut Cursor::new(&archive)).unwrap();
        let at = found.offset as usize;
        assert_eq!(found.name, "Film/film.mkv");
        assert!(archive[at..at + FILM.len()] == *FILM);
    }

    /// The parts read like the whole, across their borders and from any place.
    #[test]
    fn parts_read_as_one_file() {
        let whole = fixture("stored.7z");
        let dir = tempfile::tempdir().unwrap();
        let mut files = Vec::new();
        for (i, part) in [&whole[..5_000], &[], &whole[5_000..5_001], &whole[5_001..]]
            .into_iter()
            .enumerate()
        {
            let path = dir.path().join(i.to_string());
            std::fs::write(&path, part).unwrap();
            files.push(File::open(path).unwrap());
        }
        let mut joined = Joined::new(files).unwrap();
        let mut read = Vec::new();
        joined.read_to_end(&mut read).unwrap();
        assert!(read == whole);
        joined.seek(SeekFrom::Start(4_990)).unwrap();
        let mut some = [0u8; 40];
        joined.read_exact(&mut some).unwrap();
        assert_eq!(some, whole[4_990..5_030]);
        assert_eq!(
            joined.seek(SeekFrom::End(-1)).unwrap(),
            whole.len() as u64 - 1
        );
        assert!(joined.seek(SeekFrom::Current(-1 << 40)).is_err());
        assert_eq!(stored(&mut joined).unwrap().name, "Film.mkv");
    }
}
