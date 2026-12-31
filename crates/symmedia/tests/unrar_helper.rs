//! The RAR extraction helper as a real process (#51, D94).

use std::path::{Path, PathBuf};

use symmedia::unrar;

fn helper() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_symmedia-unrar"))
}

/// A broken archive fails in the helper; its message reaches the server and nothing is written.
#[test]
fn broken_archive_fails_in_the_helper() {
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("broken.rar");
    std::fs::write(&volume, b"Rar!\x1a\x07\x01\x00 not really an archive").unwrap();
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let err = unrar::extract(
        helper(),
        &out,
        &[volume],
        None,
        std::sync::Arc::new(|| u64::MAX),
    )
    .unwrap_err();
    assert!(err.starts_with("RAR: "), "{err}");
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
}

/// RAR5 variable length integer.
fn vint(mut n: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// One RAR5 block: CRC32, size, then `body` (type, flags and the rest).
fn block(body: &[u8], out: &mut Vec<u8>) {
    let mut sized = Vec::new();
    vint(body.len() as u64, &mut sized);
    sized.extend_from_slice(body);
    out.extend_from_slice(&crc32(&sized).to_le_bytes());
    out.extend_from_slice(&sized);
}

/// A RAR5 archive whose members are stored uncompressed, built here so the test needs no
/// archiver and no foreign file.
fn stored_rar5(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    block(&[1, 0, 0], &mut out); // main header: type 1, no flags, no archive flags
    for (name, data) in members {
        let mut body = Vec::new();
        vint(2, &mut body); // file header
        vint(0x02, &mut body); // a data area follows
        vint(data.len() as u64, &mut body); // packed size
        vint(0x04, &mut body); // file flags: CRC32 present
        vint(data.len() as u64, &mut body); // unpacked size
        vint(0x20, &mut body); // attributes
        body.extend_from_slice(&crc32(data).to_le_bytes());
        vint(0, &mut body); // compression: version 0, store
        vint(1, &mut body); // host OS: Unix
        vint(name.len() as u64, &mut body);
        body.extend_from_slice(name.as_bytes());
        block(&body, &mut out);
        out.extend_from_slice(data);
    }
    block(&[5, 0, 0], &mut out); // end of archive
    out
}

/// A real archive comes out byte for byte, without spike data (#14: the read path is checked on
/// every `make check`, including when the archive lies on an external volume on macOS).
#[test]
fn a_stored_archive_comes_out_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let film: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let volume = dir.path().join("release.rar");
    std::fs::write(
        &volume,
        stored_rar5(&[("Film/film.mkv", &film), ("film.nfo", b"nfo")]),
    )
    .unwrap();
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    unrar::extract(
        helper(),
        &out,
        &[volume],
        None,
        std::sync::Arc::new(|| u64::MAX),
    )
    .unwrap();
    assert_eq!(std::fs::read(out.join("Film/film.mkv")).unwrap(), film);
    assert_eq!(std::fs::read(out.join("film.nfo")).unwrap(), b"nfo");
}

/// Without the helper nothing is extracted in the server process instead.
#[test]
fn a_missing_helper_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("a.rar");
    std::fs::write(&volume, b"Rar!").unwrap();
    let err = unrar::extract(
        &dir.path().join("missing"),
        dir.path(),
        &[volume],
        None,
        std::sync::Arc::new(|| u64::MAX),
    )
    .unwrap_err();
    assert!(err.contains("extraction helper"), "{err}");
}

/// The multi-volume RAR5 release of spike S3 (`S3_OUT`, D55) comes out byte for byte.
#[test]
fn multi_volume_release_of_spike_s3() {
    let Ok(s3) = std::env::var("S3_OUT") else {
        eprintln!("S3_OUT not set, skipping");
        return;
    };
    let name = "Alpha.2026.German.1080p.WEB.h264-S3TEST";
    let volumes: Vec<PathBuf> = (1..=5)
        .map(|n| {
            Path::new(&s3).join("rar").join(name).join(format!(
                "alpha.2026.german.1080p.web.h264-s3test.part{n}.rar"
            ))
        })
        .collect();
    let out = tempfile::tempdir().unwrap();
    unrar::extract(
        helper(),
        out.path(),
        &volumes,
        None,
        std::sync::Arc::new(|| u64::MAX),
    )
    .unwrap();
    let source = Path::new(&s3)
        .join("src")
        .join(name)
        .join(format!("{name}.mkv"));
    let extracted = out.path().join(format!("{name}.mkv"));
    assert_eq!(
        std::fs::read(extracted).unwrap(),
        std::fs::read(source).unwrap()
    );
}

/// Sets RARLAB's `rar` wrote with a password (provenance in the fixtures README): the helper
/// takes the password over its socket, names a missing or wrong one and yields the film.
#[test]
fn encrypted_sets_take_their_password() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let film = std::fs::read(fixtures.join("keyframes_2s.mkv")).unwrap();
    for (set, password, len) in [
        ("rar5-hp", "geheim123", film.len()),
        ("rar5-p", "geheim123", 60_001),
        ("rar5-m3", "geheim123", 60_001),
        ("rar4-p", "Schlüssel-Ärger", 60_001),
        ("rar4-hp", "geheim123", 60_001),
    ] {
        let volumes: Vec<PathBuf> = (1..)
            .map(|n| fixtures.join(format!("rar/{set}.part{n}.rar")))
            .take_while(|p| p.is_file())
            .collect();
        let out = tempfile::tempdir().unwrap();
        let extract = |password| {
            unrar::extract(
                helper(),
                out.path(),
                &volumes,
                password,
                std::sync::Arc::new(|| u64::MAX),
            )
        };
        assert_eq!(
            extract(None).unwrap_err(),
            "encrypted archive without a password",
            "{set}"
        );
        assert_eq!(
            extract(Some("falsch")).unwrap_err(),
            "wrong password for the archive",
            "{set}"
        );
        assert!(!out.path().join("Film.mkv").exists(), "{set}");
        extract(Some(password)).unwrap_or_else(|e| panic!("{set}: {e}"));
        assert!(
            std::fs::read(out.path().join("Film.mkv")).unwrap() == film[..len],
            "{set}"
        );
    }
}
