#!/usr/bin/env python3
"""Self-made test library for the app tests (M3): short ffmpeg test patterns named after the
Blender open movies so Wikidata matches them, one file per playback path the server decides.

    python3 -I tests/apple/make_library.py OUT_DIR [--seconds 60] [--posters]

`--posters` puts a cover of one flat colour beside every film, for the UI tests that watch
covers arrive late (`tests/apple/proxy.py`).

| File | Container, video, audio | Expected decision on a Mac |
|---|---|---|
| Big Buck Bunny (2008) | MKV, H.264, AAC ger + eng, SubRip ger + eng | remux to HLS, German track first |
| Sintel (2010) | MP4 (faststart), H.264, AAC eng, text subtitles eng marked as default | direct file |
| Elephants Dream (2006) | MKV, HEVC (hvc1), AAC eng + ger | remux to HLS with HEVC |
| Tears of Steel (2012) | MKV, H.264, AC-3 5.1 ger, German .srt beside it | remux (or audio transcode if the device lacks AC-3) |
| Sprite Fright (2021) | MKV, H.264, AAC jpn, SubRip ger + eng | remux to HLS, German subtitles by themselves |

Every subtitle names the second it starts at and stays for three.

Books (Stufe 2): the public-domain Kafka EPUB and the self-made M4B with three chapters from
`crates/symmedia/tests/fixtures/` under `Bücher/` and `Hörbücher/`, so both form one work.

Uses the ffmpeg on PATH (any build; the files are test input, nothing here ships).
"""

import argparse
import os
import shutil
import subprocess

FIXTURES = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../crates/symmedia/tests/fixtures")
BOOKS = [
    ("Bücher/Franz Kafka/Die Verwandlung/Die Verwandlung.epub", "verwandlung.epub"),
    ("Hörbücher/Franz Kafka/Die Verwandlung/Die Verwandlung.m4b", "verwandlung.m4b"),
]

FILES = [
    ("Filme/Big Buck Bunny (2008)/Big Buck Bunny (2008).mkv", "libx264", [("aac", "ger", 2), ("aac", "eng", 2)], ["ger", "eng"]),
    ("Filme/Sintel (2010)/Sintel (2010).mp4", "libx264", [("aac", "eng", 2)], ["eng"]),
    ("Filme/Elephants Dream (2006)/Elephants Dream (2006).mkv", "libx265", [("aac", "eng", 2), ("aac", "ger", 2)], []),
    ("Filme/Tears of Steel (2012)/Tears of Steel (2012).mkv", "libx264", [("ac3", "ger", 6)], []),
    ("Filme/Sprite Fright (2021)/Sprite Fright (2021).mkv", "libx264", [("aac", "jpn", 2)], ["ger", "eng"]),
]
BESIDE = "Filme/Tears of Steel (2012)/Tears of Steel (2012).de.srt"
POSTERS = ["0x8B1E3F", "0x1F5C8B", "0x2E7D32", "0xB26A00", "0x5E35B1"]


def write_subtitles(path, language, seconds):
    def clock(s):
        return f"00:{s // 60:02}:{s % 60:02},000"
    with open(path, "w", encoding="utf-8") as out:
        for n, start in enumerate(range(2, seconds - 3, 4), 1):
            out.write(f"{n}\n{clock(start)} --> {clock(start + 3)}\n{language} {start} s, Größe & Maß\n\n")


def make(path, video, audio, subtitles, seconds):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    texts = [f"{path}.{language}.tmp.srt" for language in subtitles]
    for text, language in zip(texts, subtitles):
        write_subtitles(text, language, seconds)
    args = ["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=size=1280x720:rate=25:duration={seconds}"]
    for i, (_, _, channels) in enumerate(audio):
        layout = "5.1" if channels == 6 else "stereo"
        args += ["-f", "lavfi", "-i", f"sine=frequency={330 + 110 * i}:duration={seconds},aformat=channel_layouts={layout}"]
    for text in texts:
        args += ["-i", text]
    args += ["-map", "0:v"] + sum((["-map", f"{i + 1}:a"] for i in range(len(audio))), [])
    mp4 = path.endswith(".mp4")
    for i, language in enumerate(subtitles):
        args += ["-map", f"{len(audio) + 1 + i}:s", "-c:s", "mov_text" if mp4 else "srt", f"-metadata:s:s:{i}", f"language={language}",
                 f"-disposition:s:{i}", "default" if mp4 else "0"]
    args += ["-c:v", video, "-preset", "veryfast", "-crf", "30", "-pix_fmt", "yuv420p", "-g", "50"]
    if video == "libx265":
        args += ["-tag:v", "hvc1", "-x265-params", "log-level=error"]
    for i, (codec, lang, channels) in enumerate(audio):
        args += [f"-c:a:{i}", codec, f"-b:a:{i}", "384k" if channels == 6 else "128k", f"-metadata:s:a:{i}", f"language={lang}"]
    if mp4:
        args += ["-movflags", "+faststart"]
    subprocess.run(args + [path], check=True)
    for text in texts:
        os.remove(text)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("out")
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--posters", action="store_true")
    a = parser.parse_args()
    for rel, video, audio, subtitles in FILES:
        target = os.path.join(a.out, rel)
        if not os.path.exists(target):
            make(target, video, audio, subtitles, a.seconds)
        print(target)
    write_subtitles(os.path.join(a.out, BESIDE), "ger", a.seconds)
    for (rel, *_), colour in zip(FILES, POSTERS if a.posters else []):
        target = os.path.join(a.out, os.path.dirname(rel), "poster.jpg")
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"color=c={colour}:s=600x900",
                        "-frames:v", "1", target], check=True)
        print(target)
    for rel, fixture in BOOKS:
        target = os.path.join(a.out, rel)
        os.makedirs(os.path.dirname(target), exist_ok=True)
        shutil.copy(os.path.join(FIXTURES, fixture), target)
        print(target)


if __name__ == "__main__":
    main()
