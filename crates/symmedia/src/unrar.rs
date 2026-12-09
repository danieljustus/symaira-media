//! RAR extraction in its own process (#51, D94).
//!
//! Archives from Usenet are foreign input, and the RAR parser holds a lot of unsafe code. The
//! server therefore never parses them itself: it opens the volumes, hands them to the helper
//! `symmedia-unrar` as file descriptors 3.., and writes the members the helper streams back,
//! checking every name. The helper opens no path of its own (the volumes come through
//! `/dev/fd`), so on macOS it runs in the App Sandbox without any file access; a crash or a
//! corrupted parser state ends only the helper.
//!
//! Frames on the helper's stdout: one tag byte, a big endian `u32` length, the body.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use command_fds::{CommandFdExt, FdMapping};

/// Name of the helper binary next to `symmedia`.
pub const HELPER: &str = "symmedia-unrar";
/// Descriptor of the first volume in the helper.
const FIRST_FD: i32 = 3;
/// Limits the server holds the helper to; a compromised helper cannot make it buffer more.
const MAX_NAME: usize = 4096;
const MAX_CHUNK: usize = 1 << 20;
const MAX_MESSAGE: usize = 4096;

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

/// Extracts the RAR `volumes` (first volume first) into `dir` through the `helper`.
pub fn extract(helper: &Path, dir: &Path, volumes: &[PathBuf]) -> Result<(), String> {
    let mut mappings = Vec::with_capacity(volumes.len());
    for (i, volume) in volumes.iter().enumerate() {
        let file = File::open(volume).map_err(|e| format!("RAR: {}: {e}", volume.display()))?;
        let child_fd = i32::try_from(i)
            .ok()
            .and_then(|i| i.checked_add(FIRST_FD))
            .ok_or("RAR: too many volumes")?;
        mappings.push(FdMapping {
            parent_fd: file.into(),
            child_fd,
        });
    }
    let mut command = Command::new(helper);
    command
        .arg(volumes.len().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
        .fd_mappings(mappings)
        .map_err(|e| format!("RAR: {e}"))?;
    let mut child = command
        .spawn()
        .map_err(|e| format!("RAR: extraction helper {}: {e}", helper.display()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or("RAR: no output from the extraction helper")?;
    let received = receive(dir, BufReader::new(stdout));
    if received.is_err() {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|e| format!("RAR: extraction helper: {e}"))?;
    match received {
        Ok(()) if status.success() => Ok(()),
        Ok(()) => Err(format!("RAR: extraction helper ended with {status}")),
        Err(e) => Err(e),
    }
}

/// Writes the members of a frame stream into `dir`; a member that does not finish is removed.
fn receive(dir: &Path, mut input: impl Read) -> Result<(), String> {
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
            (DATA, Some((target, file))) => file
                .write_all(&body)
                .map_err(|e| format!("{}: {e}", target.display()))?,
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

/// The helper: `symmedia-unrar <volume count>`, volumes on descriptors 3.., frames on stdout.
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
    // Through /dev/fd: no unsafe code, and the sandbox allows it while it refuses every path.
    let fd = usize::try_from(FIRST_FD).unwrap_or(3);
    let readers = (fd..fd + count)
        .map(|n| {
            File::open(format!("/dev/fd/{n}")).map(|f| Box::new(f) as Box<dyn unrar_rs::ReadSeek>)
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("RAR: {e}"))?;
    let mut archive = unrar_rs::RarArchive::open_volumes(readers).map_err(|e| refuse(&e))?;
    let members: Vec<(usize, unrar_rs::MemberInfo)> = archive.entries().enumerate().collect();
    let io = |e: io::Error| format!("RAR: {e}");
    for (i, member) in members {
        if member.is_directory {
            continue;
        }
        frame(out, FILE, member.name.as_bytes()).map_err(io)?;
        let entry = archive.by_index(i).map_err(|e| refuse(&e))?;
        entry.copy_to(&mut Chunks(out)).map_err(|e| refuse(&e))?;
        frame(out, END, b"").map_err(io)?;
    }
    Ok(())
}

fn refuse(e: &unrar_rs::RarError) -> String {
    use unrar_rs::RarError;
    match e {
        RarError::EncryptedArchive
        | RarError::EncryptedMember { .. }
        | RarError::InvalidPassword
        | RarError::WrongPassword { .. } => "encrypted archive".to_owned(),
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
        receive(dir.path(), data.as_slice()).unwrap();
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
            let err = receive(dir.path(), stream(&[(FILE, name), (DONE, b"")]).as_slice());
            assert!(err.unwrap_err().starts_with("RAR: unsafe member name"));
        }
    }

    #[test]
    fn a_failure_or_a_stop_removes_the_unfinished_member() {
        let dir = tempfile::tempdir().unwrap();
        let failed = stream(&[(FILE, b"a.mkv"), (DATA, b"x"), (FAIL, b"encrypted archive")]);
        assert_eq!(
            receive(dir.path(), failed.as_slice()).unwrap_err(),
            "encrypted archive"
        );
        let stopped = stream(&[(FILE, b"b.mkv"), (DATA, b"x")]);
        assert_eq!(
            receive(dir.path(), stopped.as_slice()).unwrap_err(),
            "RAR: the extraction helper stopped"
        );
        assert!(!dir.path().join("a.mkv").exists() && !dir.path().join("b.mkv").exists());
    }

    #[test]
    fn oversized_or_misplaced_frames_end_the_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let mut long = vec![DATA];
        long.extend((MAX_CHUNK as u32 + 1).to_be_bytes());
        assert!(receive(dir.path(), long.as_slice()).is_err());
        let orphan = stream(&[(DATA, b"x"), (DONE, b"")]);
        assert!(
            receive(dir.path(), orphan.as_slice())
                .unwrap_err()
                .contains("unexpected frame")
        );
    }
}
