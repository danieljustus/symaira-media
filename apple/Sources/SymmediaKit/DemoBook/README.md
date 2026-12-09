# Demo book

Franz Kafka, *Die Verwandlung* (1915), public domain.

- `kapitel-1.xhtml` to `kapitel-3.xhtml`: the text of Project Gutenberg eBook #22367
  (https://www.gutenberg.org/ebooks/22367) without the Project Gutenberg header, footer and
  license, split at the chapters I., II. and III. The bare public-domain text carries no license.
- `hoerbuch.m4a`: the first 150 seconds of section 1 of the LibriVox recording read by Markus
  Wachenheim (https://librivox.org/die-verwandlung-von-franz-kafka/, public domain), mono AAC
  48 kbit/s, made with the LGPL FFmpeg:
  `ffmpeg -i verwandlung_01_kafka_64kb.mp3 -t 150 -map_metadata -1 -vn -ac 1 -c:a aac -b:a 48k -movflags +faststart hoerbuch.m4a`
- `cover.jpg`: plain type on a colour, made for the app (Georgia from macOS, rendered to pixels).

Regenerate the text files from `pg22367.txt` by splitting at the chapter lines and joining each
paragraph into one `<p>`; never edit them by hand.
