//! Spike S3 (throwaway): NZB -> NNTP (N connections) -> yEnc with CRC check -> files ->
//! PAR2 verify and repair (par2-rs) -> RAR extraction (unrar-rs, rar or 7zz) -> SHA-256.
//!
//!     s3-engine NZB HOST:PORT CONNECTIONS WORKDIR BACKEND
//!
//! BACKEND is `unrar-rs`, `rar` or `7zz`. Prints one JSON report on stdout.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

struct Segment {
    file: usize,
    msgid: String,
}

struct NzbFile {
    subject: String,
    segments: usize,
}

fn parse_nzb(path: &Path) -> (Vec<NzbFile>, Vec<Segment>) {
    use quick_xml::events::Event;
    let xml = fs::read_to_string(path).expect("nzb");
    let mut reader = quick_xml::Reader::from_str(&xml);
    let (mut files, mut segs) = (Vec::new(), Vec::new());
    let mut in_segment = false;
    loop {
        match reader.read_event().expect("xml") {
            Event::Start(e) if e.name().as_ref() == "file" => {
                let subject = e
                    .attributes()
                    .flatten()
                    .find(|a| a.key.as_ref() == "subject")
                    .map(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).unwrap().into_owned())
                    .unwrap_or_default();
                files.push(NzbFile { subject, segments: 0 });
            }
            Event::Start(e) if e.name().as_ref() == "segment" => in_segment = true,
            Event::Text(t) if in_segment => {
                let id = t.xml10_content().trim().to_owned();
                let file = files.len() - 1;
                files[file].segments += 1;
                segs.push(Segment { file, msgid: id });
            }
            Event::End(e) if e.name().as_ref() == "segment" => in_segment = false,
            Event::Eof => break,
            _ => {}
        }
    }
    (files, segs)
}

/// Name from a subject like `[1/9] - "name.rar" yEnc (1/14)`.
fn subject_name(subject: &str) -> String {
    subject.split('"').nth(1).unwrap_or(subject).to_owned()
}

enum Outcome {
    Part { file: usize, name: String, size: u64, begin: u64, data: Vec<u8>, crc_ok: bool },
    Missing { file: usize },
    Broken { file: usize, why: String },
}

fn attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let at = line.find(&format!(" {key}="))? + key.len() + 2;
    let rest = &line[at..];
    // `name=` runs to the end of the line, everything else to the next space.
    Some(if key == "name" { rest } else { rest.split(' ').next().unwrap_or(rest) })
}

/// Decodes one yEnc part from an article body (lines without CRLF, dot-unstuffed).
fn yenc_decode(lines: &[Vec<u8>]) -> Result<(String, u64, u64, Vec<u8>, bool), String> {
    let mut name = None;
    let (mut size, mut begin, mut pcrc) = (0u64, 1u64, None);
    let mut data = Vec::with_capacity(800_000);
    let mut in_data = false;
    for line in lines {
        if line.starts_with(b"=ybegin ") {
            let l = String::from_utf8_lossy(line);
            name = attr(&l, "name").map(str::to_owned);
            size = attr(&l, "size").and_then(|v| v.parse().ok()).unwrap_or(0);
            in_data = true;
            continue;
        }
        if line.starts_with(b"=ypart ") {
            let l = String::from_utf8_lossy(line);
            begin = attr(&l, "begin").and_then(|v| v.parse().ok()).unwrap_or(1);
            continue;
        }
        if line.starts_with(b"=yend") {
            let l = String::from_utf8_lossy(line);
            pcrc = attr(&l, "pcrc32").and_then(|v| u32::from_str_radix(v, 16).ok());
            break;
        }
        if !in_data {
            continue;
        }
        let mut esc = false;
        for &b in line {
            if esc {
                data.push(b.wrapping_sub(64).wrapping_sub(42));
                esc = false;
            } else if b == b'=' {
                esc = true;
            } else {
                data.push(b.wrapping_sub(42));
            }
        }
    }
    let name = name.ok_or("no =ybegin")?;
    let crc_ok = pcrc.is_some_and(|c| c == crc32fast::hash(&data));
    Ok((name, size, begin, data, crc_ok))
}

fn worker(addr: String, queue: Arc<Mutex<VecDeque<Segment>>>, tx: mpsc::Sender<Outcome>) {
    let stream = (0..20)
        .find_map(|i| {
            TcpStream::connect(&addr).ok().or_else(|| {
                std::thread::sleep(std::time::Duration::from_millis(50 * (i + 1)));
                None
            })
        })
        .expect("connect");
    stream.set_nodelay(true).ok();
    let mut w = stream.try_clone().unwrap();
    let mut r = BufReader::with_capacity(1 << 20, stream);
    let mut line = Vec::new();
    r.read_until(b'\n', &mut line).unwrap();
    assert!(line.starts_with(b"200") || line.starts_with(b"201"), "greeting");
    loop {
        let Some(seg) = queue.lock().unwrap().pop_front() else {
            let _ = w.write_all(b"QUIT\r\n");
            return;
        };
        w.write_all(format!("BODY <{}>\r\n", seg.msgid).as_bytes()).unwrap();
        line.clear();
        r.read_until(b'\n', &mut line).unwrap();
        if line.starts_with(b"430") {
            tx.send(Outcome::Missing { file: seg.file }).unwrap();
            continue;
        }
        assert!(line.starts_with(b"222"), "{}", String::from_utf8_lossy(&line));
        let mut lines = Vec::new();
        loop {
            let mut l = Vec::new();
            r.read_until(b'\n', &mut l).unwrap();
            while l.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                l.pop();
            }
            if l == b"." {
                break;
            }
            if l.starts_with(b"..") {
                l.remove(0);
            }
            lines.push(l);
        }
        match yenc_decode(&lines) {
            Ok((name, size, begin, data, crc_ok)) => {
                tx.send(Outcome::Part { file: seg.file, name, size, begin, data, crc_ok }).unwrap()
            }
            Err(why) => tx.send(Outcome::Broken { file: seg.file, why }).unwrap(),
        }
    }
}

fn sha256(path: &Path) -> String {
    let mut f = File::open(path).unwrap();
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    hex::encode(h.finalize())
}

/// RAR volumes in set order: `x.part01.rar`, `x.part02.rar` ... or `x.rar`, `x.r00`, `x.r01` ...
fn rar_volumes(dir: &Path) -> Vec<PathBuf> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            let l = n.to_lowercase();
            l.ends_with(".rar") || (l.len() > 4 && l.as_bytes()[l.len() - 4] == b'.' && l[l.len() - 3..].starts_with('r')
                && l[l.len() - 2..].chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    let key = |n: &String| -> (u32, u32) {
        let l = n.to_lowercase();
        if let Some(p) = l.rfind(".part") {
            let num = l[p + 5..l.len() - 4].parse().unwrap_or(0);
            return (0, num);
        }
        if l.ends_with(".rar") { (0, 0) } else { (1, l[l.len() - 2..].parse().unwrap_or(0)) }
    };
    names.sort_by_key(key);
    names.into_iter().map(|n| dir.join(n)).collect()
}

fn extract(backend: &str, volumes: &[PathBuf], out: &Path) -> Result<(), String> {
    fs::create_dir_all(out).unwrap();
    let first = volumes.first().ok_or("no RAR volume")?;
    match backend {
        "unrar-rs" => {
            // Every volume, so members that start in a later volume are listed too.
            let readers = volumes
                .iter()
                .map(|v| File::open(v).map(|f| Box::new(f) as Box<dyn unrar_rs::ReadSeek>))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            let mut archive = unrar_rs::RarArchive::open_volumes(readers).map_err(|e| e.to_string())?;
            let names: Vec<String> = archive.entries().map(|m| m.name.clone()).collect();
            for (i, name) in names.iter().enumerate() {
                let target = out.join(Path::new(name).file_name().unwrap());
                let mut f = File::create(&target).map_err(|e| e.to_string())?;
                archive.by_index(i).map_err(|e| e.to_string())?.copy_to(&mut f).map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        "rar" => rar::Archive::extract_all(first.to_str().unwrap(), out.to_str().unwrap(), "")
            .map(|_| ())
            .map_err(|e| format!("{e:?}")),
        "7zz" => {
            let exe = std::env::var("S3_7ZZ").unwrap_or_else(|_| "7zz".into());
            let o = std::process::Command::new(exe)
                .arg("x").arg("-y").arg(format!("-o{}", out.display())).arg(first)
                .output().map_err(|e| e.to_string())?;
            if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stdout).lines().rev().take(3).collect::<Vec<_>>().join(" | ")) }
        }
        other => Err(format!("unknown backend {other}")),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (nzb, addr, conns, work, backend) = (Path::new(&a[1]), a[2].clone(), a[3].parse::<usize>().unwrap(), PathBuf::from(&a[4]), a[5].as_str());
    let dl = work.join("download");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&dl).unwrap();
    let mut report = serde_json::Map::new();

    let t0 = Instant::now();
    let (files, segs) = parse_nzb(nzb);
    report.insert("files".into(), json!(files.len()));
    report.insert("articles".into(), json!(segs.len()));
    let queue = Arc::new(Mutex::new(segs.into_iter().collect::<VecDeque<_>>()));
    let (tx, rx) = mpsc::channel();
    let handles: Vec<_> = (0..conns)
        .map(|_| {
            let (q, tx, addr) = (queue.clone(), tx.clone(), addr.clone());
            std::thread::spawn(move || worker(addr, q, tx))
        })
        .collect();
    drop(tx);
    let mut open: BTreeMap<String, File> = BTreeMap::new();
    let (mut bytes, mut missing, mut crc_bad, mut broken) = (0u64, Vec::new(), Vec::new(), Vec::new());
    for o in rx {
        match o {
            Outcome::Part { file, name, size, begin, data, crc_ok } => {
                let f = open.entry(name.clone()).or_insert_with(|| {
                    let f = OpenOptions::new().create(true).truncate(false).write(true).open(dl.join(&name)).unwrap();
                    f.set_len(size).unwrap();
                    f
                });
                f.write_at(&data, begin - 1).unwrap();
                bytes += data.len() as u64;
                if !crc_ok {
                    crc_bad.push(json!({"file": name, "begin": begin}));
                }
                let _ = file;
            }
            Outcome::Missing { file } => missing.push(subject_name(&files[file].subject)),
            Outcome::Broken { file, why } => broken.push(json!({"file": subject_name(&files[file].subject), "why": why})),
        }
    }
    for h in handles {
        h.join().unwrap();
    }
    drop(open);
    let secs = t0.elapsed().as_secs_f64();
    report.insert("download".into(), json!({"seconds": secs, "bytes": bytes, "mb_per_s": bytes as f64 / 1e6 / secs,
        "missing_articles": missing.len(), "missing_in": missing, "crc_mismatch": crc_bad, "broken": broken}));

    // PAR2: verify, repair if needed.
    let t1 = Instant::now();
    let par2s: Vec<PathBuf> = fs::read_dir(&dl).unwrap().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "par2")).collect();
    let options = par2_rs::Par2RepairerOptions::new(dl.clone(), par2s);
    let par2 = match par2_rs::Par2Repairer::new(options).verify_or_repair() {
        Ok(o) => json!({"status": format!("{:?}", o.status), "missing_blocks": o.missing_blocks,
            "recovery_blocks_available": o.recovery_blocks_available, "recovery_blocks_used": o.recovery_blocks_used,
            "files_damaged": o.files_damaged, "files_missing": o.files_missing, "bytes_reconstructed": o.bytes_reconstructed,
            "seconds": t1.elapsed().as_secs_f64()}),
        Err(e) => json!({"status": "error", "error": e.to_string()}),
    };
    let ok = matches!(par2["status"].as_str(), Some("Verified" | "Repaired"));
    report.insert("par2".into(), par2);
    let posted: BTreeMap<String, String> = fs::read_dir(&dl).unwrap().flatten()
        .filter(|e| !e.file_name().to_string_lossy().ends_with(".1"))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), sha256(&e.path()))).collect();
    report.insert("posted_sha256".into(), json!(posted));

    // RAR: only after a verified or repaired set.
    if ok {
        let t2 = Instant::now();
        let ex = work.join("extracted");
        let volumes = rar_volumes(&dl);
        let res = extract(backend, &volumes, &ex);
        let mut out = BTreeMap::new();
        if res.is_ok() {
            for e in fs::read_dir(&ex).unwrap().flatten() {
                out.insert(e.file_name().to_string_lossy().into_owned(), sha256(&e.path()));
            }
        }
        report.insert("extract".into(), json!({"backend": backend, "volumes": volumes.len(), "error": res.err(),
            "seconds": t2.elapsed().as_secs_f64(), "sha256": out}));
    } else {
        report.insert("extract".into(), Value::Null);
    }
    report.insert("total_seconds".into(), json!(t0.elapsed().as_secs_f64()));
    println!("{}", Value::Object(report));
}
