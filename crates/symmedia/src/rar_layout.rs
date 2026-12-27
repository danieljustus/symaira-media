//! Where the stored member of a RAR set lies in its volumes, so playback can read it straight
//! from the volumes while they download (D99, D100). Headers only: no decompression, nothing
//! written. A set qualifies when it holds exactly one member, stored (method "store", as
//! release groups pack video), spread over the volumes in order. Every header is CRC-checked,
//! so a volume in the wrong place or a missing article in a header refuses the set instead of
//! yielding wrong bytes.
//!
//! A set with the password its NZB names qualifies too: the key derivation and the AES-CBC
//! functions come from `unrar-rs` (fixed-size inputs, not its archive parser, which stays in
//! the helper, D94). The member is one CBC stream over the concatenated packed parts, so any
//! block decrypts from itself and the 16 cipher bytes before it ([`Cipher::read_at`]).

use std::borrow::Cow;
use std::io;

use sha2::{Digest, Sha256};
use unrar_rs::{KdfCache, MemberCipherKey, PasswordCheck, check_member_password};

use crate::yenc::crc32;

/// Bytes at the start of a volume this module needs at most to find its member header.
pub const HEAD: usize = 64 << 10;
/// An encrypted set and no password to try.
pub const NO_PASSWORD: &str = "encrypted archive without a password";
/// An encrypted set none of the post's passwords opens.
pub const WRONG_PASSWORD: &str = "wrong password for the archive";
/// Highest RAR5 key derivation count (2^n) accepted: a crafted header must not cost minutes
/// of CPU. RAR writes 2^15.
const MAX_KDF_LG2: u8 = 20;
/// AES block size.
const BLOCK: usize = 16;
/// Most one decrypting read takes at once.
const MAX_READ: u64 = 1 << 20;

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
    /// Plain size.
    pub size: u64,
    /// The packed bytes; for an encrypted member their sum is `size` rounded up to 16.
    pub pieces: Vec<Piece>,
    pub cipher: Option<Cipher>,
}

/// Key and start vector of a member's CBC stream.
#[derive(Clone, PartialEq, Eq)]
pub struct Cipher {
    key: MemberCipherKey,
    iv: [u8; BLOCK],
}

/// Key material: never printed.
impl std::fmt::Debug for Cipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cipher")
    }
}

impl Cipher {
    fn decrypt(&self, preceding: &[u8; BLOCK], data: &mut [u8]) -> io::Result<()> {
        self.key
            .decrypt_range(preceding, data)
            .map_err(|e| io::Error::other(e.to_string()))
    }

    /// Plain bytes of the member at `offset`, at most up to where `raw` had to stop. `raw`
    /// reads the packed stream and says whether what it gave is a gap (bytes no server has).
    /// A block that a gap touches, itself or through the block before it, reads as zeros.
    pub fn read_at(
        &self,
        size: u64,
        offset: u64,
        buf: &mut [u8],
        mut raw: impl FnMut(u64, &mut [u8]) -> io::Result<(usize, bool)>,
    ) -> io::Result<usize> {
        if offset >= size || buf.is_empty() {
            return Ok(0);
        }
        let block = BLOCK as u64;
        let start = offset / block * block;
        // The cipher block before the range is its start vector.
        let lead = if start == 0 { 0 } else { BLOCK };
        let from = start - lead as u64;
        let end = offset
            .saturating_add((buf.len() as u64).min(MAX_READ))
            .min(size)
            .next_multiple_of(block);
        let mut data = vec![0u8; (end - from) as usize];
        let mut gaps = Vec::new();
        let mut have = 0;
        // At least the first block of the range; more only as far as it comes at once.
        while have < lead + BLOCK {
            let (n, gap) = raw(from + have as u64, &mut data[have..])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "packed data shorter than the member",
                ));
            }
            if gap {
                gaps.push((have, have + n));
            }
            have += n;
        }
        data.truncate(have / BLOCK * BLOCK);
        let mut preceding = self.iv;
        if lead > 0 {
            preceding.copy_from_slice(&data[..BLOCK]);
        }
        self.decrypt(&preceding, &mut data[lead..])?;
        for (a, b) in gaps {
            let first = (a / BLOCK * BLOCK).max(lead);
            let last = (((b - 1) / BLOCK + 2) * BLOCK).min(data.len());
            if first < last {
                data[first..last].fill(0);
            }
        }
        let skip = lead + (offset - start) as usize;
        let n = (data.len() - skip)
            .min(buf.len())
            .min(usize::try_from(size - offset).unwrap_or(usize::MAX));
        buf[..n].copy_from_slice(&data[skip..skip + n]);
        Ok(n)
    }
}

/// The passwords a post names, with the keys derived from them for one set.
pub struct Keys {
    passwords: Vec<String>,
    cache: KdfCache,
}

impl Keys {
    pub fn new(passwords: &[String]) -> Self {
        Self {
            passwords: passwords.to_vec(),
            cache: KdfCache::new(),
        }
    }
}

/// A RAR volume by its signature.
pub fn is_rar(head: &[u8]) -> bool {
    head.starts_with(RAR4_MAGIC) || head.starts_with(RAR5_MAGIC)
}

/// RAR5 volume number from the main header: 0 for the first volume, `None` for RAR4 or when
/// the head does not parse.
pub fn volume_number(head: &[u8], keys: &Keys) -> Option<u64> {
    if !head.starts_with(RAR5_MAGIC) {
        return None;
    }
    let (mut pos, key) = rar5_open(head, keys).ok()?;
    loop {
        let header = rar5_header(head, pos, key.as_ref()).ok()?;
        if header.block.kind == 1 {
            return Some(header.block.volume.unwrap_or(0));
        }
        pos = header.next()?;
    }
}

/// Why the passwords of a post cannot open this volume, when its head alone makes that
/// certain: no password at all, or each one contradicts what the headers state.
pub fn password_refusal(head: &[u8], keys: &Keys) -> Option<&'static str> {
    match entry(head, keys) {
        Err(e) => [NO_PASSWORD, WRONG_PASSWORD].into_iter().find(|p| e == *p),
        Ok(_) => None,
    }
}

/// The member as the first volume of a set starts it.
fn opening(head: &[u8], keys: &Keys) -> Result<Entry, String> {
    let first = entry(head, keys)?;
    if first.split_before {
        return Err("the first volume continues an earlier one".into());
    }
    if first.directory {
        return Err("the archive starts with a folder".into());
    }
    if !first.stored {
        return Err("compressed archive".into());
    }
    Ok(first)
}

/// Places in a set of `n` volumes whose heads tell where the member lies in all of them. RAR
/// cuts volumes of one size, so each is like the one before it; only the first and the last
/// differ, and from 128 on RAR5 writes the volume number in two bytes.
pub fn telling(n: usize) -> Vec<usize> {
    let inner = [0, 1, 128].into_iter().filter(|i| i + 1 < n);
    inner.chain(n.checked_sub(1)).collect()
}

/// [`layout`] of a set of `n` volumes from the heads of the [`telling`] ones, so that playing
/// does not wait for the heads of hundreds (up to 677 were seen, 490 MB of first articles). The
/// size of the member proves it: the parts have to add up to it exactly. `None` when they do
/// not or the set names no size: then every head is needed. An error says that the first volume
/// already rules the set out. [`continues`] checks the others as they come.
pub fn expect(n: usize, heads: &[&[u8]], keys: &Keys) -> Result<Option<Member>, String> {
    let at = telling(n);
    let first = opening(heads.first().ok_or("no volumes")?, keys)?;
    let in_place = |(i, head): (&usize, &&[u8])| {
        volume_number(head, keys).is_none_or(|number| number == *i as u64)
    };
    if first.unpacked.is_none() || at.len() != heads.len() || !at.iter().zip(heads).all(in_place) {
        return Ok(None);
    }
    let like: Vec<&[u8]> = (0..n)
        .map(|i| heads[at.partition_point(|&t| t <= i) - 1])
        .collect();
    Ok(layout(&like, keys).ok())
}

/// Whether the head of volume `i` holds what [`expect`] assumed of it.
pub fn continues(member: &Member, i: usize, head: &[u8], keys: &Keys) -> Result<(), String> {
    let e = entry(head, keys)?;
    let as_expected = member
        .pieces
        .get(i)
        .is_some_and(|p| (p.offset, p.len) == (e.data_offset, e.data_len))
        && e.split_before == (i > 0)
        && e.stored
        && e.name == member.name
        && e.ciphers.is_empty() == member.cipher.is_none()
        && volume_number(head, keys).is_none_or(|number| number == i as u64);
    as_expected
        .then_some(())
        .ok_or_else(|| format!("volume {} is not like the others", i + 1))
}

/// The member of a set from the heads of its volumes in order (each up to [`HEAD`] bytes).
pub fn layout(heads: &[&[u8]], keys: &Keys) -> Result<Member, String> {
    let head = heads.first().ok_or("no volumes")?;
    let first = opening(head, keys)?;
    let encrypted = !first.ciphers.is_empty();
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
        let e = entry(head, keys).map_err(|m| format!("volume {}: {m}", i + 1))?;
        if !e.split_before || e.name != first.name {
            return Err(format!("volume {} does not continue the member", i + 1));
        }
        if e.ciphers.is_empty() == encrypted || !e.stored {
            return Err(format!("volume {}: not stored like the first", i + 1));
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
    let packed = pieces
        .iter()
        .try_fold(0u64, |sum, p| sum.checked_add(p.len))
        .ok_or("stored size does not match the member")?;
    let size = if encrypted {
        first.unpacked.ok_or("an encrypted member without a size")?
    } else {
        packed
    };
    let expected = if encrypted {
        size.checked_next_multiple_of(BLOCK as u64)
    } else {
        first.unpacked.or(Some(packed))
    };
    if expected != Some(packed) {
        return Err("stored size does not match the member".into());
    }
    let cipher = encrypted.then(|| choose(&first, head)).transpose()?;
    Ok(Member {
        name: first.name,
        size,
        pieces,
        cipher,
    })
}

/// The candidate that opens the member. Where the headers carry no password check, the first
/// bytes of a video tell which password was right.
fn choose(first: &Entry, head: &[u8]) -> Result<Cipher, String> {
    let fallback = first.ciphers.first().cloned().ok_or(NO_PASSWORD)?;
    if first.verified {
        return Ok(fallback);
    }
    let at = usize::try_from(first.data_offset).unwrap_or(usize::MAX);
    let Some(start) = head.get(at..at.saturating_add(BLOCK)) else {
        return Ok(fallback);
    };
    let opens = first.ciphers.iter().find(|c| {
        let mut plain = [0u8; BLOCK];
        plain.copy_from_slice(start);
        c.decrypt(&c.iv, &mut plain).is_ok() && crate::usenet_engine::sniff(&plain).is_some()
    });
    let video = first.name.rsplit_once('.').is_some_and(|(_, x)| {
        ["mkv", "mp4", "m4v", "mov", "avi"]
            .iter()
            .any(|v| x.eq_ignore_ascii_case(v))
    });
    match opens {
        Some(c) => Ok(c.clone()),
        None if video => Err(WRONG_PASSWORD.into()),
        None => Ok(fallback),
    }
}

/// The first member header of one volume.
struct Entry {
    name: String,
    directory: bool,
    stored: bool,
    split_before: bool,
    split_after: bool,
    data_offset: u64,
    data_len: u64,
    /// Whole member size, when the header gives it.
    unpacked: Option<u64>,
    /// Empty for a plain member, else what each password not yet ruled out would use.
    ciphers: Vec<Cipher>,
    /// The headers confirmed the password.
    verified: bool,
}

fn entry(head: &[u8], keys: &Keys) -> Result<Entry, String> {
    if head.starts_with(RAR5_MAGIC) {
        rar5_entry(head, keys)
    } else if head.starts_with(RAR4_MAGIC) {
        rar4_entry(head, keys)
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

fn array_at<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N], String> {
    at.checked_add(N)
        .and_then(|end| b.get(at..end))
        .and_then(|s| s.try_into().ok())
        .ok_or_else(short)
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

/// One RAR4 header from its CRC on (decrypted when headers are) and where its data starts.
fn rar4_header<'a>(
    head: &'a [u8],
    pos: usize,
    keys: &Keys,
    password: Option<&str>,
) -> Result<(Cow<'a, [u8]>, usize), String> {
    let (bytes, data_at) = match password {
        None => {
            let size = usize::from(u16_at(head, pos + 5)?);
            if size < 7 {
                return Err("broken header".into());
            }
            let bytes = head.get(pos..pos + size).ok_or_else(short)?;
            (Cow::Borrowed(bytes), pos + size)
        }
        // Each encrypted header follows its 8-byte salt and is padded to whole blocks.
        Some(password) => {
            let salt: [u8; 8] = array_at(head, pos)?;
            let (key, iv) = keys.cache.derive_key_rar4(password, Some(&salt));
            let cipher = Cipher {
                key: MemberCipherKey::Aes128(key),
                iv,
            };
            let mut first: [u8; BLOCK] = array_at(head, pos + 8)?;
            cipher.decrypt(&iv, &mut first).map_err(|e| e.to_string())?;
            let size = usize::from(u16::from_le_bytes([first[5], first[6]]));
            let padded = size.next_multiple_of(BLOCK);
            if size < 7 || padded > HEAD {
                return Err("header checksum mismatch".into());
            }
            let mut bytes = head
                .get(pos + 8..pos + 8 + padded)
                .ok_or_else(short)?
                .to_vec();
            cipher.decrypt(&iv, &mut bytes).map_err(|e| e.to_string())?;
            bytes.truncate(size);
            (Cow::Owned(bytes), pos + 8 + padded)
        }
    };
    if (crc32(&bytes[2..]) & 0xFFFF) as u16 != u16_at(&bytes, 0)? {
        return Err("header checksum mismatch".into());
    }
    Ok((bytes, data_at))
}

fn rar4_entry(head: &[u8], keys: &Keys) -> Result<Entry, String> {
    let mut pos = RAR4_MAGIC.len();
    // With encrypted headers: after the main header, and the password that opened the first.
    let mut hidden = false;
    let mut password: Option<&str> = None;
    loop {
        if hidden && password.is_none() {
            // Whether the salt and one block are there at all, before blaming a password.
            array_at::<24>(head, pos)?;
            password = keys
                .passwords
                .iter()
                .find(|p| rar4_header(head, pos, keys, Some(p)).is_ok())
                .map(String::as_str);
            if password.is_none() {
                return Err(WRONG_PASSWORD.into());
            }
        }
        let (header, data_at) = rar4_header(head, pos, keys, password)?;
        let kind = *header.get(2).ok_or_else(short)?;
        let flags = u16_at(&header, 3)?;
        match kind {
            0x74 => {
                let body = header.get(7..).ok_or_else(short)?;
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
                let mut ciphers = Vec::new();
                if flags & 0x0004 != 0 {
                    // Versions before 2.9 use ciphers of their own.
                    if body.get(17).is_none_or(|v| *v < 29) {
                        return Err("encrypted with an old RAR cipher".into());
                    }
                    let salt = if flags & 0x0400 != 0 {
                        Some(array_at::<8>(body, name_at + name_len)?)
                    } else {
                        None
                    };
                    let candidates: Vec<&str> = match password {
                        Some(p) => vec![p],
                        None => keys.passwords.iter().map(String::as_str).collect(),
                    };
                    for p in candidates {
                        let (key, iv) = keys.cache.derive_key_rar4(p, salt.as_ref());
                        ciphers.push(Cipher {
                            key: MemberCipherKey::Aes128(key),
                            iv,
                        });
                    }
                    if ciphers.is_empty() {
                        return Err(NO_PASSWORD.into());
                    }
                }
                return Ok(Entry {
                    name: name_of(name),
                    directory: flags & 0x00E0 == 0x00E0,
                    stored: body.get(18) == Some(&0x30),
                    split_before: flags & 0x0001 != 0,
                    split_after: flags & 0x0002 != 0,
                    data_offset: data_at as u64,
                    data_len: pack,
                    unpacked: Some(unp),
                    verified: password.is_some() || ciphers.is_empty(),
                    ciphers,
                });
            }
            0x7b => return Err("no member".into()),
            _ => {
                if kind == 0x73 && flags & 0x0080 != 0 {
                    if keys.passwords.is_empty() {
                        return Err(NO_PASSWORD.into());
                    }
                    hidden = true;
                }
                let add = if flags & LONG_BLOCK != 0 {
                    u32_at(&header, 7)? as usize
                } else {
                    0
                };
                pos = data_at.checked_add(add).ok_or_else(short)?;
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
    /// End of the header.
    end: usize,
    extra: usize,
    data: u64,
    volume: Option<u64>,
}

/// A header as parsed: its bytes (decrypted when headers are), the block in them and where
/// its data area starts in the volume.
struct Header<'a> {
    bytes: Cow<'a, [u8]>,
    block: Block,
    data_at: usize,
}

impl Header<'_> {
    fn next(&self) -> Option<usize> {
        usize::try_from(self.block.data)
            .ok()?
            .checked_add(self.data_at)
    }
}

/// The header at `pos`; with `key`, an IV and the encrypted header padded to whole blocks.
fn rar5_header<'a>(
    head: &'a [u8],
    pos: usize,
    key: Option<&[u8; 32]>,
) -> Result<Header<'a>, String> {
    let Some(key) = key else {
        let block = rar5_block(head, pos)?;
        let data_at = block.end;
        return Ok(Header {
            bytes: Cow::Borrowed(head),
            block,
            data_at,
        });
    };
    let iv: [u8; BLOCK] = array_at(head, pos)?;
    let cipher = Cipher {
        key: MemberCipherKey::Aes256(*key),
        iv,
    };
    let mut first: [u8; BLOCK] = array_at(head, pos + BLOCK)?;
    cipher.decrypt(&iv, &mut first).map_err(|e| e.to_string())?;
    let mut at = 4;
    let size = usize::try_from(vint(&first, &mut at)?).map_err(|_| short())?;
    let total = at.checked_add(size).filter(|t| *t <= HEAD);
    let padded = total
        .ok_or("header checksum mismatch")?
        .next_multiple_of(BLOCK);
    let body = pos + BLOCK;
    let mut bytes = head.get(body..body + padded).ok_or_else(short)?.to_vec();
    cipher.decrypt(&iv, &mut bytes).map_err(|e| e.to_string())?;
    let block = rar5_block(&bytes, 0)?;
    Ok(Header {
        bytes: Cow::Owned(bytes),
        block,
        data_at: body + padded,
    })
}

/// A RAR5 password check value, when its own checksum holds.
fn check_value(b: &[u8], at: usize) -> Result<Option<[u8; 12]>, String> {
    let check: [u8; 12] = array_at(b, at)?;
    Ok((Sha256::digest(&check[..8])[..4] == check[8..]).then_some(check))
}

/// The KDF count of an encryption record, refused when it would cost too much.
fn kdf_count(b: &[u8], at: usize) -> Result<u8, String> {
    match b.get(at) {
        Some(n) if *n <= MAX_KDF_LG2 => Ok(*n),
        Some(_) => Err("the archive asks for too costly a key derivation".into()),
        None => Err(short()),
    }
}

/// Where the headers after the signature start, and the key when they are encrypted.
fn rar5_open(head: &[u8], keys: &Keys) -> Result<(usize, Option<[u8; 32]>), String> {
    let start = RAR5_MAGIC.len();
    let block = rar5_block(head, start)?;
    if block.kind != 4 {
        return Ok((start, None));
    }
    let mut p = block.fields;
    if vint(head, &mut p)? != 0 {
        return Err("encrypted with an unknown RAR cipher".into());
    }
    let flags = vint(head, &mut p)?;
    let count = kdf_count(head, p)?;
    let salt: [u8; 16] = array_at(head, p + 1)?;
    let check = if flags & 0x1 != 0 {
        check_value(head, p + 17)?
    } else {
        None
    };
    if keys.passwords.is_empty() {
        return Err(NO_PASSWORD.into());
    }
    let pos = usize::try_from(block.data)
        .ok()
        .and_then(|d| d.checked_add(block.end))
        .ok_or_else(short)?;
    // Whether the IV and one block are there at all, before blaming a password.
    array_at::<32>(head, pos)?;
    for password in &keys.passwords {
        let found = check_member_password(&keys.cache, password, &salt, count, check.as_ref());
        if found == PasswordCheck::Wrong {
            continue;
        }
        let key = keys
            .cache
            .derive_key_rar5(password, &salt, count)
            .map_err(|e| e.to_string())?;
        match rar5_header(head, pos, Some(&key)) {
            Ok(_) => return Ok((pos, Some(key))),
            Err(e) if found == PasswordCheck::Verified => return Err(e),
            Err(_) => {}
        }
    }
    Err(WRONG_PASSWORD.into())
}

/// The candidates of a file encryption record (version, flags, KDF count, salt, IV and the
/// check value) and whether the check confirmed one.
fn rar5_ciphers(record: &[u8], keys: &Keys) -> Result<(Vec<Cipher>, bool), String> {
    let mut p = 0;
    if vint(record, &mut p)? != 0 {
        return Err("encrypted with an unknown RAR cipher".into());
    }
    let flags = vint(record, &mut p)?;
    let count = kdf_count(record, p)?;
    let salt: [u8; 16] = array_at(record, p + 1)?;
    let iv: [u8; BLOCK] = array_at(record, p + 17)?;
    let check = if flags & 0x1 != 0 {
        check_value(record, p + 33)?
    } else {
        None
    };
    if keys.passwords.is_empty() {
        return Err(NO_PASSWORD.into());
    }
    let mut ciphers = Vec::new();
    for password in &keys.passwords {
        let found = check_member_password(&keys.cache, password, &salt, count, check.as_ref());
        if found == PasswordCheck::Wrong {
            continue;
        }
        let key = keys
            .cache
            .derive_key_rar5(password, &salt, count)
            .map_err(|e| e.to_string())?;
        ciphers.push(Cipher {
            key: MemberCipherKey::Aes256(key),
            iv,
        });
        if found == PasswordCheck::Verified {
            return Ok((ciphers, true));
        }
    }
    if ciphers.is_empty() {
        return Err(WRONG_PASSWORD.into());
    }
    Ok((ciphers, false))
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

fn rar5_entry(head: &[u8], keys: &Keys) -> Result<Entry, String> {
    let (mut pos, key) = rar5_open(head, keys)?;
    loop {
        let header = rar5_header(head, pos, key.as_ref())?;
        let (bytes, block) = (&header.bytes[..], &header.block);
        match block.kind {
            2 => {
                let mut p = block.fields;
                let file_flags = vint(bytes, &mut p)?;
                let unpacked = vint(bytes, &mut p)?;
                let _attributes = vint(bytes, &mut p)?;
                if file_flags & 0x2 != 0 {
                    p += 4; // mtime
                }
                if file_flags & 0x4 != 0 {
                    p += 4; // data CRC32
                }
                let compression = vint(bytes, &mut p)?;
                let _host = vint(bytes, &mut p)?;
                let name_len = usize::try_from(vint(bytes, &mut p)?).map_err(|_| short())?;
                let name = p
                    .checked_add(name_len)
                    .and_then(|end| bytes.get(p..end))
                    .ok_or_else(short)?;
                // Extra records: size, type, ...; type 1 is file encryption.
                let mut ciphers = Vec::new();
                let mut verified = true;
                let mut r = block.end - block.extra;
                while r < block.end {
                    let start = r;
                    let size = usize::try_from(vint(bytes, &mut r)?).map_err(|_| short())?;
                    let next = r.checked_add(size).ok_or_else(short)?;
                    let kind = vint(bytes, &mut r)?;
                    if next <= start || next > block.end || r > next {
                        return Err("broken header".into());
                    }
                    if kind == 1 {
                        (ciphers, verified) = rar5_ciphers(&bytes[r..next], keys)?;
                    }
                    r = next;
                }
                return Ok(Entry {
                    name: String::from_utf8_lossy(name).into_owned(),
                    directory: file_flags & 0x1 != 0,
                    stored: (compression >> 7) & 0x7 == 0,
                    split_before: block.flags & 0x08 != 0,
                    split_after: block.flags & 0x10 != 0,
                    data_offset: header.data_at as u64,
                    data_len: block.data,
                    unpacked: (file_flags & 0x8 == 0).then_some(unpacked),
                    ciphers,
                    verified,
                });
            }
            5 => return Err("no member".into()),
            _ => pos = header.next().ok_or_else(short)?,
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
    use std::path::Path;

    use super::testing::{rar4_set, rar5_set};
    use super::*;

    fn data(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 + i / 97) as u8).collect()
    }

    fn heads(volumes: &[Vec<u8>]) -> Vec<&[u8]> {
        volumes.iter().map(|v| &v[..v.len().min(HEAD)]).collect()
    }

    fn plain(heads: &[&[u8]]) -> Result<Member, String> {
        layout(heads, &Keys::new(&[]))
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

    /// The heads of the volumes that tell the layout of the whole set.
    fn few(volumes: &[Vec<u8>]) -> Vec<&[u8]> {
        let all = heads(volumes);
        telling(all.len()).into_iter().map(|i| all[i]).collect()
    }

    #[test]
    fn a_few_heads_tell_where_a_whole_set_lies() {
        assert!(telling(0).is_empty());
        assert_eq!(telling(1), [0]);
        assert_eq!(telling(3), [0, 1, 2]);
        assert_eq!(telling(129), [0, 1, 128]);
        assert_eq!(telling(677), [0, 1, 128, 676]);
        let video = data(140 * 50 - 7);
        let none = Keys::new(&[]);
        for mut set in [
            rar4_set("a.mkv", &video, 50),
            rar5_set("a.mkv", &video, 50, 0, false),
        ] {
            let all = plain(&heads(&set)).unwrap();
            assert_eq!((set.len(), few(&set).len()), (140, 4));
            let member = expect(140, &few(&set), &none).unwrap().unwrap();
            assert_eq!(member, all);
            assert_eq!(read(&set, &member), video);
            for (i, head) in heads(&set).iter().enumerate() {
                continues(&member, i, head, &none).unwrap();
            }
            // Heads of a set with one volume more or less, or of another order, prove nothing.
            assert_eq!(expect(139, &few(&set), &none), Ok(None));
            assert_eq!(expect(141, &few(&set), &none), Ok(None));
            let mut swapped = few(&set);
            swapped.swap(1, 2);
            let same = expect(140, &swapped, &none).unwrap();
            assert!(
                same.is_none() || is_rar4(&set[0]),
                "RAR5 numbers its volumes"
            );
            // A volume that is not like the others is found when its head comes.
            let other = rar4_set("b.mkv", &video, 50).swap_remove(7);
            assert!(continues(&member, 7, &other, &none).is_err());
            assert!(continues(&member, 7, &set[8][..20], &none).is_err());
            set[7] = set[139].clone();
            assert!(continues(&member, 7, &set[7], &none).is_err());
        }
        // What the first volume rules out needs no other.
        let packed = rar5_set("a.mkv", &video, 50, 3, false);
        assert_eq!(
            expect(140, &few(&packed), &none).unwrap_err(),
            "compressed archive"
        );
    }

    fn is_rar4(volume: &[u8]) -> bool {
        volume.starts_with(RAR4_MAGIC)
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
        let m = plain(&heads(&set)).unwrap();
        assert_eq!(m.name, "Film.2026.mkv");
        assert_eq!(m.size, 10_000);
        assert_eq!(read(&set, &m), video);
        assert!(is_rar(&set[2]));
        assert_eq!(volume_number(&set[2], &Keys::new(&[])), None);
    }

    #[test]
    fn rar5_set_maps_to_the_member() {
        let video = data(9_001);
        let set = rar5_set("Film.mkv", &video, 2_000, 0, false);
        assert_eq!(set.len(), 5);
        assert_eq!(unrar(&set), ("Film.mkv".to_owned(), video.clone()));
        let m = plain(&heads(&set)).unwrap();
        assert_eq!((m.name.as_str(), m.size), ("Film.mkv", 9_001));
        assert_eq!(read(&set, &m), video);
        let none = Keys::new(&[]);
        let numbers: Vec<_> = set.iter().map(|v| volume_number(v, &none)).collect();
        assert_eq!(numbers, [Some(0), Some(1), Some(2), Some(3), Some(4)]);
    }

    #[test]
    fn single_volume_archives_work() {
        let video = data(500);
        for set in [
            rar4_set("a.mkv", &video, 1_000),
            rar5_set("a.mkv", &video, 1_000, 0, false),
        ] {
            let m = plain(&heads(&set)).unwrap();
            assert_eq!(read(&set, &m), video);
        }
    }

    #[test]
    fn refuses_what_cannot_be_read_in_place() {
        let video = data(5_000);
        let set = rar5_set("a.mkv", &video, 2_000, 3, false);
        assert_eq!(plain(&heads(&set)).unwrap_err(), "compressed archive");
        let set = rar5_set("a.mkv", &video, 2_000, 0, true);
        assert_eq!(plain(&heads(&set)).unwrap_err(), NO_PASSWORD);

        let set = rar4_set("a.mkv", &video, 2_000);
        // Wrong order, a missing volume at the end, a missing one in the middle.
        let swapped = [&set[1][..], &set[0][..], &set[2][..]];
        assert!(plain(&swapped).is_err());
        assert_eq!(
            plain(&[&set[0][..], &set[1][..]]).unwrap_err(),
            "volumes missing at the end"
        );
        // A header damaged by a missing article (zeros) fails its checksum.
        let mut broken = set[1].clone();
        broken[RAR4_MAGIC.len() + 15] ^= 0xFF;
        let damaged = [&set[0][..], &broken[..], &set[2][..]];
        assert!(plain(&damaged).unwrap_err().contains("checksum"));
        // A head cut before the member header.
        assert_eq!(
            plain(&[&set[0][..20]]).unwrap_err(),
            "header beyond the volume head"
        );
        assert_eq!(plain(&[b"not a rar"]).unwrap_err(), "not a RAR volume");
    }

    /// A set RARLAB's `rar` wrote (provenance in the fixtures README).
    fn fixture(set: &str) -> Vec<Vec<u8>> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rar");
        (1..)
            .map_while(|n| std::fs::read(dir.join(format!("{set}.part{n}.rar"))).ok())
            .collect()
    }

    /// The film the fixtures hold, whole or its first 60,001 bytes.
    fn film(len: usize) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/keyframes_2s.mkv");
        let mut film = std::fs::read(path).unwrap();
        film.truncate(len);
        film
    }

    /// The packed stream of a member; bytes in `gap` are on no server.
    fn packed<'a>(
        volumes: &'a [Vec<u8>],
        m: &'a Member,
        gap: std::ops::Range<u64>,
    ) -> impl FnMut(u64, &mut [u8]) -> std::io::Result<(usize, bool)> + 'a {
        let all = read(volumes, m);
        let mut ends = Vec::new();
        let mut end = 0;
        for p in &m.pieces {
            end += p.len;
            ends.push(end);
        }
        move |at, buf| {
            // Stop at every volume seam and at the edges of the gap, as the engine does.
            let seam = ends.iter().copied().find(|e| *e > at).unwrap_or(at);
            let (limit, missing) = if gap.contains(&at) {
                (seam.min(gap.end), true)
            } else if at < gap.start {
                (seam.min(gap.start), false)
            } else {
                (seam, false)
            };
            let n = buf.len().min((limit - at) as usize);
            if missing {
                buf[..n].fill(0);
            } else {
                buf[..n].copy_from_slice(&all[at as usize..at as usize + n]);
            }
            Ok((n, missing))
        }
    }

    /// `len` plain bytes at `offset`, read as often as it takes.
    fn decrypted(
        volumes: &[Vec<u8>],
        m: &Member,
        gap: std::ops::Range<u64>,
        offset: u64,
        len: usize,
    ) -> Vec<u8> {
        let cipher = m.cipher.as_ref().unwrap();
        let mut raw = packed(volumes, m, gap);
        let mut out = vec![0u8; len];
        let mut have = 0;
        while have < len {
            let n = cipher
                .read_at(m.size, offset + have as u64, &mut out[have..], &mut raw)
                .unwrap();
            if n == 0 {
                break;
            }
            have += n;
        }
        out.truncate(have);
        out
    }

    const SETS: [(&str, &str, usize); 4] = [
        ("rar5-hp", "geheim123", 415_098),
        ("rar5-p", "geheim123", 60_001),
        ("rar4-p", "Schlüssel-Ärger", 60_001),
        ("rar4-hp", "geheim123", 60_001),
    ];

    /// The decrypted member equals the original at every kind of boundary; the right
    /// password is found among wrong ones.
    #[test]
    fn encrypted_sets_decrypt_at_any_offset() {
        for (set, password, len) in SETS {
            let volumes = fixture(set);
            assert!(volumes.len() >= 3, "{set}: {}", volumes.len());
            let passwords = ["falsch".to_owned(), password.to_owned()];
            let keys = Keys::new(&passwords);
            let m = layout(&heads(&volumes), &keys).unwrap_or_else(|e| panic!("{set}: {e}"));
            let original = film(len);
            assert_eq!((m.name.as_str(), m.size), ("Film.mkv", len as u64), "{set}");
            let total: u64 = m.pieces.iter().map(|p| p.len).sum();
            assert_eq!(total, m.size.next_multiple_of(16), "{set}");
            let seams: Vec<u64> = m
                .pieces
                .iter()
                .scan(0, |end, p| {
                    *end += p.len;
                    Some(*end)
                })
                .collect();
            assert!(
                seams.iter().any(|s| s % 16 != 0),
                "{set}: parts end inside a block"
            );
            assert!(decrypted(&volumes, &m, 0..0, 0, len) == original, "{set}");
            let mut ranges = vec![
                (0, 1),
                (1, 16),
                (15, 2),
                (16, 16),
                (len - 1, 1),
                (len - 17, 40),
            ];
            for seam in &seams[..seams.len() - 1] {
                let seam = *seam as usize;
                for from in [seam - 17, seam - 16, seam - 1, seam, seam + 1, seam + 15] {
                    ranges.push((from.min(len - 1), 33));
                }
            }
            let mut random = 7u64;
            for _ in 0..200 {
                random = random
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                ranges.push(((random >> 20) as usize % len, (random >> 50) as usize + 1));
            }
            for (offset, want) in ranges {
                let end = (offset + want).min(len);
                assert!(
                    decrypted(&volumes, &m, 0..0, offset as u64, want) == original[offset..end],
                    "{set}: {want} bytes at {offset}"
                );
            }
            // Past the end: nothing, never the padding.
            assert!(decrypted(&volumes, &m, 0..0, m.size, 16).is_empty());
            let numbers = volumes.iter().map(|v| volume_number(v, &keys));
            if set.starts_with("rar5") {
                assert!(
                    numbers.enumerate().all(|(i, n)| n == Some(i as u64)),
                    "{set}"
                );
            }
        }
    }

    /// A block a gap touches, itself or through the block before it, reads as zeros.
    #[test]
    fn a_gap_reads_as_zeros_never_as_garbage() {
        for (set, password, len) in SETS {
            let volumes = fixture(set);
            let passwords = [password.to_owned()];
            let m = layout(&heads(&volumes), &Keys::new(&passwords)).unwrap();
            let original = film(len);
            let seam = m.pieces[0].len;
            for gap in [1_000..1_001, 4_096..4_200, seam - 3..seam + 5, 0..40] {
                let zeros = (gap.start / 16 * 16) as usize..((gap.end - 1) / 16 + 2) as usize * 16;
                let mut expected = original.clone();
                expected[zeros.start..zeros.end.min(len)].fill(0);
                assert!(
                    decrypted(&volumes, &m, gap.clone(), 0, len) == expected,
                    "{set}: gap {gap:?}"
                );
                // A read that starts just behind the gap sees it through the block before.
                let from = zeros.start + 16;
                assert!(
                    decrypted(&volumes, &m, gap.clone(), from as u64, 64)
                        == expected[from..from + 64],
                    "{set}: from {from}"
                );
            }
        }
    }

    #[test]
    fn passwords_that_do_not_open_the_set_are_named() {
        for (set, _, _) in SETS {
            let volumes = fixture(set);
            let wrong = ["falsch".to_owned()];
            for head in heads(&volumes) {
                assert_eq!(
                    password_refusal(head, &Keys::new(&[])),
                    Some(NO_PASSWORD),
                    "{set}"
                );
                // RAR4 files carry no check value: only encrypted headers can tell there.
                let certain = set != "rar4-p";
                assert_eq!(
                    password_refusal(head, &Keys::new(&wrong)),
                    certain.then_some(WRONG_PASSWORD),
                    "{set}"
                );
            }
            assert_eq!(plain(&heads(&volumes)).unwrap_err(), NO_PASSWORD, "{set}");
            assert_eq!(
                layout(&heads(&volumes), &Keys::new(&wrong)).unwrap_err(),
                WRONG_PASSWORD,
                "{set}"
            );
        }
        let volumes = fixture("rar5-m3");
        let passwords = ["geheim123".to_owned()];
        assert_eq!(
            layout(&heads(&volumes), &Keys::new(&passwords)).unwrap_err(),
            "compressed archive"
        );
    }

    /// Damaged or cut heads of encrypted sets are refused, never a panic.
    #[test]
    fn broken_encrypted_heads_are_refused() {
        for (set, password, _) in SETS {
            let head = fixture(set).swap_remove(0);
            let head = &head[..400.min(head.len())];
            let passwords = [password.to_owned()];
            let keys = Keys::new(&passwords);
            for cut in 0..160 {
                assert!(layout(&[&head[..cut]], &keys).is_err(), "{set}: {cut}");
            }
            for at in 0..160 {
                let mut broken = head.to_vec();
                broken[at] ^= 0xA5;
                let _ = layout(&[&broken], &keys);
                let _ = volume_number(&broken, &keys);
            }
        }
    }
}
