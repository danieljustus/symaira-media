//! Watching a film while the built-in Usenet engine downloads it (D99).
//!
//! A download's film is either a plain Matroska or MP4 file or the one a RAR set or a 7z archive
//! stores (read in place, D100), decrypted on the way when a RAR set has a password the post
//! names.
//! [`Source`] reads it at any offset: it waits for the articles there, pulls them forward in
//! the engine's queue, and reads an article no server has as zeros. ffmpeg
//! and ffprobe reach it through a small HTTP service on `127.0.0.1` with a random secret in the
//! path; Rust code (seek points, direct play) reads it through [`Cursor`].
//!
//! Once the first articles are in, [`consider`] probes the film, checks it against the rules
//! its import will apply and records a provisional `media_file` row at the path the import will
//! use (`stream_download_id` set). From then on it plays like any other file; the import takes
//! the row over (same id, progress kept), a failed download removes it.
//!
//! Plain threads like the engine: reads block until the articles are there.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{OptionalExtension, params};
use serde_json::json;
use symmedia_domain::playback::SeekPoint;

use crate::auth;
use crate::downloads::{ClientKind, Download};
use crate::probe::ProbeError;
use crate::rar_layout::{self, Cipher, Keys, Member, Piece};
use crate::server::AppState;
use crate::sevenz;
use crate::store::StoreError;
use crate::usenet_engine::{self, MAIN_SHARE, Span};

/// How long one read waits for its articles before it gives up.
const READ_WAIT: Duration = Duration::from_secs(90);
/// How long preparing waits for the first articles.
const HEADS_WAIT: Duration = Duration::from_secs(15 * 60);
/// Largest request head the loopback service reads.
const MAX_HEAD: usize = 8 << 10;
/// Read size while serving.
const BLOCK: usize = 256 << 10;

/// Why a download cannot play before its import.
pub(crate) struct Unplayable {
    /// Another release of the same title may play: watch now tries it (D108).
    pub version: bool,
    pub reason: String,
}

impl Unplayable {
    /// This release is the problem, not the server.
    pub(crate) fn release(reason: impl ToString) -> Self {
        Self {
            version: true,
            reason: reason.to_string(),
        }
    }
}

impl From<String> for Unplayable {
    fn from(reason: String) -> Self {
        Self {
            version: false,
            reason,
        }
    }
}

impl From<&str> for Unplayable {
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}

/// A panicking worker must not poison a lock and take every later call down with it.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Streams of this server: the loopback service and the sources built so far.
#[derive(Default)]
pub struct Hub {
    service: Mutex<Option<(u16, String)>>,
    sources: Mutex<HashMap<i64, Arc<Source>>>,
    /// Downloads being prepared or already looked at in this run.
    considered: Mutex<HashSet<i64>>,
    /// Why a download is not playable before its import, for "watch now" (D108).
    failures: Mutex<HashMap<i64, String>>,
}

/// A download's film, readable at any offset while it downloads.
pub struct Source {
    job: i64,
    dir: PathBuf,
    /// Engine file index and name on disk of each volume (one for a plain file).
    volumes: Vec<(usize, String)>,
    pieces: Vec<Piece>,
    /// Offset in the packed stream where each piece starts.
    starts: Vec<u64>,
    /// Bytes of all pieces; for an encrypted film `size` rounded up to a cipher block.
    packed: u64,
    cipher: Option<Cipher>,
    pub size: u64,
    /// Name of the film file (the RAR member or the plain file), with the extension its
    /// content has when the post's name says nothing.
    pub name: String,
    pub container: Container,
    /// Set while some volumes are only assumed to be like the others.
    assumed: Option<Assumed>,
    /// Open volumes. They keep working after post-processing renames or removes the files.
    handles: Mutex<HashMap<usize, Arc<File>>>,
    /// Its indexer forbids streaming by now (D136): whoever still reads gets nothing more.
    closed: AtomicBool,
}

/// A set opened from the heads of a few volumes ([`rar_layout::expect`]): the others are
/// checked when the first read reaches them.
struct Assumed {
    member: Member,
    keys: Keys,
    seen: Vec<AtomicBool>,
}

impl Source {
    fn new(
        job: i64,
        dir: PathBuf,
        volumes: Vec<(usize, String)>,
        name: String,
        pieces: Vec<Piece>,
    ) -> Self {
        let mut starts = Vec::with_capacity(pieces.len());
        let mut size = 0;
        for p in &pieces {
            starts.push(size);
            size += p.len;
        }
        Self {
            packed: size,
            cipher: None,
            job,
            dir,
            volumes,
            pieces,
            starts,
            size,
            name,
            container: Container::Matroska,
            assumed: None,
            handles: Mutex::default(),
            closed: AtomicBool::new(false),
        }
    }

    fn handle(&self, state: &AppState, volume: usize) -> io::Result<Arc<File>> {
        let mut handles = lock(&self.handles);
        if let Some(h) = handles.get(&volume) {
            return Ok(h.clone());
        }
        let (file, name) = &self.volumes[volume];
        let f = match usenet_engine::open_file(state, self.job, *file) {
            Ok(f) => f,
            // The engine let go of the job: the volume is complete on disk, unless the
            // extraction removed it already (then the import takes over shortly).
            Err(_) => File::open(self.dir.join(name))?,
        };
        let f = Arc::new(f);
        handles.insert(volume, f.clone());
        Ok(f)
    }

    /// The film behind a cipher: its `size` is the plain one.
    fn encrypted(mut self, cipher: Option<Cipher>, size: u64) -> Self {
        self.cipher = cipher;
        self.size = size;
        self
    }

    /// Reads at `offset` of the film; fewer bytes than asked at a piece or article boundary,
    /// zeros for an article no server has, `Ok(0)` at the end. `alone`: a look at one place, the
    /// articles behind it are not wanted.
    fn read_at(
        &self,
        state: &AppState,
        offset: u64,
        alone: bool,
        buf: &mut [u8],
    ) -> io::Result<usize> {
        match &self.cipher {
            None => self.packed_at(state, offset, alone, buf).map(|(n, _)| n),
            Some(c) => c.read_at(self.size, offset, buf, |at, buf| {
                self.packed_at(state, at, alone, buf)
            }),
        }
    }

    /// Reads the packed stream over the pieces; `true` when what it gave is a gap.
    fn packed_at(
        &self,
        state: &AppState,
        offset: u64,
        alone: bool,
        buf: &mut [u8],
    ) -> io::Result<(usize, bool)> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(io::Error::other("its indexer forbids streaming"));
        }
        if offset >= self.packed || buf.is_empty() {
            return Ok((0, false));
        }
        let i = self.starts.partition_point(|&s| s <= offset) - 1;
        self.look_at(state, i)?;
        let piece = &self.pieces[i];
        let within = offset - self.starts[i];
        let want = (buf.len() as u64).min(piece.len - within) as usize;
        let at = piece.offset + within;
        match self.volume_at(state, piece.volume, at, alone, &mut buf[..want])? {
            (0, _) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "volume shorter than its archive header says",
            )),
            read => Ok(read),
        }
    }

    /// Reads one volume as it lies on disk; `true` when what it gave is a gap, no bytes at its
    /// end. `alone`: only this article is wanted, not those behind it.
    fn volume_at(
        &self,
        state: &AppState,
        volume: usize,
        at: u64,
        alone: bool,
        buf: &mut [u8],
    ) -> io::Result<(usize, bool)> {
        let want = buf.len() as u64;
        let file = self.volumes[volume].0;
        let n = match usenet_engine::wait_span(state, self.job, file, at, alone, READ_WAIT) {
            Ok(Span::Data(n)) => n.min(want) as usize,
            Ok(Span::Gap(n)) => {
                let n = n.min(want) as usize;
                buf[..n].fill(0);
                return Ok((n, true));
            }
            Ok(Span::End) => return Ok((0, false)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => want as usize,
            Err(e) => return Err(e),
        };
        let n = self.handle(state, volume)?.read_at(&mut buf[..n], at)?;
        Ok((n, false))
    }

    /// Before the first read in a volume that is only assumed: its head has to be as expected,
    /// so a volume in the wrong place never yields wrong bytes. When no server has the head,
    /// the rest of the volume still lies where its size says.
    fn look_at(&self, state: &AppState, i: usize) -> io::Result<()> {
        let unseen = |a: &&Assumed| !a.seen[i].load(Ordering::Relaxed);
        let Some(assumed) = self.assumed.as_ref().filter(unseen) else {
            return Ok(());
        };
        let mut head = vec![0u8; rar_layout::HEAD];
        let mut have = 0;
        while have < head.len() {
            let volume = self.pieces[i].volume;
            match self.volume_at(state, volume, have as u64, true, &mut head[have..])? {
                (0, _) | (_, true) => break,
                (n, false) => have += n,
            }
        }
        if have > 0 {
            rar_layout::continues(&assumed.member, i, &head[..have], &assumed.keys)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        assumed.seen[i].store(true, Ordering::Relaxed);
        Ok(())
    }

    /// The first `len` bytes, fewer when the film is shorter.
    fn first(&self, state: &AppState, len: u64) -> io::Result<Vec<u8>> {
        let mut head = vec![0u8; len as usize];
        let mut have = 0;
        while have < head.len() {
            match self.read_at(state, have as u64, false, &mut head[have..])? {
                0 => break,
                n => have += n,
            }
        }
        head.truncate(have);
        Ok(head)
    }
}

/// A [`Source`] as `Read + Seek`.
pub struct Cursor {
    state: AppState,
    source: Arc<Source>,
    pos: u64,
    alone: bool,
}

impl Cursor {
    pub fn new(state: &AppState, source: Arc<Source>) -> Self {
        Self {
            state: state.clone(),
            source,
            pos: 0,
            alone: false,
        }
    }
}

impl Read for Cursor {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self
            .source
            .read_at(&self.state, self.pos, self.alone, buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Cursor {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.source.size.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.pos = pos;
        Ok(pos)
    }
}

/// The containers that play while they download: their index says where to seek.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Matroska,
    /// MP4, M4V and MOV.
    Mp4,
}

/// Bytes at the start of a file that tell its container.
const MAGIC: usize = 12;

impl Container {
    /// What the first bytes say: EBML, or one of the boxes an MP4 or QuickTime file starts
    /// with.
    fn by_content(head: &[u8]) -> Option<Self> {
        if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            return Some(Self::Matroska);
        }
        let kind = head.get(4..8)?;
        [b"ftyp", b"moov", b"mdat", b"wide"]
            .iter()
            .any(|k| kind == *k)
            .then_some(Self::Mp4)
    }

    /// `name` with an extension that says this container, as the post-processing names it.
    fn name(self, name: &str) -> String {
        let (own, usual): (&[&str], _) = match self {
            Self::Matroska => (&["mkv", "webm"], "mkv"),
            Self::Mp4 => (&["mp4", "m4v", "mov"], "mp4"),
        };
        match crate::library::extension(name) {
            Some(e) if own.contains(&e.as_str()) => name.to_owned(),
            _ => format!("{name}.{usual}"),
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Matroska => "video/x-matroska",
            Self::Mp4 => "video/mp4",
        }
    }
}

/// One file of a job, or its first `len` bytes.
fn plain(job: i64, dir: &Path, file: usize, name: &str, len: u64) -> Source {
    let piece = Piece {
        volume: 0,
        offset: 0,
        len,
    };
    let volumes = vec![(file, name.to_owned())];
    Source::new(job, dir.to_owned(), volumes, name.to_owned(), vec![piece])
}

/// The film from the first articles that tell where it lies, so that the start does not wait
/// for those of hundreds of volumes, samples and extras; `None` when names and sizes do not say
/// which files hold it, or those articles are not there.
fn build_early(state: &AppState, job: i64) -> Result<Option<Source>, String> {
    let Some((film, telling)) = usenet_engine::film(state, job) else {
        return Ok(None);
    };
    usenet_engine::wait_heads(state, job, Some(&telling), HEADS_WAIT).map_err(|e| e.to_string())?;
    let (dir, files) =
        usenet_engine::files(state, job).ok_or("the download is no longer running")?;
    let mut parts = Vec::new();
    let mut heads = Vec::new();
    for i in telling {
        let f = &files[i];
        let (Some(name), Some(size), true) = (&f.name, f.size, f.head_done) else {
            return Ok(None);
        };
        let len = size.min(rar_layout::HEAD as u64);
        let head = plain(job, &dir, i, name, len).first(state, len);
        heads.push(head.map_err(|e| format!("{name}: {e}"))?);
        parts.push((i, name.clone(), size));
    }
    if sevenz::is_7z(&heads[0]) && parts.len() == film {
        return member_7z(state, job, dir, parts).map(Some);
    }
    if !rar_layout::is_rar(&heads[0]) {
        let (file, name, size) = &parts[0];
        let film = (film == 1).then(|| plain_film(job, &dir, (*file, name, *size), &heads[0]));
        return Ok(film.flatten());
    }
    let volumes: Vec<(usize, String)> = (0..film)
        .filter_map(|i| Some((i, files[i].name.clone()?)))
        .collect();
    let keys = Keys::new(&usenet_engine::passwords(state, job));
    let heads: Vec<&[u8]> = heads.iter().map(Vec::as_slice).collect();
    let Some(member) = rar_layout::expect(volumes.len(), &heads, &keys)? else {
        return Ok(None);
    };
    member_film(state, job, dir, volumes, member, Some(keys)).map(Some)
}

/// One file (its place, name and size) as the film, when its first bytes are those of a
/// Matroska or MP4 file. Its name says little: posts name films like the release or not at all.
fn plain_film(
    job: i64,
    dir: &Path,
    (file, name, size): (usize, &str, u64),
    head: &[u8],
) -> Option<Source> {
    let container = Container::by_content(head)?;
    let mut source = plain(job, dir, file, name, size);
    source.container = container;
    source.name = container.name(name);
    Some(source)
}

/// The film a 7z archive stores, given as its parts in order (place, name and size of each).
fn member_7z(
    state: &AppState,
    job: i64,
    dir: PathBuf,
    parts: Vec<(usize, String, u64)>,
) -> Result<Source, String> {
    let whole = |(volume, (_, _, len)): (usize, &(usize, String, u64))| Piece {
        volume,
        offset: 0,
        len: *len,
    };
    let pieces: Vec<Piece> = parts.iter().enumerate().map(whole).collect();
    let volumes: Vec<(usize, String)> = parts.into_iter().map(|(i, name, _)| (i, name)).collect();
    let archive = Source::new(
        job,
        dir.clone(),
        volumes.clone(),
        String::new(),
        pieces.clone(),
    );
    let mut archive = Cursor::new(state, Arc::new(archive));
    archive.alone = true;
    let found = sevenz::stored(&mut BufReader::new(archive))?;
    let member = Member {
        name: found.name,
        size: found.size,
        pieces: within(&pieces, found.offset, found.size),
        cipher: None,
    };
    member_film(state, job, dir, volumes, member, None)
}

/// The pieces that hold `len` bytes from `offset` on of what `pieces` make up.
fn within(pieces: &[Piece], offset: u64, len: u64) -> Vec<Piece> {
    let mut at = 0;
    let mut found = Vec::new();
    for p in pieces {
        let (from, to) = (offset.max(at), (offset + len).min(at + p.len));
        if from < to {
            found.push(Piece {
                volume: p.volume,
                offset: p.offset + from - at,
                len: to - from,
            });
        }
        at += p.len;
    }
    found
}

/// The film of a running job: a plain Matroska or MP4 file, or the one its archive stores.
fn build(state: &AppState, job: i64) -> Result<Source, String> {
    if let Some(source) = build_early(state, job)? {
        return Ok(source);
    }
    usenet_engine::wait_heads(state, job, None, HEADS_WAIT).map_err(|e| e.to_string())?;
    let (dir, files) =
        usenet_engine::files(state, job).ok_or("the download is no longer running")?;
    let total: u64 = files
        .iter()
        .filter(|f| !f.par2)
        .filter_map(|f| f.size)
        .sum();
    // The head of every file, read through a one-piece source each.
    let mut volumes = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let (Some(name), Some(size), false, true) = (&f.name, f.size, f.par2, f.head_done) else {
            continue;
        };
        let len = size.min(rar_layout::HEAD as u64);
        let head = plain(job, &dir, i, name, len).first(state, len);
        let head = head.map_err(|e| format!("{name}: {e}"))?;
        if rar_layout::is_rar(&head) {
            volumes.push((i, name.clone(), head));
        } else if size as f64 >= total as f64 * MAIN_SHARE
            && let Some(film) = plain_film(job, &dir, (i, name, size), &head)
        {
            return Ok(film);
        }
    }
    if volumes.is_empty() {
        return Err("neither a Matroska or MP4 file nor an archive that stores one".into());
    }
    let keys = Keys::new(&usenet_engine::passwords(state, job));
    // RAR5 numbers its volumes; RAR4 sets go by name (an obfuscated RAR4 set fails the layout).
    if volumes
        .iter()
        .all(|(_, _, h)| rar_layout::volume_number(h, &keys).is_some())
    {
        volumes.sort_by_key(|(_, _, h)| rar_layout::volume_number(h, &keys));
    } else {
        volumes.sort_by(|a, b| {
            usenet_engine::volume_key(&a.1)
                .cmp(&usenet_engine::volume_key(&b.1))
                .then_with(|| a.1.cmp(&b.1))
        });
    }
    let heads: Vec<&[u8]> = volumes.iter().map(|(_, _, h)| h.as_slice()).collect();
    let member = rar_layout::layout(&heads, &keys)?;
    let volumes = volumes.into_iter().map(|(i, n, _)| (i, n)).collect();
    member_film(state, job, dir, volumes, member, None)
}

/// The film an archive stores, once it is known where; with `assumed`, the keys to check the
/// volumes nobody has looked at yet.
fn member_film(
    state: &AppState,
    job: i64,
    dir: PathBuf,
    volumes: Vec<(usize, String)>,
    member: Member,
    assumed: Option<Keys>,
) -> Result<Source, String> {
    let name = Path::new(&member.name.replace('\\', "/"))
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("the member has no name")?;
    let count = volumes.len();
    let mut source = Source::new(job, dir, volumes, name.clone(), member.pieces.clone())
        .encrypted(member.cipher.clone(), member.size);
    source.assumed = assumed.map(|keys| {
        let few = rar_layout::telling(count);
        Assumed {
            member,
            keys,
            seen: (0..count).map(|i| few.contains(&i).into()).collect(),
        }
    });
    let head = source.first(state, MAGIC as u64);
    let head = head.map_err(|e| format!("{name}: {e}"))?;
    let container = Container::by_content(&head)
        .ok_or_else(|| format!("{name}: not a Matroska or MP4 file"))?;
    source.name = container.name(&name);
    source.container = container;
    Ok(source)
}

/// SQL over `download`: its release may play before the import (D136).
fn allowed() -> String {
    format!(
        "EXISTS (SELECT 1 FROM release_decision
             WHERE release_decision.id = download.decision_id AND {})",
        crate::watch_now::STREAMABLE
    )
}

/// The engine job of a download on the built-in Usenet engine that may play before the import.
fn job_of(state: &AppState, download_id: i64) -> Option<i64> {
    state
        .with_store(|s| {
            s.conn()
                .query_row(
                    &format!(
                        "SELECT client_ref FROM download
                         JOIN download_client c ON c.id = download.client_id
                         WHERE download.id = ?1 AND c.kind = 'usenet' AND {}",
                        allowed()
                    ),
                    [download_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
        })
        .ok()?
        .ok()?
        .and_then(|r| r.parse().ok())
}

impl Hub {
    /// Why the download's film did not become playable, if preparing it failed in this run.
    pub fn failure(&self, download_id: i64) -> Option<String> {
        lock(&self.failures).get(&download_id).cloned()
    }

    /// The film of a download, built on first use (blocking: it may wait for first articles).
    pub fn source(&self, state: &AppState, download_id: i64) -> Result<Arc<Source>, String> {
        if let Some(s) = self.lock_sources().get(&download_id) {
            return Ok(s.clone());
        }
        let job = job_of(state, download_id).ok_or("not a download of the built-in engine")?;
        let source = Arc::new(build(state, job)?);
        let source = self
            .lock_sources()
            .entry(download_id)
            .or_insert(source)
            .clone();
        // Forbidden while it was built, and `sweep` came too early to find it (D136).
        if job_of(state, download_id).is_none() {
            source.closed.store(true, Ordering::Relaxed);
            self.lock_sources().remove(&download_id);
            return Err("its indexer forbids streaming".into());
        }
        Ok(source)
    }

    fn lock_sources(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Arc<Source>>> {
        lock(&self.sources)
    }

    /// Forgets the sources of downloads that no longer stream (their handles close), and ends
    /// the `forbidden` ones for those who read them. One that somebody still reads stays known:
    /// it may be forbidden later.
    fn retain(&self, streaming: &HashSet<i64>, forbidden: &HashSet<i64>) {
        self.lock_sources().retain(|id, source| {
            if forbidden.contains(id) {
                source.closed.store(true, Ordering::Relaxed);
                return false;
            }
            streaming.contains(id) || Arc::strong_count(source) > 1
        });
    }

    /// URL ffmpeg and ffprobe read a download's film from; starts the service on first use.
    pub fn url(&self, state: &AppState, download_id: i64) -> io::Result<String> {
        let mut service = lock(&self.service);
        if service.is_none() {
            *service = Some(serve(state)?);
        }
        let (port, secret) = service.as_ref().expect("set above");
        Ok(format!(
            "http://127.0.0.1:{port}/{}/{download_id}",
            key_of(secret, download_id)
        ))
    }
}

/// The address stands in the arguments of ffmpeg, where others on this computer may read it, so
/// it opens only the one download, and only while that streams.
fn key_of(secret: &str, download_id: i64) -> String {
    auth::token_hash(&format!("{secret}/{download_id}"))
}

// Loopback service ---------------------------------------------------------------------------

fn serve(state: &AppState) -> io::Result<(u16, String)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let secret = auth::new_token().map_err(|_| io::Error::other("no random source"))?;
    let (state, key) = (state.clone(), secret.clone());
    std::thread::Builder::new()
        .name("stream-service".into())
        .spawn(move || {
            for conn in listener.incoming().flatten() {
                let (state, key) = (state.clone(), key.clone());
                let _ = std::thread::Builder::new()
                    .name("stream-request".into())
                    .spawn(move || {
                        let _ = answer(&state, &key, conn);
                    });
            }
        })?;
    Ok((port, secret))
}

/// Whether the other end of a connection has closed it.
fn left(conn: &TcpStream) -> bool {
    use rustix::net::{RecvFlags, recv};
    let look = RecvFlags::PEEK | RecvFlags::DONTWAIT;
    match recv(conn, &mut [0u8; 1], look) {
        Ok((_, n)) => n == 0,
        Err(e) => e != rustix::io::Errno::AGAIN && e != rustix::io::Errno::INTR,
    }
}

/// One request: `GET` or `HEAD /<secret>/<download id>` with an optional byte range.
fn answer(state: &AppState, secret: &str, conn: TcpStream) -> io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut reader = BufReader::new(conn.try_clone()?);
    let mut head = Vec::new();
    loop {
        let before = head.len();
        reader
            .by_ref()
            .take(MAX_HEAD as u64)
            .read_until(b'\n', &mut head)?;
        if head.len() == before || head.len() >= MAX_HEAD {
            return Ok(());
        }
        if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&head);
    let mut lines = text.lines();
    let mut request = lines.next().unwrap_or_default().split(' ');
    let (method, target) = (
        request.next().unwrap_or_default(),
        request.next().unwrap_or_default(),
    );
    let range = lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("range")
            .then(|| v.trim().to_owned())
    });
    let mut out = conn;
    let mut parts = target.trim_start_matches('/').splitn(2, '/');
    let download = match (
        parts.next(),
        parts.next().and_then(|id| id.parse::<i64>().ok()),
    ) {
        (Some(s), Some(id)) if s == key_of(secret, id) && matches!(method, "GET" | "HEAD") => id,
        _ => {
            return out.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    };
    let source = match state.streams().source(state, download) {
        Ok(s) => s,
        Err(_) => {
            return out.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    };
    let size = source.size;
    let (start, end, partial) = match range.as_deref() {
        None => (0, size.saturating_sub(1), false),
        Some(r) => match crate::playback::parse_range(r, size) {
            Some((a, b)) => (a, b, true),
            None => {
                return out.write_all(
                    format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                );
            }
        },
    };
    let len = if size == 0 { 0 } else { end + 1 - start };
    let status = if partial {
        "206 Partial Content"
    } else {
        "200 OK"
    };
    let mime = source.container.mime();
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\nConnection: close\r\n"
    );
    if partial {
        response.push_str(&format!("Content-Range: bytes {start}-{end}/{size}\r\n"));
    }
    response.push_str("\r\n");
    out.write_all(response.as_bytes())?;
    if method == "HEAD" {
        return Ok(());
    }
    let mut buf = vec![0u8; BLOCK];
    let mut pos = start;
    while pos <= end && len > 0 {
        // The player went away: it seeked elsewhere. Whoever reads on here takes the line from
        // the new place.
        if left(&out) {
            break;
        }
        let want = ((end + 1 - pos) as usize).min(BLOCK);
        let n = source.read_at(state, pos, false, &mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        pos += n as u64;
    }
    Ok(())
}

// Provisional library rows -------------------------------------------------------------------

/// Called by the download poll for each running download: a wish on the built-in Usenet
/// engine gets prepared once per server run, in its own thread, unless the indexer of the
/// release forbids streaming (D136).
pub fn consider(state: &AppState, d: &Download, kind: ClientKind) {
    if kind != ClientKind::Usenet
        || d.protocol != "usenet"
        || !matches!(d.state.as_str(), "queued" | "downloading")
    {
        return;
    }
    if !crate::watch_now::may_stream(state, d.decision_id) {
        // Nobody reads it: a job that waits for its reader loads to the end instead.
        let _ = usenet_engine::set_on_demand(state, &d.client_ref, false);
        lock(&state.streams().considered).remove(&d.id);
        return;
    }
    let Some(wanted) = d.wanted_id else {
        return;
    };
    start(state, d.id, wanted);
}

/// Prepares a download's film once per server run, in its own thread; "watch now" calls it
/// right after the hand-over instead of waiting for the next download poll.
pub fn start(state: &AppState, download_id: i64, wanted: i64) {
    if !lock(&state.streams().considered).insert(download_id) {
        return;
    }
    let (state, id) = (state.clone(), download_id);
    let _ = std::thread::Builder::new()
        .name(format!("stream-prepare-{id}"))
        .spawn(move || {
            let log = symaira_core_log::default_logger();
            match prepare(&state, id, wanted) {
                Ok(Some(file)) => {
                    let _ = log.info(format!(
                        "download {id}: playable while downloading (file {file})"
                    ));
                    crate::watch_now::settle(&state, wanted);
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = log.info(format!(
                        "download {id}: not playable before the import: {}",
                        e.reason
                    ));
                    // A job the engine let go of ended on its own: the download poll
                    // deals with it.
                    if job_of(&state, id)
                        .is_none_or(|job| usenet_engine::files(&state, job).is_none())
                    {
                        return;
                    }
                    if !(e.version && crate::watch_now::next_version(&state, id, &e.reason)) {
                        lock(&state.streams().failures).insert(id, e.reason);
                    }
                }
            }
        });
}

/// The window of a watched job follows the film's data rate.
fn set_window(state: &AppState, job: i64, size: u64, duration: Option<f64>) {
    if let Some(duration) = duration.filter(|d| *d > 0.0) {
        usenet_engine::set_window(state, job, size as f64 / duration);
    }
}

/// Builds the film, probes it, checks it like the import would and records the provisional
/// row. `Ok(None)` when the download already has one.
fn prepare(state: &AppState, download_id: i64, wanted_id: i64) -> Result<Option<i64>, Unplayable> {
    type Existing = (i64, Option<f64>);
    let existing: Option<Existing> = state
        .with_store(|s| {
            s.conn()
                .query_row(
                    "SELECT size, duration FROM media_file WHERE stream_download_id = ?1",
                    [download_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    if let Some((size, duration)) = existing {
        // Prepared before a restart: only the engine has forgotten the film's data rate.
        if let Some(job) = job_of(state, download_id) {
            set_window(state, job, size.max(0) as u64, duration);
        }
        return Ok(None);
    }
    let hub = state.streams();
    // Heads that never come are the server's matter (offline, paused), not the release's.
    let job = job_of(state, download_id).ok_or("not a download of the built-in engine")?;
    let telling = usenet_engine::film(state, job).map(|(_, telling)| telling);
    usenet_engine::wait_heads(state, job, telling.as_deref(), HEADS_WAIT)
        .map_err(|e| e.to_string())?;
    let source = hub
        .source(state, download_id)
        .map_err(Unplayable::release)?;
    let url = hub.url(state, download_id).map_err(|e| e.to_string())?;
    // HLS needs the seek points. They lie at the other end of the film: read beside the probe,
    // neither waits for the articles of the other.
    let (probe, points) = std::thread::scope(|scope| {
        let points = scope.spawn(|| seek_points(state, &source));
        let probe = crate::probe::run_while_loading(state.ffprobe(), &url);
        (probe, points.join())
    });
    let probe = probe.map_err(|e| match e {
        ProbeError::Spawn(_) => Unplayable::from(e.to_string()),
        _ => Unplayable::release(e),
    })?;
    set_window(state, job, source.size, probe.duration);
    let points = points
        .unwrap_or_else(|_| Err(io::Error::other("cannot be read")))
        .map_err(|e| Unplayable::release(format!("no seek index: {e}")))?;
    let release = state
        .with_store(|s| s.download(download_id))
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?
        .ok_or("the download is gone")?
        .name;
    let crate::import::StreamTarget {
        library_id,
        rel,
        title_id,
        episode_id,
    } = crate::import::stream_target(state, wanted_id, &release, Path::new(&source.name), &probe)?;
    let now = auth::now();
    let file = state
        .with_store(|s| -> Result<Option<i64>, StoreError> {
            let tx = s.conn().unchecked_transaction()?;
            // The download may have ended meanwhile, or may no longer stream; a file at the
            // target already plays.
            let running: bool = s.conn().query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM download
                         WHERE id = ?1 AND state IN ('queued', 'downloading') AND {})
                     AND NOT EXISTS (SELECT 1 FROM media_file WHERE library_id = ?2 AND rel_path = ?3)",
                    allowed()
                ),
                params![download_id, library_id, rel],
                |r| r.get(0),
            )?;
            if !running {
                return Ok(None);
            }
            s.conn().execute(
                "INSERT INTO media_file (library_id, rel_path, size, mtime, container, duration, streams,
                     scanned_at, added_at, stream_download_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?4, ?4, ?8)",
                params![
                    library_id,
                    rel,
                    source.size as i64,
                    now,
                    probe.container,
                    probe.duration,
                    serde_json::to_string(&probe.streams)?,
                    download_id
                ],
            )?;
            let id = s.conn().last_insert_rowid();
            s.assign_file(id, title_id, episode_id, "stream")?;
            s.conn().execute(
                "INSERT INTO seek_index (file_id, size, mtime, points, created_at) VALUES (?1, ?2, ?3, ?4, ?3)
                 ON CONFLICT (file_id) DO UPDATE SET size = excluded.size, mtime = excluded.mtime,
                    points = excluded.points, created_at = excluded.created_at",
                params![id, source.size as i64, now, serde_json::to_string(&points)?],
            )?;
            tx.commit()?;
            Ok(Some(id))
        })
        .map_err(|e| e.message().to_owned())?
        .map_err(|e| e.to_string())?;
    let Some(file) = file else {
        return Ok(None);
    };
    crate::status::emit(
        state,
        "import",
        json!({ "download_id": download_id, "state": "streaming", "title_id": title_id, "file_id": file }),
    );
    Ok(Some(file))
}

/// Seek points of a download's film from its index, read through the cursor.
pub fn seek_points(state: &AppState, source: &Arc<Source>) -> io::Result<Vec<SeekPoint>> {
    let mut cursor = Cursor::new(state, source.clone());
    cursor.alone = true;
    let points = match source.container {
        Container::Matroska => crate::keyframes::matroska_cues_in(cursor)?,
        Container::Mp4 => crate::keyframes::mp4_keyframes_in(cursor)?,
    };
    if points.is_empty() {
        return Err(io::Error::other("the file has no seek points"));
    }
    Ok(points)
}

/// After each download poll and each change of an indexer: provisional rows go whose download
/// ended without taking them over (the import moved the film elsewhere, or the download failed
/// or was cancelled) or may no longer stream (D136), and sources of downloads that no longer
/// stream close their volumes.
pub fn sweep(state: &AppState) {
    let swept = state.with_store(|s| -> Result<_, StoreError> {
        let ids = |sql: &str| -> rusqlite::Result<HashSet<i64>> {
            let mut st = s.conn().prepare(sql)?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect()
        };
        let forbidden = ids(&format!(
            "SELECT id FROM download WHERE state IN ('queued', 'downloading') AND NOT {}",
            allowed()
        ))?;
        s.conn().execute(
            &format!(
                "DELETE FROM media_file WHERE stream_download_id IN (
                     SELECT id FROM download WHERE state <> 'completed'
                         AND NOT (state IN ('queued', 'downloading') AND {}))",
                allowed()
            ),
            [],
        )?;
        let streaming =
            ids("SELECT stream_download_id FROM media_file WHERE stream_download_id IS NOT NULL")?;
        Ok((streaming, forbidden))
    });
    if let Ok(Ok((streaming, forbidden))) = swept {
        state.streams().retain(&streaming, &forbidden);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use axum::http::StatusCode;
    use serde_json::json;

    use super::*;
    use crate::net::{Net, NetError, Reply, Request};
    use crate::server::router;
    use crate::server::testing::*;
    use crate::usenet::ServerInput;
    use crate::usenet_engine::testing::post_files;

    const SAMPLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/keyframes_2s.mkv"
    );

    fn tools_present() -> bool {
        ["ffmpeg", "ffprobe"].iter().all(|t| {
            std::process::Command::new(t)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
    }

    struct Env {
        _dirs: Vec<tempfile::TempDir>,
        state: AppState,
        app: axum::Router,
        owner: String,
        media: PathBuf,
        download: i64,
    }

    /// A film library, a film wish with its title, a news server holding `files` and the
    /// built-in engine downloading them for the wish.
    async fn env(files: &[(String, Vec<u8>)], delay: Duration) -> Env {
        env_named(files, delay, "").await
    }

    /// [`env`] with something appended to the release name handed to the engine.
    async fn env_named(files: &[(String, Vec<u8>)], delay: Duration, suffix: &str) -> Env {
        let name = format!("Film.2020.German.1080p{suffix}");
        env_for(files, delay, &name, "movie", FILM).await
    }

    /// The film and the wish for it.
    const FILM: &str = "INSERT INTO title (id, kind, name, year, wikidata_id, created_at, updated_at)
            VALUES (1, 'movie', 'Film', 2020, 'Q1', 0, 0);
        INSERT INTO wanted (id, kind, name, year, wikidata_id, state, title_id, created_at, updated_at)
            VALUES (1, 'movie', 'Film', 2020, 'Q1', 'downloading', 1, 0, 0);";

    /// An indexer that allows streaming and a release of it for the wish (both id 1).
    const RELEASE: &str = "INSERT INTO indexer (id, name, protocol, url, created_at)
            VALUES (1, 'Test', 'newznab', 'http://127.0.0.1:9', 0);
        INSERT INTO release_decision (id, wanted_id, run_id, indexer, indexer_id, name, protocol, outcome, score, created_at)
            VALUES (1, 1, 'r', 'Test', 1, 'Release', 'newznab', 'chosen', 1, 0);";

    /// A library of `kind`, the title and wish of `setup` (both id 1), and the engine
    /// downloading the release `name` for the wish.
    async fn env_for(
        files: &[(String, Vec<u8>)],
        delay: Duration,
        name: &str,
        kind: &str,
        setup: &str,
    ) -> Env {
        let (articles, nzb) = post_files("s", files, 20_000);
        env_of(articles, &nzb, delay, name, kind, setup).await
    }

    /// [`env_for`] with the articles the server has and the NZB of the post.
    async fn env_of(
        articles: Vec<(String, Vec<u8>)>,
        nzb: &[u8],
        delay: Duration,
        name: &str,
        kind: &str,
        setup: &str,
    ) -> Env {
        let mut env = library(articles, delay, kind, setup, None).await;
        let state = &env.state;
        let client = state
            .with_store(|s| s.download_clients())
            .unwrap()
            .unwrap()
            .remove(0);
        let job = crate::usenet_engine::add(state, &client, name, nzb).unwrap();
        env.download = state
            .with_store(|s| {
                s.conn().execute_batch(RELEASE).unwrap();
                s.conn()
                    .execute(
                        "INSERT INTO download (wanted_id, decision_id, client_id, client_ref, name, protocol, state, created_at, updated_at)
                         VALUES (1, 1, 1, ?1, ?2, 'usenet', 'downloading', 0, 0)",
                        params![job, name],
                    )
                    .unwrap();
                s.conn().last_insert_rowid()
            })
            .unwrap();
        env
    }

    /// A library of `kind`, a news server with `articles`, the built-in engine as download
    /// client and whatever `setup` adds; `net` stands for the indexer.
    async fn library(
        articles: Vec<(String, Vec<u8>)>,
        delay: Duration,
        kind: &str,
        setup: &str,
        net: Option<Arc<dyn Net>>,
    ) -> Env {
        let (dir, state) = state();
        let mut state = state
            .with_ffprobe("ffprobe".into())
            .with_metadata(Arc::new(crate::metadata::Offline));
        if let Some(net) = net {
            state = state.with_net(net);
        }
        let app = router(state.clone());
        let owner = owner_token(&app).await;
        let media = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let (status, _) = send(
            &app,
            request(
                "POST",
                "/api/v1/libraries",
                Some(&owner),
                json!({"name": "Filme", "kind": kind, "path": media.path(), "preferred_languages": ["ger"]}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let port = crate::nntp::testing::serve_with("u", "p", articles, delay).0;
        let options = json!({"download_dir": downloads.path()}).to_string();
        state
            .with_store(|s| {
                s.save_usenet_server(
                    None,
                    &ServerInput {
                        name: "Haupt".into(),
                        host: "127.0.0.1".into(),
                        port: Some(port),
                        tls: false,
                        username: Some("u".into()),
                        password: Some("p".into()),
                        connections: 2,
                        priority: 0,
                        enabled: true,
                    },
                )
                .unwrap()
                .unwrap();
                s.conn()
                    .execute_batch(&format!(
                        "UPDATE quality_profile SET min_height = 0;
                         {setup}
                         INSERT INTO download_client (id, name, kind, url, created_at, options)
                             VALUES (1, 'Eingebaut', 'usenet', '', 0, '{options}');"
                    ))
                    .unwrap();
            })
            .unwrap();
        Env {
            media: media.path().to_owned(),
            _dirs: vec![dir, media, downloads],
            state,
            app,
            owner,
            download: 0,
        }
    }

    /// Hands the download to `consider` and waits for its provisional row: id, path, size and
    /// the stream mark.
    async fn streamed(state: &AppState, download: i64) -> (i64, String, i64, Option<i64>) {
        let state = state.clone();
        tokio::task::spawn_blocking(move || {
            let d = state.with_store(|s| s.download(download)).unwrap().unwrap().unwrap();
            consider(&state, &d, ClientKind::Usenet);
            let start = Instant::now();
            loop {
                let row = state
                    .with_store(|s| {
                        s.conn()
                            .query_row(
                                "SELECT id, rel_path, size, stream_download_id FROM media_file WHERE title_id = 1",
                                [],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                            )
                            .optional()
                    })
                    .unwrap()
                    .unwrap();
                if let Some(row) = row {
                    return row;
                }
                assert!(start.elapsed() < Duration::from_secs(60), "no provisional row");
                std::thread::sleep(Duration::from_millis(50));
            }
        })
        .await
        .unwrap()
    }

    async fn get(app: &axum::Router, uri: &str) -> (StatusCode, Vec<u8>) {
        use http_body_util::BodyExt;
        let response = send_raw(app, get_req(uri)).await;
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, body)
    }

    /// Waits for the engine to finish the download, then imports it.
    fn complete_and_import(state: &AppState, download: i64) -> serde_json::Value {
        let job = state
            .with_store(|s| s.download(download))
            .unwrap()
            .unwrap()
            .unwrap()
            .client_ref;
        let path = loop {
            let item = crate::usenet_engine::status(state, std::slice::from_ref(&job))
                .unwrap()
                .remove(&job)
                .unwrap();
            if item.state == crate::downloads::ItemState::Completed {
                break item.path;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        state
            .with_store(|s| {
                s.conn().execute(
                    "UPDATE download SET state = 'completed', local_path = ?2 WHERE id = ?1",
                    params![download, path],
                )
            })
            .unwrap()
            .unwrap();
        crate::import::run(state, download).unwrap()
    }

    /// D99 end to end: a RAR4 set of a real Matroska film on a slow news server becomes a
    /// provisional library row before the download ends; the loopback service yields the film
    /// bit for bit and HLS segments come out of ffmpeg reading it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rar_set_plays_while_it_downloads() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let volumes =
            crate::rar_layout::testing::rar4_set("Film.2020.German.1080p.mkv", &film, 100_000);
        let mut files: Vec<(String, Vec<u8>)> = volumes
            .into_iter()
            .enumerate()
            .map(|(i, v)| (format!("film.part{:02}.rar", i + 1), v))
            .collect();
        files.push(("film.nfo".into(), b"info".to_vec()));
        let env = env(&files, Duration::from_millis(30)).await;
        let (file, rel, size, stream) = streamed(&env.state, env.download).await;
        assert_eq!(rel, "Film (2020)/Film (2020).mkv");
        assert_eq!(size, film.len() as i64);
        assert_eq!(stream, Some(env.download));
        assert!(!env.media.join(&rel).exists(), "nothing in the library yet");

        let url = env.state.streams().url(&env.state, env.download).unwrap();
        let bytes = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            ureq::get(&url)
                .call()
                .unwrap()
                .into_body()
                .into_reader()
                .read_to_end(&mut out)
                .unwrap();
            out
        })
        .await
        .unwrap();
        assert!(
            bytes == film,
            "the member read through the volumes is the film"
        );

        let (status, play) = send(
            &env.app,
            request(
                "POST",
                "/api/v1/playback",
                Some(&env.owner),
                json!({"file_id": file, "capabilities": {"video": ["h264"], "audio": ["aac"]}}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{play}");
        let base = play["url"]
            .as_str()
            .unwrap()
            .trim_end_matches("master.m3u8")
            .to_owned();
        let (status, media) = get(&env.app, &format!("{base}media.m3u8")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8(media).unwrap().contains("1.m4s"));
        let (status, init) = get(&env.app, &format!("{base}init.mp4")).await;
        assert_eq!((status, &init[4..8]), (StatusCode::OK, &b"ftyp"[..]));
        for n in 0..2 {
            let (status, seg) = get(&env.app, &format!("{base}{n}.m4s")).await;
            assert_eq!(
                (status, &seg[4..8]),
                (StatusCode::OK, &b"moof"[..]),
                "segment {n}"
            );
        }
    }

    /// A 7z archive that stores the film plays while it downloads, whole or in parts, whatever
    /// the order of the post; one that packs it does not, and says so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_film_in_a_7z_archive_plays() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let small = [9u8; 700];
        let stored = [("film.nfo", &small[..]), ("Film.2020.H264-GRP", &film)];
        for part in [150_000, usize::MAX] {
            let parts = crate::sevenz::testing::parts(&stored, part);
            let mut files: Files = Vec::new();
            for (i, data) in parts.into_iter().enumerate() {
                let end = if part == usize::MAX {
                    String::new()
                } else {
                    format!(".{:03}", i + 1)
                };
                files.insert(0, (format!("abcdef.7z{end}"), data));
            }
            let env = env(&files, Duration::from_millis(5)).await;
            let (_, rel, size, _) = streamed(&env.state, env.download).await;
            assert_eq!(
                (rel.as_str(), size),
                ("Film (2020)/Film (2020).mkv", film.len() as i64)
            );
            assert!(served(&env).await == film, "{part}");
        }
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/sevenz/packed.7z"
        );
        let files = [
            ("x.7z".to_owned(), std::fs::read(fixture).unwrap()),
            // Its article keeps the download running for a while.
            ("x.nfo".to_owned(), small.to_vec()),
        ];
        let env = env(&files, Duration::from_millis(300)).await;
        let (state, download) = (env.state.clone(), env.download);
        let source =
            tokio::task::spawn_blocking(move || state.streams().source(&state, download).err());
        assert_eq!(source.await.unwrap().as_deref(), Some("compressed archive"));
    }

    /// Posts that name the film like the release, without an extension.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_film_named_like_its_release_plays() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let files = [("Film.2020.German.1080p.H264-GRP".to_owned(), film.clone())];
        let env = env(&files, Duration::from_millis(5)).await;
        let (_, rel, _, _) = streamed(&env.state, env.download).await;
        assert_eq!(rel, "Film (2020)/Film (2020).mkv");
        assert!(served(&env).await == film);
    }

    /// The film's bytes from the loopback service, as far as it gives them.
    async fn served(env: &Env) -> Vec<u8> {
        let url = env.state.streams().url(&env.state, env.download).unwrap();
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            let mut body = ureq::get(&url).call().unwrap().into_body().into_reader();
            let _ = body.read_to_end(&mut out);
            out
        })
        .await
        .unwrap()
    }

    /// A set of many volumes plays from the heads of four of them. The others are looked at
    /// when the film gets there: a head no server has is a gap in the film, and a volume that
    /// is not like the others ends it there instead of giving wrong bytes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_large_set_plays_from_a_few_heads() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let name = "Film.2020.German.1080p.mkv";
        let mut volumes = crate::rar_layout::testing::rar4_set(name, &film, 50_000);
        let set = |volumes: &[Vec<u8>]| -> Files {
            let named = volumes.iter().enumerate();
            named
                .map(|(i, v)| (format!("film.part{:02}.rar", i + 1), v.clone()))
                .collect()
        };
        let headers = volumes[4].len() - 50_000 - 7;
        // Volume 5 begins 200,000 bytes into the film; its first article has 20,000.
        let missing = 200_000..220_000 - headers;
        let env = env_without(&set(&volumes), "s-4-0@test").await;
        let (_, rel, size, _) = streamed(&env.state, env.download).await;
        assert_eq!(
            (rel.as_str(), size),
            ("Film (2020)/Film (2020).mkv", film.len() as i64)
        );
        let mut expected = film.clone();
        expected[missing].fill(0);
        assert!(served(&env).await == expected);

        // The right size and the right place in the names, but another set.
        let other =
            crate::rar_layout::testing::rar4_set("Film.2020.German.1080p.avi", &film, 50_000);
        volumes[4] = other[4].clone();
        let env = env_without(&set(&volumes), "none").await;
        streamed(&env.state, env.download).await;
        assert!(served(&env).await == film[..200_000]);
    }

    /// [`env`] with one article on no server.
    async fn env_without(files: &[(String, Vec<u8>)], missing: &str) -> Env {
        let (mut articles, nzb) = post_files("s", files, 20_000);
        articles.retain(|(id, _)| id != missing);
        env_of(
            articles,
            &nzb,
            Duration::from_millis(30),
            "Film.2020.German.1080p",
            "movie",
            FILM,
        )
        .await
    }

    /// A set with encrypted headers and data plays while it downloads with the password of
    /// its release name; the loopback service yields the film bit for bit.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_encrypted_set_plays_while_it_downloads() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rar");
        let files: Vec<(String, Vec<u8>)> = (1..=3)
            .map(|n| {
                let name = format!("rar5-hp.part{n}.rar");
                let bytes = std::fs::read(dir.join(&name)).unwrap();
                (name, bytes)
            })
            .collect();
        let env = env_named(&files, Duration::from_millis(30), "{{geheim123}}").await;
        let (_, rel, size, stream) = streamed(&env.state, env.download).await;
        assert_eq!(rel, "Film (2020)/Film (2020).mkv");
        assert_eq!((size, stream), (film.len() as i64, Some(env.download)));
        let url = env.state.streams().url(&env.state, env.download).unwrap();
        let (whole, middle) = tokio::task::spawn_blocking(move || {
            let get = |range: Option<&str>| {
                let mut request = ureq::get(&url);
                if let Some(range) = range {
                    request = request.header("Range", range);
                }
                let mut out = Vec::new();
                request
                    .call()
                    .unwrap()
                    .into_body()
                    .into_reader()
                    .read_to_end(&mut out)
                    .unwrap();
                out
            };
            (get(None), get(Some("bytes=149999-150100")))
        })
        .await
        .unwrap();
        assert!(whole == film, "the decrypted member is the film");
        assert!(middle == film[149_999..=150_100], "a range across a volume");
    }

    /// The password in a release name opens the set and is told to nobody (ADR 0009); blocking
    /// the release without it still finds it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_password_in_a_release_name_stays_inside() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rar");
        let set: Files = (1..=3)
            .map(|n| {
                let name = format!("rar5-hp.part{n}.rar");
                let bytes = std::fs::read(dir.join(&name)).unwrap();
                (name, bytes)
            })
            .collect();
        let env = watch_now_named(vec![(set, true)], "{{geheim123}}", "").await;
        let now = watched(&env).await;
        assert_eq!(now["state"], "ready", "{now}");
        let name = "Film.2020.German.1080p.WEB-V0";
        for uri in ["/api/v1/queue", "/api/v1/decisions?wanted=1"] {
            let (status, body) =
                send(&env.app, request("GET", uri, Some(&env.owner), json!(null))).await;
            let body = body.to_string();
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert!(
                body.contains(name) && !body.contains("geheim123"),
                "{uri}: {body}"
            );
        }
        let blocked = env.state.with_store(|s| {
            s.block_release(name, None, "test", None, None).unwrap();
            s.blocked_reason(&format!("{name}{{{{geheim123}}}}"))
                .unwrap()
        });
        assert_eq!(blocked.unwrap().as_deref(), Some("test"));
    }

    /// MP4 with its index at the end plays early too: plain under a name that says nothing,
    /// and as the member of a RAR set; the import takes the row over under the same path.
    #[tokio::test(flavor = "multi_thread")]
    async fn mp4_films_play_while_they_download() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/keyframes_2s.mp4"),
        )
        .unwrap();
        let rar =
            crate::rar_layout::testing::rar4_set("Film.2020.German.1080p.m4v", &film, 100_000)
                .into_iter()
                .enumerate()
                .map(|(i, v)| (format!("film.part{:02}.rar", i + 1), v))
                .collect();
        for (files, rel_path) in [
            (
                vec![("a1b2c3".to_owned(), film.clone())],
                "Film (2020)/Film (2020).mp4",
            ),
            (rar, "Film (2020)/Film (2020).m4v"),
        ] {
            let env = env(&files, Duration::from_millis(30)).await;
            let (file, rel, size, _) = streamed(&env.state, env.download).await;
            assert_eq!((rel.as_str(), size), (rel_path, film.len() as i64));
            let url = env.state.streams().url(&env.state, env.download).unwrap();
            let (mime, bytes) = tokio::task::spawn_blocking(move || {
                let response = ureq::get(&url).call().unwrap();
                let mime = response.headers()["content-type"]
                    .to_str()
                    .unwrap()
                    .to_owned();
                let mut out = Vec::new();
                response
                    .into_body()
                    .into_reader()
                    .read_to_end(&mut out)
                    .unwrap();
                (mime, out)
            })
            .await
            .unwrap();
            assert_eq!(mime, "video/mp4");
            assert!(bytes == film);
            let points: i64 = env
                .state
                .with_store(|s| {
                    s.conn().query_row(
                        "SELECT json_array_length(points) FROM seek_index WHERE file_id = ?1",
                        [file],
                        |r| r.get(0),
                    )
                })
                .unwrap()
                .unwrap();
            assert!(points > 1, "{points} seek points");

            // A player that takes MP4 gets the file itself; one that does not gets segments
            // ffmpeg cuts from the loopback stream.
            for containers in [json!(["mp4"]), json!([])] {
                let (status, play) = send(
                    &env.app,
                    request(
                        "POST",
                        "/api/v1/playback",
                        Some(&env.owner),
                        json!({"file_id": file, "capabilities": {"video": ["h264"],
                            "audio": ["aac"], "containers": containers}}),
                    ),
                )
                .await;
                assert_eq!(status, StatusCode::CREATED, "{play}");
                let url = play["url"].as_str().unwrap();
                if !url.ends_with("master.m3u8") {
                    let (status, body) = get(&env.app, url).await;
                    assert_eq!(status, StatusCode::OK, "{rel_path}");
                    assert!(body == film, "{rel_path}: direct play");
                    continue;
                }
                let base = url.trim_end_matches("master.m3u8");
                let (status, segment) = get(&env.app, &format!("{base}1.m4s")).await;
                assert_eq!(
                    (status, &segment[4..8]),
                    (StatusCode::OK, &b"moof"[..]),
                    "{rel_path}"
                );
            }
        }
    }

    /// Posted files: name and content.
    type Files = Vec<(String, Vec<u8>)>;

    /// An indexer that only hands out the NZB of release `id`.
    struct Releases(Vec<Vec<u8>>);

    impl Net for Releases {
        fn send(&self, r: Request) -> Result<Reply, NetError> {
            let id: usize = r.url.rsplit('=').next().unwrap().parse().unwrap();
            Ok(Reply {
                status: 200,
                headers: Vec::new(),
                body: self.0[id].clone(),
            })
        }
    }

    /// A watch-now wish for the film and one accepted release per entry, best first, over
    /// their posted files; `on_server` says whether its articles exist. Then the hand-over of
    /// the best one.
    async fn watch_now_env(releases: Vec<(Files, bool)>) -> Env {
        watch_now_named(releases, "", "").await
    }

    /// The same with `suffix` at the end of the release names and whatever `setup` changes
    /// before the hand-over.
    async fn watch_now_named(releases: Vec<(Files, bool)>, suffix: &str, setup: &str) -> Env {
        let mut articles = Vec::new();
        let mut nzbs = Vec::new();
        let mut rows = String::from(
            "INSERT INTO title (id, kind, name, year, wikidata_id, created_at, updated_at)
                 VALUES (1, 'movie', 'Film', 2020, 'Q1', 0, 0);
             INSERT INTO wanted (id, kind, name, year, wikidata_id, state, title_id, watch_now, created_at, updated_at)
                 VALUES (1, 'movie', 'Film', 2020, 'Q1', 'monitored', 1, 1, unixepoch(), 0);
             INSERT INTO indexer (id, name, protocol, url, created_at)
                 VALUES (1, 'Test', 'newznab', 'http://idx.test', 0);",
        );
        for (i, (files, on_server)) in releases.into_iter().enumerate() {
            let (posted, nzb) = post_files(&format!("v{i}"), &files, 5_000);
            if on_server {
                articles.extend(posted);
            }
            nzbs.push(nzb);
            let outcome = if i == 0 { "chosen" } else { "accepted" };
            rows.push_str(&format!(
                "INSERT INTO release_decision (wanted_id, run_id, indexer, indexer_id, name, protocol, link, outcome, score, created_at)
                     VALUES (1, 'r', 'Test', 1, 'Film.2020.German.1080p.WEB-V{i}{suffix}', 'newznab',
                             'http://idx.test/get?id={i}', '{outcome}', {score}, 0);",
                score = 100 - i as i64,
            ));
        }
        rows.push_str(setup);
        let env = library(
            articles,
            Duration::from_millis(30),
            "movie",
            &rows,
            Some(Arc::new(Releases(nzbs))),
        )
        .await;
        let state = env.state.clone();
        tokio::task::spawn_blocking(move || crate::downloads::send_chosen(&state, 1, "r"))
            .await
            .unwrap()
            .unwrap()
            .expect("handed over");
        env
    }

    /// Polls the downloads, as the job queue would, until watch now is past loading.
    async fn watched(env: &Env) -> serde_json::Value {
        let start = Instant::now();
        loop {
            let state = env.state.clone();
            tokio::task::spawn_blocking(move || crate::downloads::poll(&state))
                .await
                .unwrap()
                .unwrap();
            let (status, now) = send(
                &env.app,
                request("GET", "/api/v1/watch-now/1", Some(&env.owner), json!(null)),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{now}");
            if now["state"] != "loading" {
                return now;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "{now}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// (state, error) of every download, oldest first, and the number of blocked releases.
    fn downloads_of(state: &AppState) -> (Vec<(String, Option<String>)>, i64) {
        state
            .with_store(|s| {
                let mut st = s
                    .conn()
                    .prepare("SELECT state, error FROM download ORDER BY id")?;
                let rows = st
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<Vec<_>, _>>()?;
                let blocked = s
                    .conn()
                    .query_row("SELECT COUNT(*) FROM blocklist", [], |r| r.get(0))?;
                Ok::<_, rusqlite::Error>((rows, blocked))
            })
            .unwrap()
            .unwrap()
    }

    /// D108: a version that cannot play (compressed, encrypted without a password, gone from
    /// the news server) is dropped with its files and the next best one is fetched, without
    /// blocking anything.
    #[tokio::test(flavor = "multi_thread")]
    async fn watch_now_moves_on_to_the_next_version() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rar");
        let encrypted: Vec<(String, Vec<u8>)> = (1..=3)
            .map(|n| {
                let name = format!("rar5-p.part{n}.rar");
                let bytes = std::fs::read(fixtures.join(&name)).unwrap();
                (name, bytes)
            })
            .collect();
        let good = vec![("a1b2c3.mkv".to_owned(), film)];
        let env = watch_now_env(vec![
            (compressed(), true),
            (encrypted, true),
            (good.clone(), false),
            (good, true),
        ])
        .await;
        let now = watched(&env).await;
        assert_eq!(
            (&now["state"], &now["attempt"]),
            (&json!("ready"), &json!(4)),
            "{now}"
        );
        let (rows, blocked) = downloads_of(&env.state);
        assert_eq!(blocked, 0);
        let states: Vec<&str> = rows.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(states[..3], ["failed"; 3], "{rows:?}");
        let errors: Vec<&str> = rows[..3].iter().filter_map(|(_, e)| e.as_deref()).collect();
        assert_eq!(errors.len(), 3, "{rows:?}");
        assert_eq!(errors[0], "compressed archive");
        assert_eq!(errors[1], crate::rar_layout::NO_PASSWORD);
        // The dropped versions took their files along.
        let downloads = env._dirs[2].path();
        let folders: Vec<String> = std::fs::read_dir(downloads)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(folders, ["Film.2020.German.1080p.WEB-V3"]);
    }

    /// D136: "Watch Now" passes over the best release when its indexer forbids streaming.
    #[tokio::test(flavor = "multi_thread")]
    async fn watch_now_takes_what_may_stream() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let files = vec![("Film.2020.German.1080p.mkv".to_owned(), film)];
        let best = "INSERT INTO indexer (id, name, protocol, url, streaming, created_at)
                VALUES (2, 'Nur laden', 'newznab', 'http://zwei.test', 0, 0);
            UPDATE release_decision SET indexer_id = 2 WHERE name LIKE '%-V0';";
        let releases = vec![(files.clone(), true), (files, true)];
        let env = watch_now_named(releases, "", best).await;
        let now = watched(&env).await;
        assert_eq!(
            (&now["state"], &now["attempt"]),
            (&json!("ready"), &json!(1)),
            "{now}"
        );
        let name = |s: &mut crate::store::Store| {
            s.conn()
                .query_row("SELECT name FROM download", [], |r| r.get::<_, String>(0))
        };
        let taken = env.state.with_store(name).unwrap().unwrap();
        assert!(taken.ends_with("-V1"), "{taken}");
    }

    /// D136: what comes from an indexer that forbids streaming only downloads. Forbidding it, or
    /// deleting the indexer, ends what plays, also for a reader in the middle of the film.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_indexer_can_forbid_streaming() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let files = vec![("Film.2020.German.1080p.mkv".to_owned(), film)];
        let off = json!({"name": "Test", "protocol": "newznab", "url": "http://127.0.0.1:9", "streaming": false});
        for (method, body, answer) in [
            ("PUT", off, StatusCode::OK),
            ("DELETE", json!(null), StatusCode::NO_CONTENT),
        ] {
            let env = env(&files, Duration::from_millis(30)).await;
            let (state, download) = (&env.state, env.download);
            let sql = |sql: &str| {
                let done = state.with_store(|s| s.conn().execute_batch(sql));
                done.unwrap().unwrap();
            };
            let running = state.with_store(|s| s.download(download));
            let running = running.unwrap().unwrap().unwrap();
            let only_loads = || {
                consider(state, &running, ClientKind::Usenet);
                !lock(&state.streams().considered).contains(&download)
                    && state.streams().source(state, download).is_err()
            };

            // Forbidden while the server was off: a job that waits for its reader loads instead.
            sql("UPDATE indexer SET streaming = 0");
            crate::usenet_engine::set_on_demand(state, &running.client_ref, true).unwrap();
            assert!(only_loads());
            assert!(!crate::usenet_engine::testing::on_demand(
                state,
                &running.client_ref
            ));

            sql("UPDATE indexer SET streaming = 1");
            streamed(state, download).await;
            let film = state.streams().source(state, download).unwrap();
            let read = || film.read_at(state, 0, false, &mut [0; 16]);
            assert_eq!(read().unwrap(), 16);
            let change = request(method, "/api/v1/indexers/1", Some(&env.owner), body);
            assert_eq!(send(&env.app, change).await.0, answer);
            let left = state.with_store(|s| {
                s.conn()
                    .query_row("SELECT COUNT(*) FROM media_file", [], |r| {
                        r.get::<_, i64>(0)
                    })
            });
            assert_eq!(left.unwrap().unwrap(), 0, "{method}");
            assert!(read().is_err(), "{method}");
            assert!(only_loads(), "{method}");
        }
    }

    /// D136: a film forbidden while somebody opens it stays closed, and one that was just opened
    /// closes, before the library knows it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_film_forbidden_while_it_opens_stays_closed() {
        let film = std::fs::read(SAMPLE).unwrap();
        let files = vec![("Film.2020.German.1080p.mkv".to_owned(), film)];
        let forbid = |state: &AppState| {
            state
                .with_store(|s| s.conn().execute("UPDATE indexer SET streaming = 0", []))
                .unwrap()
                .unwrap();
            sweep(state);
            assert!(state.streams().lock_sources().is_empty());
        };
        let slow = env(&files, Duration::from_millis(400)).await;
        // It waits for the first article.
        let opening = std::thread::spawn({
            let (state, download) = (slow.state.clone(), slow.download);
            move || state.streams().source(&state, download).is_ok()
        });
        tokio::time::sleep(Duration::from_millis(150)).await;
        forbid(&slow.state);
        assert!(!opening.join().unwrap());
        assert!(slow.state.streams().lock_sources().is_empty());

        // A sweep of the download poll may come between.
        for swept in [false, true] {
            let env = env(&files, Duration::from_millis(30)).await;
            let film = env.state.streams().source(&env.state, env.download);
            let film = film.unwrap();
            if swept {
                sweep(&env.state);
            }
            forbid(&env.state);
            let read = film.read_at(&env.state, 0, false, &mut [0; 16]);
            assert!(read.is_err(), "{swept}");
        }
    }

    /// Nobody reads a film any more that is not in the library: its volumes close.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_source_nobody_reads_goes() {
        let film = std::fs::read(SAMPLE).unwrap();
        let files = vec![("Film.2020.German.1080p.mkv".to_owned(), film)];
        let env = env(&files, Duration::from_millis(30)).await;
        let known = || env.state.streams().lock_sources().len();
        let film = env.state.streams().source(&env.state, env.download);
        sweep(&env.state);
        assert!(film.is_ok());
        assert_eq!(known(), 1);
        drop(film);
        sweep(&env.state);
        assert_eq!(known(), 0);
    }

    /// Six versions at most; then the wish says why the last one did not play.
    #[tokio::test(flavor = "multi_thread")]
    async fn watch_now_gives_up_after_six_versions() {
        let env = watch_now_env((0..8).map(|_| (compressed(), true)).collect()).await;
        let now = watched(&env).await;
        assert_eq!(
            (&now["state"], &now["attempt"], &now["reason"]),
            (&json!("failed"), &json!(6), &json!("compressed archive")),
            "{now}"
        );
        let (rows, blocked) = downloads_of(&env.state);
        assert_eq!((rows.len(), blocked), (6, 0), "{rows:?}");
        let wish: String = env
            .state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT state FROM wanted WHERE id = 1", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(wish, "monitored");
    }

    /// A RAR set that packed instead of storing.
    fn compressed() -> Vec<(String, Vec<u8>)> {
        let data = vec![7u8; 60_000];
        crate::rar_layout::testing::rar5_set("Film.mkv", &data, 20_000, 3, false)
            .into_iter()
            .enumerate()
            .map(|(i, v)| (format!("film.part{}.rar", i + 1), v))
            .collect()
    }

    /// Measures play-while-downloading against a news server with 30 ms round trip and 40
    /// connections: `U_BENCH_DIR/{plain,encrypted}` each hold the volumes of one film (the
    /// encrypted set with password `geheim123`). Not part of the suite; run it in release:
    /// `cargo test --release -p symmedia --lib bench_play -- --ignored --nocapture`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "measurement: needs U_BENCH_DIR"]
    async fn bench_play_while_downloading() {
        let base = PathBuf::from(std::env::var("U_BENCH_DIR").expect("U_BENCH_DIR"));
        crate::nntp::testing::ON_TIME.store(true, std::sync::atomic::Ordering::Relaxed);
        for (set, suffix, warm) in [
            ("plain", "", false),
            ("encrypted", "{{geheim123}}", false),
            ("plain", "", true),
        ] {
            let mut names: Vec<String> = std::fs::read_dir(base.join(set))
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            let files: Files = names
                .iter()
                .map(|n| (n.clone(), std::fs::read(base.join(set).join(n)).unwrap()))
                .collect();
            let (articles, nzb) = post_files("b", &files, 500_000);
            let count = articles.len();
            let setup = "INSERT INTO title (id, kind, name, year, wikidata_id, created_at, updated_at)
                    VALUES (1, 'movie', 'Film', 2020, 'Q1', 0, 0);
                INSERT INTO wanted (id, kind, name, year, wikidata_id, state, title_id, watch_now, created_at, updated_at)
                    VALUES (1, 'movie', 'Film', 2020, 'Q1', 'downloading', 1, 1, unixepoch(), 0);
                UPDATE usenet_server SET connections = 40;";
            let setup = format!("{setup}{RELEASE}");
            let env = library(articles, Duration::from_millis(30), "movie", &setup, None).await;
            let name = format!("Film.2020.German.720p.WEB{suffix}");
            let state = env.state.clone();
            let (to_row, size, to_read, read) = tokio::task::spawn_blocking(move || {
                let client = state
                    .with_store(|s| s.download_clients())
                    .unwrap()
                    .unwrap()
                    .remove(0);
                // "Jetzt schauen" was pressed a second ago (the indexers are asked meanwhile).
                if warm {
                    crate::usenet_engine::warm(&state);
                    crate::nntp::testing::wait(Duration::from_secs(1));
                }
                let start = Instant::now();
                let job =
                    crate::usenet_engine::add_watched(&state, &client, &name, &nzb).unwrap();
                state
                    .with_store(|s| {
                        s.conn().execute(
                            "INSERT INTO download (id, wanted_id, decision_id, client_id, client_ref, name, protocol, state, created_at, updated_at)
                             VALUES (1, 1, 1, 1, ?1, ?2, 'usenet', 'downloading', 0, 0)",
                            params![job, name],
                        )
                    })
                    .unwrap()
                    .unwrap();
                super::start(&state, 1, 1);
                loop {
                    let ready: i64 = state
                        .with_store(|s| {
                            s.conn().query_row(
                                "SELECT COUNT(*) FROM media_file WHERE stream_download_id = 1",
                                [],
                                |r| r.get(0),
                            )
                        })
                        .unwrap()
                        .unwrap();
                    if ready == 1 {
                        break;
                    }
                    assert!(start.elapsed() < Duration::from_secs(120), "no row");
                    crate::nntp::testing::wait(Duration::from_millis(5));
                }
                let to_row = start.elapsed();
                let url = state.streams().url(&state, 1).unwrap();
                let start = Instant::now();
                let mut body = ureq::get(&url).call().unwrap().into_body().into_reader();
                let mut block = vec![0u8; 1 << 16];
                let mut size = 0u64;
                loop {
                    let n = body.read(&mut block).unwrap();
                    if n == 0 {
                        break;
                    }
                    size += n as u64;
                }
                let read = start.elapsed();
                crate::usenet_engine::shutdown(&state);
                (to_row, size, read, size as f64 / 1e6 / read.as_secs_f64())
            })
            .await
            .unwrap();
            println!(
                "BENCH {set} warm={warm}: {} volumes, {count} articles, row after {} ms, {size} bytes read in {} ms = {read:.1} MB/s",
                names.len(),
                to_row.as_millis(),
                to_read.as_millis(),
            );
        }
    }

    /// D99 for series: a release of exactly one episode plays while it downloads. Its row
    /// does not count as present, so the import takes it over (same id, progress kept), for a
    /// wished episode and for a subscribed series alike.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_single_episode_plays_while_it_downloads() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let files = vec![("a1b2c3.mkv".to_owned(), film.clone())];
        for scope in [r#"'{"season":1,"episode":2,"episodes":[2]}'"#, "NULL"] {
            let setup = format!(
                "INSERT INTO title (id, kind, name, tvmaze_id, created_at, updated_at)
                     VALUES (1, 'series', 'Serie', 9, 0, 0);
                 INSERT INTO episode (id, title_id, season, number, airdate)
                     VALUES (1, 1, 1, 1, '2020-01-01'), (2, 1, 1, 2, '2020-01-08');
                 INSERT INTO wanted (id, kind, name, tvmaze_id, state, title_id, scope, watch_now, created_at, updated_at)
                     VALUES (1, 'series', 'Serie', 9, 'downloading', 1, {scope}, {scope} IS NOT NULL, 0, 0);"
            );
            let env = env_for(
                &files,
                Duration::from_millis(30),
                "Serie.S01E02.German.1080p.WEB",
                "series",
                &setup,
            )
            .await;
            let (state, download) = (env.state.clone(), env.download);
            let (file, rel, _, stream) = streamed(&state, download).await;
            assert_eq!(rel, "Serie/Staffel 01/Serie - S01E02.mkv");
            assert_eq!(stream, Some(download));
            state
                .with_store(|s| {
                    let episode: i64 = s.conn().query_row(
                        "SELECT episode_id FROM media_file WHERE id = ?1",
                        [file],
                        |r| r.get(0),
                    )?;
                    assert_eq!(episode, 2);
                    // Nothing counts it as here yet.
                    let held = s.series_episodes_held(9).unwrap();
                    let release = symmedia_domain::release::parse("Serie.S01E02.German.1080p.WEB");
                    assert!(held.fills_gap(&release));
                    let scope = crate::wanted_scope::SeriesScope {
                        season: 1,
                        episode: Some(2),
                        episodes: vec![2],
                        library_id: None,
                    };
                    assert_eq!(scope.missing(s, Some(9)).unwrap(), [2]);
                    s.conn().execute(
                        "INSERT INTO progress (profile_id, file_id, position, updated_at)
                         SELECT id, ?1, 7, 1 FROM profile LIMIT 1",
                        [file],
                    )
                })
                .unwrap()
                .unwrap();
            let (_, detail) = send(
                &env.app,
                request("GET", "/api/v1/titles/1", Some(&env.owner), json!(null)),
            )
            .await;
            assert_eq!(detail["watch_now_id"], json!(null));
            let wish = if scope == "NULL" {
                json!(null)
            } else {
                json!(1)
            };
            assert_eq!(detail["episodes"][1]["watch_now_id"], wish, "{detail}");
            assert_eq!(detail["episodes"][0]["watch_now_id"], json!(null));

            let st = state.clone();
            tokio::task::spawn_blocking(move || complete_and_import(&st, download))
                .await
                .unwrap();
            let row: (i64, i64, Option<i64>, f64) = state
                .with_store(|s| {
                    s.conn().query_row(
                        "SELECT f.id, f.episode_id, f.stream_download_id, p.position
                         FROM media_file f JOIN progress p ON p.file_id = f.id",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(row, (file, 2, None, 7.0), "{scope}");
            assert!(std::fs::read(env.media.join(&rel)).unwrap() == film);
            if scope != "NULL" {
                let (_, now) = send(
                    &env.app,
                    request("GET", "/api/v1/watch-now/1", Some(&env.owner), json!(null)),
                )
                .await;
                assert_eq!(
                    (&now["state"], &now["file_id"]),
                    (&json!("ready"), &json!(file)),
                    "{now}"
                );
            }
        }
    }

    /// The import takes the provisional row over (same id, mark cleared); a failed download
    /// loses its row.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_import_takes_the_row_over_and_a_failure_removes_it() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let files = vec![("Film.2020.German.1080p.mkv".to_owned(), film.clone())];
        // As in the RAR case, keep articles in flight while the stream opens. A fast
        // loopback download can finish and leave the engine before consider runs.
        let env = env(&files, Duration::from_millis(30)).await;
        let (state, download) = (env.state.clone(), env.download);
        let (file, rel, _, stream) = streamed(&state, download).await;
        assert_eq!(stream, Some(download));
        let st = state.clone();
        let imported = tokio::task::spawn_blocking(move || complete_and_import(&st, download))
            .await
            .unwrap();
        assert_eq!(imported["title_id"], json!(1), "{imported}");
        let row: (i64, String, Option<i64>) = state
            .with_store(|s| {
                s.conn().query_row(
                    "SELECT id, rel_path, stream_download_id FROM media_file WHERE title_id = 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(row, (file, rel.clone(), None));
        assert!(std::fs::read(env.media.join(&rel)).unwrap() == film);

        // The provisional row of a download that failed goes with the next sweep.
        state
            .with_store(|s| {
                s.conn().execute_batch(
                    "INSERT INTO download (id, wanted_id, client_id, client_ref, name, protocol, state, created_at, updated_at)
                         VALUES (99, 1, 1, '999', 'Other', 'usenet', 'failed', 0, 0);
                     INSERT INTO media_file (library_id, rel_path, size, mtime, scanned_at, title_id, stream_download_id)
                         VALUES (1, 'Other/Other.mkv', 1, 0, 0, 1, 99);",
                )
            })
            .unwrap()
            .unwrap();
        sweep(&state);
        let left: i64 = state
            .with_store(|s| {
                s.conn()
                    .query_row("SELECT COUNT(*) FROM media_file", [], |r| r.get(0))
            })
            .unwrap()
            .unwrap();
        assert_eq!(left, 1);
    }

    /// D108: a watch-now film fetches on demand and plays; "keep" completes the download, and
    /// "remove" stops it with its files, its wish and its provisional row. The server offers it
    /// once the engine, a news server and a Usenet indexer are there.
    #[tokio::test(flavor = "multi_thread")]
    async fn watch_now_plays_then_keeps_or_removes() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let files = vec![("Film.2020.German.1080p.mkv".to_owned(), film.clone())];
        for keep in [true, false] {
            let env = env(&files, Duration::from_millis(30)).await;
            let (state, download) = (env.state.clone(), env.download);
            let job = state
                .with_store(|s| s.download(download))
                .unwrap()
                .unwrap()
                .unwrap()
                .client_ref;
            state
                .with_store(|s| s.conn().execute_batch("UPDATE wanted SET watch_now = 1"))
                .unwrap()
                .unwrap();
            crate::usenet_engine::set_on_demand(&state, &job, true).unwrap();
            assert!(crate::watch_now::available(&state));
            // One that forbids it does not count (D136).
            for (streaming, available) in [(0, false), (1, true)] {
                let sql = format!("UPDATE indexer SET streaming = {streaming}");
                let done = state.with_store(|s| s.conn().execute_batch(&sql));
                done.unwrap().unwrap();
                assert_eq!(crate::watch_now::available(&state), available);
            }
            let (_, me) = send(
                &env.app,
                request("GET", "/api/v1/me", Some(&env.owner), json!(null)),
            )
            .await;
            assert_eq!(me["watch_now"], json!(true));

            let (file, _, _, _) = streamed(&state, download).await;
            let (status, now) = send(
                &env.app,
                request("GET", "/api/v1/watch-now/1", Some(&env.owner), json!(null)),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                (&now["state"], &now["file_id"], &now["kept"]),
                (&json!("ready"), &json!(file), &json!(false)),
                "{now}"
            );
            let (_, detail) = send(
                &env.app,
                request("GET", "/api/v1/titles/1", Some(&env.owner), json!(null)),
            )
            .await;
            assert_eq!(
                detail["watch_now_id"],
                json!(1),
                "the title page offers keep"
            );
            if keep {
                let (status, kept) = send(
                    &env.app,
                    request(
                        "POST",
                        "/api/v1/watch-now/1/keep",
                        Some(&env.owner),
                        json!({}),
                    ),
                )
                .await;
                assert_eq!((status, &kept["kept"]), (StatusCode::OK, &json!(true)));
                let st = state.clone();
                let done = tokio::task::spawn_blocking(move || {
                    let start = Instant::now();
                    loop {
                        let item = crate::usenet_engine::status(&st, std::slice::from_ref(&job))
                            .unwrap()
                            .remove(&job)
                            .unwrap();
                        if item.state == crate::downloads::ItemState::Completed {
                            return true;
                        }
                        if start.elapsed() > Duration::from_secs(60) {
                            return false;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                })
                .await
                .unwrap();
                assert!(done, "a kept film downloads completely");
                // Kept films are not removed here.
                let (status, _) = send(
                    &env.app,
                    request(
                        "DELETE",
                        "/api/v1/watch-now/1",
                        Some(&env.owner),
                        json!(null),
                    ),
                )
                .await;
                assert_eq!(status, StatusCode::CONFLICT);
            } else {
                let dir: String = state
                    .with_store(|s| {
                        s.conn().query_row(
                            "SELECT dir FROM usenet_job WHERE id = ?1",
                            [job.parse::<i64>().unwrap()],
                            |r| r.get(0),
                        )
                    })
                    .unwrap()
                    .unwrap();
                assert!(Path::new(&dir).is_dir());
                let (status, _) = send(
                    &env.app,
                    request(
                        "DELETE",
                        "/api/v1/watch-now/1",
                        Some(&env.owner),
                        json!(null),
                    ),
                )
                .await;
                assert_eq!(status, StatusCode::NO_CONTENT);
                assert!(!Path::new(&dir).exists(), "what it fetched is gone");
                let (wish, rows): (String, i64) = state
                    .with_store(|s| {
                        s.conn().query_row(
                            "SELECT state, (SELECT COUNT(*) FROM media_file) FROM wanted WHERE id = 1",
                            [],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                    })
                    .unwrap()
                    .unwrap();
                assert_eq!((wish.as_str(), rows), ("cancelled", 0));
                let (_, now) = send(
                    &env.app,
                    request("GET", "/api/v1/watch-now/1", Some(&env.owner), json!(null)),
                )
                .await;
                assert_eq!(now["state"], json!("gone"));
            }
        }
    }

    /// D108: an unkept watch-now film nobody watched for a day goes with the next poll; one
    /// watched recently stays.
    #[tokio::test(flavor = "multi_thread")]
    async fn unwatched_watch_now_films_expire() {
        if !tools_present() {
            eprintln!("SKIPPED: ffmpeg and ffprobe not on PATH");
            return;
        }
        let film = std::fs::read(SAMPLE).unwrap();
        let files = vec![("Film.2020.German.1080p.mkv".to_owned(), film)];
        let env = env(&files, Duration::from_millis(30)).await;
        let (state, download) = (env.state.clone(), env.download);
        state
            .with_store(|s| s.conn().execute("UPDATE wanted SET watch_now = 1", []))
            .unwrap()
            .unwrap();
        let (file, _, _, _) = streamed(&state, download).await;
        let watched_now = auth::now();
        state
            .with_store(|s| {
                s.conn().execute(
                    "INSERT INTO progress (profile_id, file_id, position, updated_at)
                     SELECT id, ?1, 10, ?2 FROM profile LIMIT 1",
                    params![file, watched_now],
                )
            })
            .unwrap()
            .unwrap();
        let st = state.clone();
        tokio::task::spawn_blocking(move || crate::watch_now::expire(&st))
            .await
            .unwrap();
        let wish = |state: &AppState| -> String {
            state
                .with_store(|s| {
                    s.conn()
                        .query_row("SELECT state FROM wanted WHERE id = 1", [], |r| r.get(0))
                })
                .unwrap()
                .unwrap()
        };
        assert_eq!(wish(&state), "downloading", "watched recently: stays");
        state
            .with_store(|s| s.conn().execute("UPDATE progress SET updated_at = 0", []))
            .unwrap()
            .unwrap();
        let st = state.clone();
        tokio::task::spawn_blocking(move || crate::watch_now::expire(&st))
            .await
            .unwrap();
        assert_eq!(wish(&state), "cancelled");
    }
}
