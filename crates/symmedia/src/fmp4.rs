//! Minimal fragmented-MP4 surgery for HLS segments.
//!
//! ffmpeg ends a stream-copied segment by decode time, so the next segment's keyframe (and with
//! B-frame pyramids a few frames after it) end up at the tail of the previous segment. With
//! `frag_keyframe` that overshoot is exactly the last fragment's video track. This module drops that
//! video track fragment (and its bytes in the mdat) and keeps the audio of the same fragment, so
//! segments neither overlap nor leave a sound gap.

use std::io::Read;

/// One top-level box: kind and byte range in the buffer.
#[derive(Clone, Copy, Debug)]
struct BoxRef {
    kind: [u8; 4],
    start: usize,
    end: usize,
    header: usize,
}

fn boxes(data: &[u8], from: usize, to: usize) -> Result<Vec<BoxRef>, String> {
    let mut out = Vec::new();
    let mut i = from;
    while i + 8 <= to {
        let size32 = u32::from_be_bytes(data[i..i + 4].try_into().unwrap_or_default()) as usize;
        let mut kind = [0u8; 4];
        kind.copy_from_slice(&data[i + 4..i + 8]);
        let (size, header) = match size32 {
            1 if i + 16 <= to => (
                u64::from_be_bytes(data[i + 8..i + 16].try_into().unwrap_or_default()) as usize,
                16,
            ),
            0 => (to - i, 8),
            s => (s, 8),
        };
        if size < header || size > to - i {
            return Err("truncated MP4 box".into());
        }
        out.push(BoxRef {
            kind,
            start: i,
            end: i + size,
            header,
        });
        i += size;
    }
    Ok(out)
}

/// Contents of the direct children of one kind; also reads the index of whole files (`keyframes`).
pub(crate) fn children<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<Vec<&'a [u8]>, String> {
    Ok(boxes(data, 0, data.len())?
        .into_iter()
        .filter(|b| &b.kind == kind)
        .map(|b| &data[b.start + b.header..b.end])
        .collect())
}

/// Reads fragmented MP4 while it is being written: `init` gets `ftyp` and `moov`, `fragment` every
/// `moof` with its `mdat` as soon as both are complete. More than `limit` bytes are an error.
pub fn read_fragments(
    mut source: impl Read,
    limit: u64,
    mut init: impl FnMut(Vec<u8>) -> Result<(), String>,
    mut fragment: impl FnMut(Vec<u8>) -> Result<(), String>,
) -> Result<(), String> {
    let (mut data, mut left, mut any) = (Vec::new(), limit, false);
    loop {
        let before = data.len();
        let Some(kind) = read_box(&mut source, &mut left, &mut data)? else {
            break;
        };
        match &kind {
            b"ftyp" | b"moof" => {}
            b"moov" => init(std::mem::take(&mut data))?,
            b"mdat" => {
                any = true;
                fragment(std::mem::take(&mut data))?;
            }
            _ => data.truncate(before),
        }
    }
    if any {
        Ok(())
    } else {
        Err("ffmpeg produced no fragment".into())
    }
}

/// Appends the next top-level box to `data`; `None` at the end of the source.
fn read_box(
    source: &mut impl Read,
    left: &mut u64,
    data: &mut Vec<u8>,
) -> Result<Option<[u8; 4]>, String> {
    let from = data.len();
    let mut read = |data: &mut Vec<u8>, count: u64| -> Result<u64, String> {
        let got = source.by_ref().take(count).read_to_end(data);
        got.map(|n| n as u64).map_err(|e| e.to_string())
    };
    match read(data, 8)? {
        0 => return Ok(None),
        8 => {}
        _ => return Err("truncated MP4 box".into()),
    }
    let mut kind = [0u8; 4];
    kind.copy_from_slice(&data[from + 4..from + 8]);
    let (size, header) = match u32_at(data, from) {
        1 if read(data, 8)? == 8 => {
            let size = data[from + 8..from + 16].try_into().unwrap_or_default();
            (u64::from_be_bytes(size), 16)
        }
        size => (u64::from(size), 8),
    };
    if size < header {
        return Err("truncated MP4 box".into());
    }
    if size > *left {
        return Err("ffmpeg's output is larger than a segment may be".into());
    }
    *left -= size;
    if read(data, size - header)? < size - header {
        return Err("truncated MP4 box".into());
    }
    Ok(Some(kind))
}

fn u32_at(d: &[u8], i: usize) -> u32 {
    u32::from_be_bytes(d[i..i + 4].try_into().unwrap_or_default())
}

/// Track id to timescale, from the init segment's `trak/tkhd` and `trak/mdia/mdhd`.
pub fn timescales(init: &[u8]) -> Result<Vec<(u32, u32)>, String> {
    let mut out = Vec::new();
    for top in boxes(init, 0, init.len())? {
        if &top.kind != b"moov" {
            continue;
        }
        for trak in boxes(init, top.start + top.header, top.end)? {
            if &trak.kind != b"trak" {
                continue;
            }
            let (mut id, mut scale) = (None, None);
            for b in boxes(init, trak.start + trak.header, trak.end)? {
                let body = b.start + b.header;
                match &b.kind {
                    b"tkhd" => {
                        let version = init[body];
                        id = Some(u32_at(init, body + if version == 1 { 20 } else { 12 }));
                    }
                    b"mdia" => {
                        for m in boxes(init, body, b.end)? {
                            if &m.kind == b"mdhd" {
                                let mb = m.start + m.header;
                                let version = init[mb];
                                scale = Some(u32_at(init, mb + if version == 1 { 20 } else { 12 }));
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let (Some(id), Some(scale)) = (id, scale) {
                out.push((id, scale));
            }
        }
    }
    Ok(out)
}

/// The track fragments of a media segment.
fn trafs(media: &[u8]) -> Result<Vec<BoxRef>, String> {
    let mut out = Vec::new();
    for moof in boxes(media, 0, media.len())? {
        if &moof.kind == b"moof" {
            let inside = boxes(media, moof.start + moof.header, moof.end)?;
            out.extend(inside.into_iter().filter(|b| &b.kind == b"traf"));
        }
    }
    Ok(out)
}

/// Track, begin and end of every track fragment in a media segment: decode times in ticks of the
/// track, signed.
pub fn spans(media: &[u8]) -> Result<Vec<(u32, i64, i64)>, String> {
    let mut out = Vec::new();
    for traf in trafs(media)? {
        let (mut track, mut each, mut from, mut length) = (0, 0, 0, 0);
        for b in boxes(media, traf.start + traf.header, traf.end)? {
            let body = b.start + b.header;
            let flags = u32_at(media, body) & 0x00FF_FFFF;
            match &b.kind {
                b"tfhd" => {
                    track = u32_at(media, body + 4);
                    if flags & 0x8 != 0 {
                        let before = 8 * (flags & 0x1) + 4 * (flags >> 1 & 0x1);
                        each = i64::from(u32_at(media, body + 8 + before as usize));
                    }
                }
                b"tfdt" if media[body] == 1 => {
                    let time = media[body + 4..body + 12].try_into().unwrap_or_default();
                    from = i64::from_be_bytes(time);
                }
                b"tfdt" => from = i64::from(u32_at(media, body + 4)),
                b"trun" => {
                    let count = u32_at(media, body + 4) as usize;
                    let samples = body + 8 + 4 * (flags & 0x5).count_ones() as usize;
                    let step = 4 * (flags & 0xF00).count_ones() as usize;
                    length += match flags & 0x100 {
                        0 => count as i64 * each,
                        _ => (0..count)
                            .map(|n| i64::from(u32_at(media, samples + n * step)))
                            .sum(),
                    };
                }
                _ => {}
            }
        }
        out.push((track, from, from + length));
    }
    Ok(out)
}

/// Files all track fragments of a media segment under `track`.
pub fn set_track(media: &mut [u8], track: u32) -> Result<(), String> {
    for traf in trafs(media)? {
        for b in boxes(media, traf.start + traf.header, traf.end)? {
            if &b.kind == b"tfhd" {
                let id = b.start + b.header + 4;
                media[id..id + 4].copy_from_slice(&track.to_be_bytes());
            }
        }
    }
    Ok(())
}

/// First presentation time (in track ticks) of a `traf`: tfdt plus the first sample's composition offset.
fn traf_first_pts(d: &[u8], traf: BoxRef) -> Result<(u32, Option<i64>), String> {
    let (mut track, mut base, mut cto) = (0u32, None, 0i64);
    for b in boxes(d, traf.start + traf.header, traf.end)? {
        let body = b.start + b.header;
        match &b.kind {
            b"tfhd" => track = u32_at(d, body + 4),
            b"tfdt" => {
                base = Some(if d[body] == 1 {
                    u64::from_be_bytes(d[body + 4..body + 12].try_into().unwrap_or_default()) as i64
                } else {
                    i64::from(u32_at(d, body + 4))
                });
            }
            b"trun" => {
                let version = d[body];
                let flags = u32_at(d, body) & 0x00FF_FFFF;
                let count = u32_at(d, body + 4);
                if count == 0 || flags & 0x800 == 0 {
                    continue;
                }
                let mut p = body + 8;
                if flags & 0x1 != 0 {
                    p += 4;
                }
                if flags & 0x4 != 0 {
                    p += 4;
                }
                if flags & 0x100 != 0 {
                    p += 4;
                }
                if flags & 0x200 != 0 {
                    p += 4;
                }
                if flags & 0x400 != 0 {
                    p += 4;
                }
                let raw = u32_at(d, p);
                cto = if version == 1 {
                    i64::from(raw as i32)
                } else {
                    i64::from(raw)
                };
            }
            _ => {}
        }
    }
    Ok((track, base.map(|b| b + cto)))
}

/// Removes the video part of trailing fragments whose video starts at or after `end_secs`.
/// `video_track` and `timescale` come from [`timescales`]; returns the media segment unchanged when
/// there is nothing to cut.
pub fn trim_video_tail(
    media: &[u8],
    video_track: u32,
    timescale: u32,
    end_secs: f64,
) -> Result<Vec<u8>, String> {
    let top = boxes(media, 0, media.len())?;
    // Half a frame at 24 fps of slack against rounding of the planned end.
    let limit = ((end_secs - 0.02) * f64::from(timescale)) as i64;
    let mut out = Vec::with_capacity(media.len());
    let mut i = 0;
    while i < top.len() {
        let b = top[i];
        if &b.kind != b"moof" {
            out.extend_from_slice(&media[b.start..b.end]);
            i += 1;
            continue;
        }
        let trafs: Vec<BoxRef> = boxes(media, b.start + b.header, b.end)?
            .into_iter()
            .filter(|t| &t.kind == b"traf")
            .collect();
        let mut drop = None;
        for t in &trafs {
            let (track, pts) = traf_first_pts(media, *t)?;
            if track == video_track && pts.is_some_and(|p| p >= limit) {
                drop = Some(*t);
            }
        }
        let Some(cut) = drop else {
            out.extend_from_slice(&media[b.start..b.end]);
            i += 1;
            continue;
        };
        if trafs.len() == 1 {
            // Only video in this fragment: drop the fragment and its mdat.
            i += 1;
            if top.get(i).is_some_and(|m| &m.kind == b"mdat") {
                i += 1;
            }
            continue;
        }
        let Some(mdat) = top.get(i + 1).copied().filter(|m| &m.kind == b"mdat") else {
            return Err("fragment without mdat".into());
        };
        // The video samples' bytes leave the mdat as well: AVPlayer's AC-3 and E-AC-3 reader
        // trips over bytes no track points to (the stream then runs about 3 % slow and the sound
        // drops out after a while), AAC plays either way.
        let (cut_from, cut_len) = traf_data(media, b.start, cut)?;
        let payload = mdat.start + mdat.header;
        if cut_from < payload || cut_from + cut_len > mdat.end {
            return Err("video data outside its mdat".into());
        }
        let removed = cut.end - cut.start;
        let mut moof = Vec::with_capacity(b.end - b.start - removed);
        moof.extend_from_slice(&media[b.start..cut.start]);
        moof.extend_from_slice(&media[cut.end..b.end]);
        let new_size = (b.end - b.start - removed) as u32;
        moof[0..4].copy_from_slice(&new_size.to_be_bytes());
        // Old absolute data position to the new offset from the moof start (8-byte mdat header).
        let new_payload = moof.len() + 8;
        let relocate = |abs: usize| -> Option<i64> {
            if abs < payload || (abs >= cut_from && abs < cut_from + cut_len) {
                return None;
            }
            let shifted = if abs >= cut_from + cut_len {
                abs - cut_len
            } else {
                abs
            };
            Some((new_payload + shifted - payload) as i64)
        };
        fix_data_offsets(&mut moof, b.start, &relocate)?;
        let mut body = Vec::with_capacity(mdat.end - payload - cut_len);
        body.extend_from_slice(&media[payload..cut_from]);
        body.extend_from_slice(&media[cut_from + cut_len..mdat.end]);
        out.extend_from_slice(&moof);
        out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&body);
        i += 2;
    }
    Ok(out)
}

/// Absolute byte position and length of a `traf`'s sample data (`default_base_moof`: offsets
/// count from the moof start). Sample sizes come from the `trun` or the `tfhd` default.
fn traf_data(d: &[u8], moof_start: usize, traf: BoxRef) -> Result<(usize, usize), String> {
    let mut default_size = None;
    let (mut start, mut len) = (None, 0usize);
    for b in boxes(d, traf.start + traf.header, traf.end)? {
        let body = b.start + b.header;
        let flags = u32_at(d, body) & 0x00FF_FFFF;
        match &b.kind {
            b"tfhd" => {
                if flags & 0x1 != 0 {
                    return Err("explicit base data offset".into());
                }
                let mut p = body + 8;
                for (bit, width) in [(0x2, 4), (0x8, 4)] {
                    if flags & bit != 0 {
                        p += width;
                    }
                }
                if flags & 0x10 != 0 {
                    default_size = Some(u32_at(d, p) as usize);
                }
            }
            b"trun" => {
                let count = u32_at(d, body + 4) as usize;
                let mut p = body + 8;
                if flags & 0x1 == 0 {
                    return Err("trun without data offset".into());
                }
                let offset = u32_at(d, p) as i32 as i64;
                p += 4;
                if start.is_none() {
                    start = Some(moof_start as i64 + offset);
                }
                if flags & 0x4 != 0 {
                    p += 4;
                }
                let per_sample = [0x100, 0x200, 0x400, 0x800]
                    .iter()
                    .filter(|bit| flags & **bit != 0)
                    .count()
                    * 4;
                for n in 0..count {
                    let mut q = p + n * per_sample;
                    if flags & 0x100 != 0 {
                        q += 4;
                    }
                    len += if flags & 0x200 != 0 {
                        u32_at(d, q) as usize
                    } else {
                        default_size.ok_or("no sample size")?
                    };
                }
            }
            _ => {}
        }
    }
    let start = start.ok_or("traf without trun")?;
    usize::try_from(start)
        .map(|s| (s, len))
        .map_err(|_| "negative data offset".into())
}

/// Points every trun data offset of a rebuilt moof at its sample data's new place; `relocate`
/// maps the old absolute position (moof at `moof_start`) to the new offset.
fn fix_data_offsets(
    moof: &mut [u8],
    moof_start: usize,
    relocate: &dyn Fn(usize) -> Option<i64>,
) -> Result<(), String> {
    let header = 8;
    for t in boxes(moof, header, moof.len())? {
        if &t.kind != b"traf" {
            continue;
        }
        for r in boxes(moof, t.start + t.header, t.end)? {
            if &r.kind != b"trun" {
                continue;
            }
            let body = r.start + r.header;
            let flags = u32_at(moof, body) & 0x00FF_FFFF;
            if flags & 0x1 != 0 {
                let p = body + 8;
                let old = moof_start as i64 + i64::from(u32_at(moof, p) as i32);
                let new = usize::try_from(old)
                    .ok()
                    .and_then(relocate)
                    .ok_or("data offset into removed data")?;
                moof[p..p + 4].copy_from_slice(&(new as i32).to_be_bytes());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(body);
        b
    }

    /// traf with tfhd (default-base-is-moof), tfdt v1 and a trun with data offset and sizes.
    fn traf(track: u32, tfdt: u64, offset: i32, sizes: &[u32]) -> Vec<u8> {
        let mut tfhd = 0x0002_0000u32.to_be_bytes().to_vec();
        tfhd.extend(track.to_be_bytes());
        let mut tfdt_body = 0x0100_0000u32.to_be_bytes().to_vec();
        tfdt_body.extend(tfdt.to_be_bytes());
        let mut trun = 0x0000_0201u32.to_be_bytes().to_vec();
        trun.extend((sizes.len() as u32).to_be_bytes());
        trun.extend(offset.to_be_bytes());
        for s in sizes {
            trun.extend(s.to_be_bytes());
        }
        let mut body = boxed(b"tfhd", &tfhd);
        body.extend(boxed(b"tfdt", &tfdt_body));
        body.extend(boxed(b"trun", &trun));
        boxed(b"traf", &body)
    }

    /// One fragment: video then audio data in one mdat, as ffmpeg writes it.
    fn fragment(video_tfdt: u64, video: &[u8], audio: &[u8]) -> Vec<u8> {
        let probe = |vo: i32, ao: i32| {
            let mut body = boxed(b"mfhd", &[0, 0, 0, 0, 0, 0, 0, 1]);
            body.extend(traf(1, video_tfdt, vo, &[video.len() as u32]));
            body.extend(traf(2, 0, ao, &[audio.len() as u32]));
            boxed(b"moof", &body)
        };
        let len = probe(0, 0).len() as i32;
        let mut out = probe(len + 8, len + 8 + video.len() as i32);
        let mut data = video.to_vec();
        data.extend_from_slice(audio);
        out.extend(boxed(b"mdat", &data));
        out
    }

    /// A source that hands out a few bytes at a time, like a pipe.
    struct Drops<'a>(&'a [u8]);

    impl Read for Drops<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.0.len()).min(5);
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn fragments_are_handed_on_one_by_one() {
        let (one, two) = (fragment(0, b"VVVV", b"aa"), fragment(6000, b"WW", b"bbb"));
        let head = [boxed(b"ftyp", b"iso6"), boxed(b"moov", b"tracks")].concat();
        let free = boxed(b"free", b"nothing");
        let all = [&head[..], &one, &free, &two, &boxed(b"mfra", b"index")].concat();
        let read = |data: &[u8], limit: u64| {
            let (mut init, mut parts) = (Vec::new(), Vec::new());
            let result = read_fragments(
                Drops(data),
                limit,
                |i| {
                    init = i;
                    Ok(())
                },
                |f| {
                    parts.push(f);
                    Ok(())
                },
            );
            (result, init, parts)
        };
        let (result, init, parts) = read(&all, 1 << 20);
        result.unwrap();
        assert_eq!((init, parts), (head.clone(), vec![one.clone(), two]));
        // Cut off in the middle, too large, or nothing at all.
        assert!(read(&all[..all.len() - 40], 1 << 20).0.is_err());
        let (result, _, parts) = read(&all, (head.len() + one.len()) as u64);
        assert!(result.unwrap_err().contains("larger than"));
        assert_eq!(parts, [one], "what came before is there");
        assert!(read(&head, 1 << 20).0.is_err() && read(b"", 1 << 20).0.is_err());
        assert!(
            read(&[0, 0, 0, 1, b'm', b'd', b'a', b't', 0xFF, 0xFF], 99)
                .0
                .is_err()
        );
    }

    #[test]
    fn trimmed_video_leaves_the_mdat_too() {
        // Timescale 1000: the second fragment's video starts at 6 s, the segment ends there.
        let mut media = fragment(0, b"VVVV", b"aa");
        media.extend(fragment(6000, b"NEXTKEY", b"bbb"));
        let out = trim_video_tail(&media, 1, 1000, 6.0).unwrap();
        let top = boxes(&out, 0, out.len()).unwrap();
        assert_eq!(top.len(), 4);
        // First fragment untouched.
        assert_eq!(&out[..top[1].end], &media[..top[1].end]);
        // Second: only the audio traf, the mdat holds only its bytes, the offset points there.
        let (moof, mdat) = (top[2], top[3]);
        let trafs: Vec<BoxRef> = boxes(&out, moof.start + 8, moof.end)
            .unwrap()
            .into_iter()
            .filter(|t| &t.kind == b"traf")
            .collect();
        assert_eq!(trafs.len(), 1);
        assert_eq!(&out[mdat.start + 8..mdat.end], b"bbb");
        let (from, len) = traf_data(&out, moof.start, trafs[0]).unwrap();
        assert_eq!(&out[from..from + len], b"bbb");
        let tracks = |media: &[u8]| {
            spans(media)
                .unwrap()
                .iter()
                .map(|s| s.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(tracks(&out), [1, 2, 2]);
        let mut sound = out.clone();
        set_track(&mut sound, 7).unwrap();
        assert_eq!(tracks(&sound), [7, 7, 7]);
    }
}
