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
    let err = unrar::extract(helper(), &out, &[volume]).unwrap_err();
    assert!(err.starts_with("RAR: "), "{err}");
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
}

/// Without the helper nothing is extracted in the server process instead.
#[test]
fn a_missing_helper_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("a.rar");
    std::fs::write(&volume, b"Rar!").unwrap();
    let err = unrar::extract(&dir.path().join("missing"), dir.path(), &[volume]).unwrap_err();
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
    unrar::extract(helper(), out.path(), &volumes).unwrap();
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
