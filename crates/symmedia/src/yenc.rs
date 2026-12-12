//! yEnc decoding for the built-in Usenet engine (M2b; yEnc 1.3). One article body in, one part
//! out: its place in the file (`begin`, 1-based), the bytes and a checked CRC32. A part whose
//! length or CRC does not match is an error; the engine treats it like a missing article, so a
//! backup server or PAR2 can fill in.

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum YencError {
    #[error("no yEnc header")]
    NoHeader,
    #[error("no yEnc trailer")]
    NoTrailer,
    #[error("bad yEnc header: {0}")]
    Header(String),
    #[error("part has {got} bytes, header says {want}")]
    Length { got: u64, want: u64 },
    #[error("CRC mismatch: {got:08x}, header says {want:08x}")]
    Crc { got: u32, want: u32 },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Part {
    /// File name from `=ybegin name=`.
    pub name: String,
    /// Size of the whole file.
    pub file_size: u64,
    /// First byte of this part in the file, 1-based (yEnc counts from 1).
    pub begin: u64,
    pub data: Vec<u8>,
}

/// Value of `key=` in a header line; `name=` runs to the end of the line.
fn attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!(" {key}=");
    let at = line.find(&needle)? + needle.len();
    let rest = &line[at..];
    Some(if key == "name" {
        rest.trim_end()
    } else {
        rest.split(' ').next().unwrap_or(rest)
    })
}

fn number(line: &str, key: &str) -> Result<Option<u64>, YencError> {
    attr(line, key)
        .map(|v| {
            v.parse()
                .map_err(|_| YencError::Header(format!("{key}={v}")))
        })
        .transpose()
}

fn crc_attr(line: &str, key: &str) -> Result<Option<u32>, YencError> {
    attr(line, key)
        .map(|v| {
            // Some posters write fewer than eight digits or upper case; both parse.
            u32::from_str_radix(v.trim(), 16).map_err(|_| YencError::Header(format!("{key}={v}")))
        })
        .transpose()
}

/// Decodes an article body (dot-unstuffed, lines ending in `\n` or `\r\n`).
pub fn decode(body: &[u8]) -> Result<Part, YencError> {
    let mut lines = body
        .split(|b| *b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let header = lines
        .by_ref()
        .find(|l| l.starts_with(b"=ybegin "))
        .ok_or(YencError::NoHeader)?;
    let header = String::from_utf8_lossy(header).into_owned();
    let name = attr(&header, "name")
        .filter(|n| !n.is_empty())
        .ok_or_else(|| YencError::Header("no name".into()))?
        .to_owned();
    let file_size = number(&header, "size")?.ok_or_else(|| YencError::Header("no size".into()))?;
    let multipart = attr(&header, "part").is_some();
    let mut range = None;
    let mut data = Vec::with_capacity(usize::try_from(file_size.min(4 << 20)).unwrap_or(0));
    let mut trailer = None;
    let mut escaped = false;
    for line in lines {
        if line.starts_with(b"=ypart ") && data.is_empty() && range.is_none() {
            let l = String::from_utf8_lossy(line);
            let begin = number(&l, "begin")?.ok_or_else(|| YencError::Header("no begin".into()))?;
            let end = number(&l, "end")?.ok_or_else(|| YencError::Header("no end".into()))?;
            if begin == 0 || end < begin || end > file_size {
                return Err(YencError::Header(format!("begin={begin} end={end}")));
            }
            range = Some((begin, end));
            continue;
        }
        if line.starts_with(b"=yend") {
            trailer = Some(String::from_utf8_lossy(line).into_owned());
            break;
        }
        for &b in line {
            if escaped {
                data.push(b.wrapping_sub(106)); // 64 + 42
                escaped = false;
            } else if b == b'=' {
                escaped = true;
            } else {
                data.push(b.wrapping_sub(42));
            }
        }
    }
    let trailer = trailer.ok_or(YencError::NoTrailer)?;
    if multipart && range.is_none() {
        return Err(YencError::Header("multipart without =ypart".into()));
    }
    let (begin, end) = range.unwrap_or((1, file_size));
    let got = data.len() as u64;
    for want in [Some(end - begin + 1), number(&trailer, "size")?]
        .into_iter()
        .flatten()
    {
        if got != want {
            return Err(YencError::Length { got, want });
        }
    }
    // A part carries pcrc32; a single-part article may carry only crc32 (the whole file).
    let want = match crc_attr(&trailer, "pcrc32")? {
        Some(c) => Some(c),
        None if !multipart => crc_attr(&trailer, "crc32")?,
        None => None,
    };
    if let Some(want) = want {
        let got = crc32(&data);
        if got != want {
            return Err(YencError::Crc { got, want });
        }
    }
    Ok(Part {
        name,
        file_size,
        begin,
        data,
    })
}

// ponytail: table CRC32 (IEEE) keeps the dependency list short; par2-rs brings crc-turbo in
// phase 4, switch to it if decoding ever shows up in a profile.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    });
    !data
        .iter()
        .fold(!0u32, |c, &b| table[usize::from((c as u8) ^ b)] ^ (c >> 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/yenc");

    #[test]
    fn crc32_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    /// Bit-equal to the Python reference (`tests/contract/make_fixtures.py`, see the README in
    /// the fixture folder): every byte value, escapes at line starts and ends, three parts.
    #[test]
    fn python_reference_bit_equal() {
        let original = std::fs::read(format!("{FIXTURES}/original.bin")).unwrap();
        let mut file = vec![0u8; original.len()];
        for n in 1..=3 {
            let body = std::fs::read(format!("{FIXTURES}/part{n}.txt")).unwrap();
            let part = decode(&body).unwrap();
            assert_eq!(part.name, "reference.bin");
            assert_eq!(part.file_size, original.len() as u64);
            let at = usize::try_from(part.begin - 1).unwrap();
            file[at..at + part.data.len()].copy_from_slice(&part.data);
        }
        assert_eq!(file, original);
    }

    #[test]
    fn damage_is_an_error() {
        let body = std::fs::read(format!("{FIXTURES}/part2.txt")).unwrap();
        // One flipped byte in the data (not in a header line).
        let mut bad = body.clone();
        // A plain data byte (no escape around it) that stays plain when changed, so only the
        // value differs and the length still matches.
        let start = bad.windows(7).position(|w| w == b"=ypart ").unwrap();
        let start = start + bad[start..].iter().position(|b| *b == b'\n').unwrap() + 1;
        let plain = |b: u8| !matches!(b, b'=' | b'\r' | b'\n');
        let at = (start + 1..bad.len())
            .find(|&i| bad[i - 1] != b'=' && plain(bad[i]) && plain(bad[i].wrapping_add(1)))
            .unwrap();
        bad[at] = bad[at].wrapping_add(1);
        assert!(matches!(decode(&bad), Err(YencError::Crc { .. })));
        // A cut-off article: no trailer.
        let cut = &body[..body.len() / 2];
        assert_eq!(decode(cut), Err(YencError::NoTrailer));
        assert_eq!(decode(b"just text\n"), Err(YencError::NoHeader));
        // A lost line: the length check catches it before the CRC.
        let text = String::from_utf8_lossy(&body);
        let mut lines: Vec<&str> = text.split("\r\n").collect();
        lines.remove(4);
        assert!(matches!(
            decode(lines.join("\r\n").as_bytes()),
            Err(YencError::Length { .. })
        ));
    }

    #[test]
    fn single_part_with_file_crc() {
        // "Hi" encodes to 0x72 0x93; a single-part article checks crc32 of the whole file.
        let mut raw = b"=ybegin line=128 size=2 name=a b.txt\r\n\x72\x93\r\n".to_vec();
        raw.extend(format!("=yend size=2 crc32={:08X}\r\n", crc32(b"Hi")).as_bytes());
        let part = decode(&raw).unwrap();
        assert_eq!(part.name, "a b.txt");
        assert_eq!((part.begin, part.data.as_slice()), (1, b"Hi".as_slice()));
    }
}
