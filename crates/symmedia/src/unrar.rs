//! RAR and 7z extraction in its own process (#51, D94).
//!
//! Archives from Usenet are foreign input, and the RAR parser holds a lot of unsafe code. The
//! server therefore never parses them itself: it opens the volumes, hands their descriptors to the
//! helper `symmedia-unrar` over a Unix socket on its stdin (`SCM_RIGHTS`), and writes the members
//! the helper streams back, checking every name. The helper opens no path of its own, so on macOS
//! it runs in the App Sandbox without any file access; a crash or a corrupted parser state ends
//! only the helper, and a helper that stops writing is ended after [`IDLE`].
//!
//! The descriptors travel over the socket rather than through `/dev/fd`: on macOS opening
//! `/dev/fd/N` opens the file again, and for a file on an external volume that open waits for the
//! removable volume permission forever (#14). Received descriptors need no open at all.
//!
//! The password of an encrypted archive goes over the same socket ahead of the descriptors (a
//! big endian `u32` length, then the bytes; empty for none), never in the arguments or the
//! environment.
//!
//! Frames on the helper's stdout: one tag byte, a big endian `u32` length, the body.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, IoSlice, IoSliceMut, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::rar_layout::{NO_PASSWORD, WRONG_PASSWORD};
use crate::sevenz;

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};

/// Name of the helper binary next to `symmedia`.
pub const HELPER: &str = "symmedia-unrar";
/// Volume descriptors per socket message, far below every system's limit for one message.
const FDS_PER_MESSAGE: usize = 16;
/// The helper is ended when it writes nothing for this long (a parser stuck in a loop, a read
/// that never returns), so it fails the job instead of holding it; detected within twice this.
const IDLE: Duration = Duration::from_secs(300);
/// Limits the server holds the helper to; a compromised helper cannot make it buffer more.
const MAX_NAME: usize = 4096;
const MAX_CHUNK: usize = 1 << 20;
const MAX_MESSAGE: usize = 4096;
/// Longest password taken over.
const MAX_PASSWORD: usize = 256;

/// The bytes that may be written to the drive at this moment.
pub type Room = Arc<dyn Fn() -> u64 + Send + Sync>;

/// After so many bytes the room is asked for again: others write to the drive, too.
const GRANT: u64 = 256 << 20;

const TOO_BIG: &str = "RAR: the archive unpacks to more than fits above the disk reserve";

/// A member starts; body: its name.
const FILE: u8 = b'F';
/// Bytes of the current member.
const DATA: u8 = b'D';
/// The current member is complete.
const END: u8 = b'E';
/// The archive is complete; last frame.
const DONE: u8 = b'Z';
/// Extraction failed; body: the message; last frame.
const FAIL: u8 = b'X';

/// The helper next to the running server (`Contents/Helpers` in the macOS app, `/usr/local/bin`
/// in the image); a bare name when that cannot be found.
pub fn default_helper() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(HELPER)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(HELPER))
}

/// Extracts the RAR or 7z `volumes` (first volume first) into `dir` through the `helper`, with
/// the `password` when the archive is encrypted. A wrong one fails with
/// [`WRONG_PASSWORD`](crate::rar_layout::WRONG_PASSWORD), a missing one with
/// [`NO_PASSWORD`](crate::rar_layout::NO_PASSWORD). It ends when `room` has none left: a small
/// archive can unpack to more than any drive holds.
pub fn extract(
    helper: &Path,
    dir: &Path,
    volumes: &[PathBuf],
    password: Option<&str>,
    room: Room,
) -> Result<(), String> {
    run(helper, dir, volumes, password, room, IDLE)
}

fn run(
    helper: &Path,
    dir: &Path,
    volumes: &[PathBuf],
    password: Option<&str>,
    room: Room,
    idle: Duration,
) -> Result<(), String> {
    let files = volumes
        .iter()
        .map(|volume| File::open(volume).map_err(|e| format!("RAR: {}: {e}", volume.display())))
        .collect::<Result<Vec<_>, _>>()?;
    let (ours, theirs) = UnixStream::pair().map_err(|e| format!("RAR: {e}"))?;
    // The command, and with it our copy of the helper's end, is gone after this statement, so
    // the helper sees the end of the volumes once `ours` is dropped.
    let mut child = Command::new(helper)
        .arg(volumes.len().to_string())
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("RAR: extraction helper {}: {e}", helper.display()))?;
    let sent = send_password(&ours, password.unwrap_or_default())
        .and_then(|()| send_volumes(&ours, &files));
    drop(ours);
    drop(files);
    let stdout = child.stdout.take();
    let (Ok(()), Some(stdout)) = (sent, stdout) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("RAR: the extraction helper did not take the volumes".to_owned());
    };
    let alive = Arc::new(AtomicBool::new(false));
    let (done, finished) = mpsc::channel();
    let reader = {
        let alive = Arc::clone(&alive);
        let dir = dir.to_path_buf();
        std::thread::spawn(move || {
            let received = receive(&dir, BufReader::new(Watched(stdout, alive)), &*room);
            let _ = done.send(());
            received
        })
    };
    let mut stalled = false;
    while let Err(mpsc::RecvTimeoutError::Timeout) = finished.recv_timeout(idle) {
        if !alive.swap(false, Ordering::Relaxed) {
            stalled = true;
            break;
        }
    }
    if stalled {
        let _ = child.kill();
    }
    let received = reader
        .join()
        .unwrap_or_else(|_| Err("RAR: the extraction helper stopped".to_owned()));
    if received.is_err() {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|e| format!("RAR: extraction helper: {e}"))?;
    if stalled {
        return Err(format!(
            "RAR: the extraction helper wrote nothing for {} s and was stopped",
            idle.as_secs()
        ));
    }
    match received {
        Ok(()) if status.success() => Ok(()),
        Ok(()) => Err(format!("RAR: extraction helper ended with {status}")),
        Err(e) => Err(e),
    }
}

/// A reader that notes every read that brought bytes.
struct Watched<R>(R, Arc<AtomicBool>);

impl<R: Read> Read for Watched<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        if n > 0 {
            self.1.store(true, Ordering::Relaxed);
        }
        Ok(n)
    }
}

fn send_password(mut socket: &UnixStream, password: &str) -> Result<(), String> {
    let len = u32::try_from(password.len()).map_err(|_| "RAR: password too long")?;
    socket
        .write_all(&len.to_be_bytes())
        .and_then(|()| socket.write_all(password.as_bytes()))
        .map_err(|e| format!("RAR: {e}"))
}

/// Reads exactly the password, so none of the descriptor messages behind it is consumed.
fn receive_password(mut socket: &UnixStream) -> Result<Option<String>, String> {
    let bad = |_| "RAR: the password did not arrive".to_owned();
    let mut len = [0u8; 4];
    socket.read_exact(&mut len).map_err(bad)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_PASSWORD {
        return Err("RAR: password too long".to_owned());
    }
    let mut password = vec![0u8; len];
    socket.read_exact(&mut password).map_err(bad)?;
    let password =
        String::from_utf8(password).map_err(|_| "RAR: the password is not UTF-8".to_owned())?;
    Ok((!password.is_empty()).then_some(password))
}

/// Sends the volume descriptors in order, a few per message with one byte each.
fn send_volumes(socket: &UnixStream, files: &[File]) -> Result<(), String> {
    for chunk in files.chunks(FDS_PER_MESSAGE) {
        let fds: Vec<BorrowedFd<'_>> = chunk.iter().map(AsFd::as_fd).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(FDS_PER_MESSAGE))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
            return Err("RAR: volume descriptors do not fit".to_owned());
        }
        rustix::net::sendmsg(
            socket,
            &[IoSlice::new(&[0])],
            &mut control,
            SendFlags::empty(),
        )
        .map_err(|e| format!("RAR: {e}"))?;
    }
    Ok(())
}

/// Receives volume descriptors until the server closes the socket.
fn receive_volumes(socket: impl AsFd) -> Result<Vec<File>, String> {
    let mut files = Vec::new();
    loop {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(FDS_PER_MESSAGE))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let mut byte = [0u8; 1];
        let msg = rustix::net::recvmsg(
            &socket,
            &mut [IoSliceMut::new(&mut byte)],
            &mut control,
            RecvFlags::empty(),
        )
        .map_err(|e| format!("RAR: {e}"))?;
        if msg.flags.contains(ReturnFlags::CTRUNC) {
            return Err("RAR: volume descriptors were cut off".to_owned());
        }
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                files.extend(fds.map(File::from));
            }
        }
        if msg.bytes == 0 {
            return Ok(files);
        }
    }
}

/// Writes the members of a frame stream into `dir`; a member that does not finish is removed.
fn receive(dir: &Path, mut input: impl Read, room: impl Fn() -> u64) -> Result<(), String> {
    let mut granted = 0;
    let mut current: Option<(PathBuf, File)> = None;
    let result = (|| loop {
        let (tag, body) =
            read_frame(&mut input).map_err(|_| "RAR: the extraction helper stopped".to_owned())?;
        match (tag, current.as_mut()) {
            (FILE, None) => {
                let name = String::from_utf8(body).map_err(|_| "RAR: member name is not UTF-8")?;
                let target = member_path(dir, &name)?;
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                let file =
                    File::create(&target).map_err(|e| format!("{}: {e}", target.display()))?;
                current = Some((target, file));
            }
            (DATA, Some((target, file))) => {
                let bytes = body.len() as u64;
                if granted < bytes {
                    granted = room().min(GRANT);
                }
                granted = granted.checked_sub(bytes).ok_or(TOO_BIG)?;
                file.write_all(&body)
                    .map_err(|e| format!("{}: {e}", target.display()))?;
            }
            (END, Some(_)) => current = None,
            (DONE, None) => return Ok(()),
            (FAIL, _) => return Err(String::from_utf8_lossy(&body).into_owned()),
            _ => {
                return Err(format!(
                    "RAR: unexpected frame {:?} from the helper",
                    tag as char
                ));
            }
        }
    })();
    if result.is_err()
        && let Some((target, file)) = current.take()
    {
        drop(file);
        let _ = std::fs::remove_file(target);
    }
    result
}

/// Names come sanitised from unrar-rs; the server still accepts only plain parts below `dir`.
fn member_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let rel = Path::new(name);
    if name.is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(format!("RAR: unsafe member name {name:.80}"));
    }
    Ok(dir.join(rel))
}

fn read_frame(input: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    input.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let max = match head[0] {
        FILE => MAX_NAME,
        DATA => MAX_CHUNK,
        FAIL => MAX_MESSAGE,
        _ => 0,
    };
    if len > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too long"));
    }
    let mut body = vec![0u8; len];
    input.read_exact(&mut body)?;
    Ok((head[0], body))
}

fn frame(out: &mut impl Write, tag: u8, body: &[u8]) -> io::Result<()> {
    let len = u32::try_from(body.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    out.write_all(&[tag])?;
    out.write_all(&len.to_be_bytes())?;
    out.write_all(body)
}

/// Member data as `DATA` frames.
struct Chunks<'a, W: Write>(&'a mut W);

impl<W: Write> Write for Chunks<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(MAX_CHUNK);
        if n > 0 {
            frame(self.0, DATA, &buf[..n])?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// The helper: `symmedia-unrar <volume count>`, password and volume descriptors on the socket
/// on stdin, frames on stdout.
pub fn helper_main() -> ExitCode {
    let count = std::env::args()
        .nth(1)
        .and_then(|a| a.parse::<usize>().ok())
        .unwrap_or(0);
    let mut out = BufWriter::new(io::stdout().lock());
    let result = stream_archive(count, &mut out);
    let last = match &result {
        Ok(()) => frame(&mut out, DONE, b""),
        Err(message) => {
            let message = message.as_bytes();
            frame(&mut out, FAIL, &message[..message.len().min(MAX_MESSAGE)])
        }
    };
    if last.and_then(|()| out.flush()).is_err() || result.is_err() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn stream_archive(count: usize, out: &mut impl Write) -> Result<(), String> {
    if count == 0 {
        return Err("RAR: no volumes".to_owned());
    }
    // Not `io::stdin()`: it buffers, and a read past the password would drop descriptors.
    let socket = UnixStream::from(
        io::stdin()
            .as_fd()
            .try_clone_to_owned()
            .map_err(|e| format!("RAR: {e}"))?,
    );
    let password = receive_password(&socket)?;
    let volumes = receive_volumes(&socket)?;
    if volumes.len() != count {
        return Err(format!(
            "RAR: expected {count} volumes, received {}",
            volumes.len()
        ));
    }
    let mut head = [0u8; 6];
    if volumes[0].read_at(&mut head, 0).is_ok() && sevenz::is_7z(&head) {
        return stream_7z(volumes, password.as_deref(), out);
    }
    let refuse = |e: unrar_rs::RarError| refuse(&e, password.is_some());
    let mut readers = volumes
        .into_iter()
        .map(|f| Box::new(f) as Box<dyn unrar_rs::ReadSeek>);
    let mut archive = match &password {
        None => unrar_rs::RarArchive::open_volumes(readers.collect()).map_err(refuse)?,
        // Encrypted headers are read with the password already.
        Some(password) => {
            let first = readers.next().ok_or("RAR: no volumes")?;
            let mut archive =
                unrar_rs::RarArchive::open_with_password(first, password).map_err(refuse)?;
            for (i, reader) in readers.enumerate() {
                archive.add_volume(i + 1, reader).map_err(refuse)?;
            }
            archive
        }
    };
    let members: Vec<(usize, unrar_rs::MemberInfo)> = archive.entries().enumerate().collect();
    let io = |e: io::Error| format!("RAR: {e}");
    for (i, member) in members {
        if member.is_directory {
            continue;
        }
        frame(out, FILE, member.name.as_bytes()).map_err(io)?;
        let entry = archive.by_index(i).map_err(refuse)?;
        entry.copy_to(&mut Chunks(out)).map_err(|e| {
            // Without a password check in the headers (RAR4), a wrong one shows only as
            // a checksum that does not match.
            if member.is_encrypted
                && password.is_some()
                && matches!(e, unrar_rs::RarError::DataCrcMismatch { .. })
            {
                WRONG_PASSWORD.to_owned()
            } else {
                refuse(e)
            }
        })?;
        frame(out, END, b"").map_err(io)?;
    }
    Ok(())
}

fn stream_7z(parts: Vec<File>, password: Option<&str>, out: &mut impl Write) -> Result<(), String> {
    let refuse = |e: sevenz_rust2::Error| sevenz::refuse(&e, password.is_some());
    let archive = sevenz::Joined::new(parts).map_err(|e| format!("7z: {e}"))?;
    let key = password.map_or_else(sevenz_rust2::Password::empty, Into::into);
    let mut archive =
        sevenz_rust2::ArchiveReader::new_with_memory_limit(archive, key, sevenz::MEMORY_KB)
            .map_err(refuse)?;
    let table = archive.archive();
    let locked = (0..table.files.len()).any(|i| table.is_file_encrypted(i));
    let result = archive.for_each_entries(|entry, data| {
        if !entry.is_directory && !entry.is_anti_item {
            frame(out, FILE, entry.name.replace('\\', "/").as_bytes())?;
            io::copy(data, &mut Chunks(out))?;
            frame(out, END, b"")?;
        }
        Ok(true)
    });
    result.map_err(|e| match e {
        // Stored data has no password check of its own: a wrong one shows as a checksum.
        sevenz_rust2::Error::ChecksumVerificationFailed if locked => WRONG_PASSWORD.to_owned(),
        e => refuse(e),
    })
}

fn refuse(e: &unrar_rs::RarError, had_password: bool) -> String {
    use unrar_rs::RarError;
    match e {
        RarError::EncryptedArchive | RarError::EncryptedMember { .. } if !had_password => {
            NO_PASSWORD.to_owned()
        }
        RarError::EncryptedArchive
        | RarError::EncryptedMember { .. }
        | RarError::InvalidPassword
        | RarError::WrongPassword { .. } => WRONG_PASSWORD.to_owned(),
        // RAR4 headers carry no password check: a wrong one reads as damage.
        RarError::CorruptArchive { detail }
            if had_password && detail.contains("wrong password") =>
        {
            WRONG_PASSWORD.to_owned()
        }
        other => format!("RAR: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(frames: &[(u8, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (tag, body) in frames {
            frame(&mut out, *tag, body).unwrap();
        }
        out
    }

    #[test]
    fn members_arrive_in_their_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut data = Vec::new();
        frame(&mut data, FILE, b"Film/film.mkv").unwrap();
        // Large writes are cut into chunks the server accepts.
        Chunks(&mut data)
            .write_all(&vec![7u8; MAX_CHUNK + 10])
            .unwrap();
        frame(&mut data, END, b"").unwrap();
        data.extend(stream(&[
            (FILE, b"film.nfo"),
            (DATA, b"nfo"),
            (END, b""),
            (DONE, b""),
        ]));
        receive(dir.path(), data.as_slice(), || u64::MAX).unwrap();
        assert_eq!(
            std::fs::metadata(dir.path().join("Film/film.mkv"))
                .unwrap()
                .len(),
            MAX_CHUNK as u64 + 10
        );
        assert_eq!(std::fs::read(dir.path().join("film.nfo")).unwrap(), b"nfo");
    }

    #[test]
    fn names_outside_the_folder_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        for name in [&b"../escape"[..], b"/etc/passwd", b""] {
            let err = receive(
                dir.path(),
                stream(&[(FILE, name), (DONE, b"")]).as_slice(),
                || u64::MAX,
            );
            assert!(err.unwrap_err().starts_with("RAR: unsafe member name"));
        }
    }

    #[test]
    fn an_archive_larger_than_the_room_ends_the_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("a.mkv");
        let room = |drive: u64| {
            let film = film.clone();
            move || drive - film.metadata().map_or(0, |m| m.len())
        };
        let bomb = stream(&[
            (FILE, b"a.mkv"),
            (DATA, b"12345"),
            (DATA, b"67890"),
            (END, b""),
            (DONE, b""),
        ]);
        assert_eq!(
            receive(dir.path(), bomb.as_slice(), room(9)).unwrap_err(),
            TOO_BIG
        );
        assert!(!dir.path().join("a.mkv").exists());
        receive(dir.path(), bomb.as_slice(), room(10)).unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("a.mkv")).unwrap(),
            b"1234567890"
        );
    }

    #[test]
    fn a_failure_or_a_stop_removes_the_unfinished_member() {
        let dir = tempfile::tempdir().unwrap();
        let failed = stream(&[(FILE, b"a.mkv"), (DATA, b"x"), (FAIL, b"encrypted archive")]);
        assert_eq!(
            receive(dir.path(), failed.as_slice(), || u64::MAX).unwrap_err(),
            "encrypted archive"
        );
        let stopped = stream(&[(FILE, b"b.mkv"), (DATA, b"x")]);
        assert_eq!(
            receive(dir.path(), stopped.as_slice(), || u64::MAX).unwrap_err(),
            "RAR: the extraction helper stopped"
        );
        assert!(!dir.path().join("a.mkv").exists() && !dir.path().join("b.mkv").exists());
    }

    #[test]
    fn volumes_cross_the_socket_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<File> = (0..FDS_PER_MESSAGE * 2 + 3)
            .map(|i| {
                let path = dir.path().join(format!("v{i}"));
                std::fs::write(&path, i.to_string()).unwrap();
                File::open(path).unwrap()
            })
            .collect();
        let (ours, theirs) = UnixStream::pair().unwrap();
        let sender = std::thread::spawn(move || {
            send_volumes(&ours, &files).unwrap();
        });
        let received = receive_volumes(&theirs).unwrap();
        sender.join().unwrap();
        assert_eq!(received.len(), FDS_PER_MESSAGE * 2 + 3);
        for (i, mut file) in received.into_iter().enumerate() {
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            assert_eq!(text, i.to_string());
        }
    }

    /// A helper that writes nothing is stopped instead of holding the job (#14).
    #[test]
    fn a_silent_helper_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let volumes: Vec<PathBuf> = (0..30)
            .map(|i| {
                let path = dir.path().join(format!("v{i}.rar"));
                std::fs::write(&path, b"Rar!").unwrap();
                path
            })
            .collect();
        // `sleep 30` stands in for a helper stuck in a loop.
        let start = std::time::Instant::now();
        let err = run(
            Path::new("/bin/sleep"),
            dir.path(),
            &volumes,
            None,
            Arc::new(|| u64::MAX),
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert!(err.contains("wrote nothing"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn oversized_or_misplaced_frames_end_the_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let mut long = vec![DATA];
        long.extend((MAX_CHUNK as u32 + 1).to_be_bytes());
        assert!(receive(dir.path(), long.as_slice(), || u64::MAX).is_err());
        let orphan = stream(&[(DATA, b"x"), (DONE, b"")]);
        assert!(
            receive(dir.path(), orphan.as_slice(), || u64::MAX)
                .unwrap_err()
                .contains("unexpected frame")
        );
    }
}
