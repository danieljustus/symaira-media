//! Where the stored member of a RAR set lies in its volumes, so playback can read it straight
//! from the volumes while they download (D99, D100). Headers only: no decompression, no
//! decryption, nothing written. A set qualifies when it holds exactly one member, stored
//! (method "store", as release groups pack video), unencrypted, spread over the volumes in
//! order. Every header is CRC-checked, so a volume in the wrong place or a missing article in
//! a header refuses the set instead of yielding wrong bytes.

use crate::yenc::crc32;

/// Bytes at the start of a volume this module needs at most to find its member header.
pub const HEAD: usize = 64 << 10;

const RAR4_MAGIC: &[u8] = b"Rar!\x1a\x07\x00";
const RAR5_MAGIC: &[u8] = b"Rar!\x1a\x07\x01\x00";

/// One stretch of the member's bytes inside one volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub volume: usize,
    /// Byte offset in the volume where the stretch starts.
    pub offset: u64,
    pub len: u64,
}

/// The stored member of a set: its name, size and where its bytes are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub size: u64,
    pub pieces: Vec<Piece>,
}

/// A RAR volume by its signature.
pub fn is_rar(head: &[u8]) -> bool {
    head.starts_with(RAR4_MAGIC) || head.starts_with(RAR5_MAGIC)
}

/// RAR5 volume number from the main header: 0 for the first volume, `None` for RAR4 or when
/// the head does not parse.
pub fn volume_number(head: &[u8]) -> Option<u64> {
    if !head.starts_with(RAR5_MAGIC) {
        return None;
    }
    let mut pos = RAR5_MAGIC.len();
    loop {
        let block = rar5_block(head, pos).ok()?;
        if block.kind == 1 {
            return Some(block.volume.unwrap_or(0));
        }
        pos = block.next()?;
    }
}

/// The member of a set from the heads of its volumes in order (each up to [`HEAD`] bytes).
pub fn layout(heads: &[&[u8]]) -> Result<Member, String> {
    let first = entry(heads.first().ok_or("no volumes")?)?;
    if first.split_before {
        return Err("the first volume continues an earlier one".into());
    }
    if first.directory {
        return Err("the archive starts with a folder".into());
    }
    if first.encrypted {
        return Err("encrypted archive".into());
    }
    if !first.stored {
        return Err("compressed archive".into());
    }
    let mut pieces = vec![Piece {
        volume: 0,
        offset: first.data_offset,
        len: first.data_len,
    }];
    let mut split_after = first.split_after;
    for (i, head) in heads.iter().enumerate().skip(1) {
        if !split_after {
            return Err("more than one member".into());
        }
        let e = entry(head).map_err(|m| format!("volume {}: {m}", i + 1))?;
        if !e.split_before || e.name != first.name {
            return Err(format!("volume {} does not continue the member", i + 1));
        }
        if e.encrypted || !e.stored {
            return Err(format!("volume {}: not stored plainly", i + 1));
        }
        pieces.push(Piece {
            volume: i,
            offset: e.data_offset,
            len: e.data_len,
        });
        split_after = e.split_after;
    }
    if split_after {
        return Err("volumes missing at the end".into());
    }
    let size: u64 = pieces.iter().map(|p| p.len).sum();
    if first.unpacked.is_some_and(|u| u != size) {
        return Err("stored size does not match the member".into());
    }
    Ok(Member {
        name: first.name,
        size,
        pieces,
    })
}

/// The first member header of one volume.
#[derive(Debug)]
struct Entry {
    name: String,
    directory: bool,
    encrypted: bool,
    stored: bool,
    split_before: bool,
    split_after: bool,
    data_offset: u64,
    data_len: u64,
    /// Whole member size, when the header gives it.
    unpacked: Option<u64>,
}

fn entry(head: &[u8]) -> Result<Entry, String> {
    if head.starts_with(RAR5_MAGIC) {
        rar5_entry(head)
    } else if head.starts_with(RAR4_MAGIC) {
        rar4_entry(head)
    } else {
        Err("not a RAR volume".into())
    }
}

fn short() -> String {
    "header beyond the volume head".into()
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(
        b.get(at..at + 2)
            .ok_or_else(short)?
            .try_into()
            .map_err(|_| short())?,
    ))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(
        b.get(at..at + 4)
            .ok_or_else(short)?
            .try_into()
            .map_err(|_| short())?,
    ))
}

/// The bytes before NUL: RAR4 Unicode names carry an ASCII name, NUL and an encoded form.
fn name_of(raw: &[u8]) -> String {
    let plain = raw.split(|&b| b == 0).next().unwrap_or_default();
    String::from_utf8_lossy(plain).into_owned()
}

// RAR 1.5 to 4.x ---------------------------------------------------------------------------

const LONG_BLOCK: u16 = 0x8000;

fn rar4_entry(head: &[u8]) -> Result<Entry, String> {
    let mut pos = RAR4_MAGIC.len();
    loop {
        let crc = u16_at(head, pos)?;
        let kind = *head.get(pos + 2).ok_or_else(short)?;
        let flags = u16_at(head, pos + 3)?;
        let size = usize::from(u16_at(head, pos + 5)?);
        if size < 7 {
            return Err("broken header".into());
        }
        let end = pos + size;
        let raw = head.get(pos + 2..end).ok_or_else(short)?;
        if (crc32(raw) & 0xFFFF) as u16 != crc {
            return Err("header checksum mismatch".into());
        }
        match kind {
            0x73 if flags & 0x0080 != 0 => return Err("encrypted archive".into()),
            0x74 => {
                let body = &head[pos + 7..end];
                let large = flags & 0x0100 != 0;
                let (high_pack, high_unp) = if large {
                    (u32_at(body, 25)?, u32_at(body, 29)?)
                } else {
                    (0, 0)
                };
                let pack = u64::from(u32_at(body, 0)?) | (u64::from(high_pack) << 32);
                let unp = u64::from(u32_at(body, 4)?) | (u64::from(high_unp) << 32);
                let name_len = usize::from(u16_at(body, 19)?);
                let name_at = if large { 33 } else { 25 };
                let name = body.get(name_at..name_at + name_len).ok_or_else(short)?;
                return Ok(Entry {
                    name: name_of(name),
                    directory: flags & 0x00E0 == 0x00E0,
                    encrypted: flags & 0x0004 != 0,
                    stored: body.get(18) == Some(&0x30),
                    split_before: flags & 0x0001 != 0,
                    split_after: flags & 0x0002 != 0,
                    data_offset: end as u64,
                    data_len: pack,
                    unpacked: Some(unp),
                });
            }
            0x7b => return Err("no member".into()),
            _ => {
                let add = if flags & LONG_BLOCK != 0 {
                    u32_at(head, pos + 7)? as usize
                } else {
                    0
                };
                pos = end.checked_add(add).ok_or_else(short)?;
            }
        }
    }
}

// RAR 5 ------------------------------------------------------------------------------------

fn vint(b: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut value = 0u64;
    for shift in (0..70).step_by(7) {
        let byte = *b.get(*pos).ok_or_else(short)?;
        *pos += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err("broken number".into())
}

struct Block {
    kind: u64,
    flags: u64,
    /// Where the type-specific fields start.
    fields: usize,
    /// End of the header, start of the data area.
    end: usize,
    extra: usize,
    data: u64,
    volume: Option<u64>,
}

impl Block {
    fn next(&self) -> Option<usize> {
        usize::try_from(self.data).ok()?.checked_add(self.end)
    }
}

fn rar5_block(head: &[u8], pos: usize) -> Result<Block, String> {
    let crc = u32_at(head, pos)?;
    let mut p = pos + 4;
    let size = usize::try_from(vint(head, &mut p)?).map_err(|_| short())?;
    let end = p.checked_add(size).ok_or_else(short)?;
    let raw = head.get(pos + 4..end).ok_or_else(short)?;
    if crc32(raw) != crc {
        return Err("header checksum mismatch".into());
    }
    let kind = vint(head, &mut p)?;
    let flags = vint(head, &mut p)?;
    let extra = if flags & 0x1 != 0 {
        usize::try_from(vint(head, &mut p)?).map_err(|_| short())?
    } else {
        0
    };
    let data = if flags & 0x2 != 0 {
        vint(head, &mut p)?
    } else {
        0
    };
    let mut volume = None;
    if kind == 1 {
        let archive = vint(head, &mut p)?;
        if archive & 0x2 != 0 {
            volume = Some(vint(head, &mut p)?);
        }
    }
    if extra > end - p.min(end) {
        return Err("broken header".into());
    }
    Ok(Block {
        kind,
        flags,
        fields: p,
        end,
        extra,
        data,
        volume,
    })
}

fn rar5_entry(head: &[u8]) -> Result<Entry, String> {
    let mut pos = RAR5_MAGIC.len();
    loop {
        let block = rar5_block(head, pos)?;
        match block.kind {
            4 => return Err("encrypted archive".into()),
            2 => {
                let mut p = block.fields;
                let file_flags = vint(head, &mut p)?;
                let unpacked = vint(head, &mut p)?;
                let _attributes = vint(head, &mut p)?;
                if file_flags & 0x2 != 0 {
                    p += 4; // mtime
                }
                if file_flags & 0x4 != 0 {
                    p += 4; // data CRC32
                }
                let compression = vint(head, &mut p)?;
                let _host = vint(head, &mut p)?;
                let name_len = usize::try_from(vint(head, &mut p)?).map_err(|_| short())?;
                let name = head.get(p..p + name_len).ok_or_else(short)?;
                // Extra records: size, type, ...; type 1 is file encryption.
                let mut encrypted = false;
                let mut r = block.end - block.extra;
                while r < block.end {
                    let start = r;
                    let size = usize::try_from(vint(head, &mut r)?).map_err(|_| short())?;
                    let next = r.checked_add(size).ok_or_else(short)?;
                    if vint(head, &mut r)? == 1 {
                        encrypted = true;
                    }
                    if next <= start || next > block.end {
                        return Err("broken header".into());
                    }
                    r = next;
                }
                return Ok(Entry {
                    name: String::from_utf8_lossy(name).into_owned(),
                    directory: file_flags & 0x1 != 0,
                    encrypted,
                    stored: (compression >> 7) & 0x7 == 0,
                    split_before: block.flags & 0x08 != 0,
                    split_after: block.flags & 0x10 != 0,
                    data_offset: block.end as u64,
                    data_len: block.data,
                    unpacked: (file_flags & 0x8 == 0).then_some(unpacked),
                });
            }
            5 => return Err("no member".into()),
            _ => pos = block.next().ok_or_else(short)?,
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::{RAR4_MAGIC, RAR5_MAGIC};
    use crate::yenc::crc32;

    /// A RAR4 set with one stored member split into volumes of at most `per_volume` data
    /// bytes each, as `rar -m0 -v` writes it.
    pub fn rar4_set(name: &str, data: &[u8], per_volume: usize) -> Vec<Vec<u8>> {
        fn header(kind: u8, flags: u16, body: &[u8]) -> Vec<u8> {
            let size = 7 + body.len();
            let mut head = vec![0u8, 0, kind];
            head.extend_from_slice(&flags.to_le_bytes());
            head.extend_from_slice(&(size as u16).to_le_bytes());
            head.extend_from_slice(body);
            let crc = (crc32(&head[2..]) & 0xFFFF) as u16;
            head[..2].copy_from_slice(&crc.to_le_bytes());
            head
        }
        let chunks: Vec<&[u8]> = data.chunks(per_volume).collect();
        let count = chunks.len();
        chunks
            .iter()
            .enumerate()
            .map(|(i, chunk)| {
                let mut out = RAR4_MAGIC.to_vec();
                // Volume, new numbering, first volume on the first.
                let main = 0x0001 | 0x0010 | if i == 0 { 0x0100 } else { 0 };
                out.extend(header(0x73, if count > 1 { main } else { 0 }, &[0u8; 6]));
                let mut file = Vec::new();
                file.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
                file.extend_from_slice(&(data.len() as u32).to_le_bytes());
                file.push(3);
                // The last volume carries the whole member's CRC, the others their part's.
                let crc = if i + 1 == count {
                    crc32(data)
                } else {
                    crc32(chunk)
                };
                file.extend_from_slice(&crc.to_le_bytes());
                file.extend_from_slice(&0u32.to_le_bytes());
                file.push(29);
                file.push(0x30);
                file.extend_from_slice(&(name.len() as u16).to_le_bytes());
                file.extend_from_slice(&0u32.to_le_bytes());
                file.extend_from_slice(name.as_bytes());
                let split = u16::from(i > 0) | if i + 1 < count { 0x0002 } else { 0 };
                out.extend(header(0x74, 0x8000 | split, &file));
                out.extend_from_slice(chunk);
                // End of archive; "next volume" on all but the last.
                out.extend(header(0x7b, u16::from(i + 1 < count), &[]));
                out
            })
            .collect()
    }

    fn vint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }

    /// One RAR5 header block: CRC32, size, then `fields` (type, flags and the rest).
    fn block(fields: &[u8]) -> Vec<u8> {
        let mut sized = Vec::new();
        vint(fields.len() as u64, &mut sized);
        sized.extend_from_slice(fields);
        let mut out = crc32(&sized).to_le_bytes().to_vec();
        out.extend(sized);
        out
    }

    /// A RAR5 set with one member, stored unless `method` says otherwise; `encrypt` adds a
    /// file encryption record (the data stays plain, the parser must refuse it anyway).
    pub fn rar5_set(
        name: &str,
        data: &[u8],
        per_volume: usize,
        method: u64,
        encrypt: bool,
    ) -> Vec<Vec<u8>> {
        let chunks: Vec<&[u8]> = data.chunks(per_volume).collect();
        let count = chunks.len();
        chunks
            .iter()
            .enumerate()
            .map(|(i, chunk)| {
                let mut out = RAR5_MAGIC.to_vec();
                let mut main = Vec::new();
                vint(1, &mut main);
                vint(0, &mut main);
                let multi = count > 1;
                vint(
                    u64::from(multi) | if multi && i > 0 { 0x2 } else { 0 },
                    &mut main,
                );
                if multi && i > 0 {
                    vint(i as u64, &mut main);
                }
                out.extend(block(&main));
                let mut extra = Vec::new();
                if encrypt {
                    // Record: size, type 1, version 0, flags 0, KDF count 15, salt 16, IV 16.
                    let mut rec = Vec::new();
                    vint(1, &mut rec);
                    vint(0, &mut rec);
                    vint(0, &mut rec);
                    rec.push(15);
                    rec.extend([0u8; 32]);
                    vint(rec.len() as u64, &mut extra);
                    extra.extend(rec);
                }
                let mut file = Vec::new();
                vint(2, &mut file);
                let split = if i > 0 { 0x08 } else { 0 } | if i + 1 < count { 0x10 } else { 0 };
                vint(
                    0x2 | split | if extra.is_empty() { 0 } else { 0x1 },
                    &mut file,
                );
                if !extra.is_empty() {
                    vint(extra.len() as u64, &mut file);
                }
                vint(chunk.len() as u64, &mut file);
                vint(0x4, &mut file); // file flags: data CRC32 present
                vint(data.len() as u64, &mut file);
                vint(0o644, &mut file);
                let crc = if i + 1 == count {
                    crc32(data)
                } else {
                    crc32(chunk)
                };
                file.extend_from_slice(&crc.to_le_bytes());
                vint(method << 7, &mut file);
                vint(1, &mut file); // Unix
                vint(name.len() as u64, &mut file);
                file.extend_from_slice(name.as_bytes());
                file.extend(extra);
                out.extend(block(&file));
                out.extend_from_slice(chunk);
                let mut end = Vec::new();
                vint(5, &mut end);
                vint(0, &mut end);
                vint(u64::from(i + 1 < count), &mut end);
                out.extend(block(&end));
                out
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::testing::{rar4_set, rar5_set};
    use super::*;

    fn data(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 + i / 97) as u8).collect()
    }

    fn heads(volumes: &[Vec<u8>]) -> Vec<&[u8]> {
        volumes.iter().map(|v| &v[..v.len().min(HEAD)]).collect()
    }

    /// The member's bytes read back through the pieces.
    fn read(volumes: &[Vec<u8>], m: &Member) -> Vec<u8> {
        m.pieces
            .iter()
            .flat_map(|p| {
                volumes[p.volume][p.offset as usize..(p.offset + p.len) as usize].to_vec()
            })
            .collect()
    }

    /// The reference reader agrees: the test sets are real RAR archives.
    fn unrar(volumes: &[Vec<u8>]) -> (String, Vec<u8>) {
        let readers = volumes
            .iter()
            .map(|v| Box::new(Cursor::new(v.clone())) as Box<dyn unrar_rs::ReadSeek>)
            .collect();
        let mut archive = unrar_rs::RarArchive::open_volumes(readers).unwrap();
        let members: Vec<_> = archive.entries().collect();
        assert_eq!(members.len(), 1);
        let mut out = Vec::new();
        archive.by_index(0).unwrap().copy_to(&mut out).unwrap();
        (members[0].name.clone(), out)
    }

    #[test]
    fn rar4_set_maps_to_the_member() {
        let video = data(10_000);
        let set = rar4_set("Film.2026.mkv", &video, 3_000);
        assert_eq!(set.len(), 4);
        assert_eq!(unrar(&set), ("Film.2026.mkv".to_owned(), video.clone()));
        let m = layout(&heads(&set)).unwrap();
        assert_eq!(m.name, "Film.2026.mkv");
        assert_eq!(m.size, 10_000);
        assert_eq!(read(&set, &m), video);
        assert!(is_rar(&set[2]));
        assert_eq!(volume_number(&set[2]), None);
    }

    #[test]
    fn rar5_set_maps_to_the_member() {
        let video = data(9_001);
        let set = rar5_set("Film.mkv", &video, 2_000, 0, false);
        assert_eq!(set.len(), 5);
        assert_eq!(unrar(&set), ("Film.mkv".to_owned(), video.clone()));
        let m = layout(&heads(&set)).unwrap();
        assert_eq!((m.name.as_str(), m.size), ("Film.mkv", 9_001));
        assert_eq!(read(&set, &m), video);
        let numbers: Vec<_> = set.iter().map(|v| volume_number(v)).collect();
        assert_eq!(numbers, [Some(0), Some(1), Some(2), Some(3), Some(4)]);
    }

    #[test]
    fn single_volume_archives_work() {
        let video = data(500);
        for set in [
            rar4_set("a.mkv", &video, 1_000),
            rar5_set("a.mkv", &video, 1_000, 0, false),
        ] {
            let m = layout(&heads(&set)).unwrap();
            assert_eq!(read(&set, &m), video);
        }
    }

    #[test]
    fn refuses_what_cannot_be_read_in_place() {
        let video = data(5_000);
        let set = rar5_set("a.mkv", &video, 2_000, 3, false);
        assert_eq!(layout(&heads(&set)).unwrap_err(), "compressed archive");
        let set = rar5_set("a.mkv", &video, 2_000, 0, true);
        assert_eq!(layout(&heads(&set)).unwrap_err(), "encrypted archive");

        let set = rar4_set("a.mkv", &video, 2_000);
        // Wrong order, a missing volume at the end, a missing one in the middle.
        let swapped = [&set[1][..], &set[0][..], &set[2][..]];
        assert!(layout(&swapped).is_err());
        assert_eq!(
            layout(&[&set[0][..], &set[1][..]]).unwrap_err(),
            "volumes missing at the end"
        );
        // A header damaged by a missing article (zeros) fails its checksum.
        let mut broken = set[1].clone();
        broken[RAR4_MAGIC.len() + 15] ^= 0xFF;
        let damaged = [&set[0][..], &broken[..], &set[2][..]];
        assert!(layout(&damaged).unwrap_err().contains("checksum"));
        // A head cut before the member header.
        assert_eq!(
            layout(&[&set[0][..20]]).unwrap_err(),
            "header beyond the volume head"
        );
        assert_eq!(layout(&[b"not a rar"]).unwrap_err(), "not a RAR volume");
    }
}
