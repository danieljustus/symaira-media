#!/usr/bin/env python3
"""Prepares CONTRACT_ENV: client configs with known test credentials and download folders.

    python3 -I prepare.py CONTRACT_ENV
"""

import base64
import hashlib
import os
import shutil
import subprocess
import sys

SAB_KEY = "5ab0c0n7rac7a91k3y5ab0c0n7rac7a9"
# Servarr API keys for the contract only (32 hex characters, as the apps expect).
ARR_KEYS = {"sonarr": "50aa0c0a7aac7a91050aa0c0a7aac7a9", "radarr": "4ada44c0a7aac7a914ada44c0a7aac7a",
            "prowlarr": "940a1a44c0a7aac7a9940a1a44c0a7aa"}
ARR_PORTS = {"sonarr": 8989, "radarr": 7878, "prowlarr": 9696}


def arr_config(app):
    return (f"<Config><BindAddress>*</BindAddress><Port>{ARR_PORTS[app]}</Port><EnableSsl>False</EnableSsl>"
            f"<ApiKey>{ARR_KEYS[app]}</ApiKey><AuthenticationMethod>External</AuthenticationMethod>"
            f"<AuthenticationRequired>DisabledForLocalAddresses</AuthenticationRequired><Branch>main</Branch>"
            f"<LogLevel>info</LogLevel><UrlBase></UrlBase><InstanceName>{app}</InstanceName>"
            f"<AnalyticsEnabled>False</AnalyticsEnabled></Config>\n")
QBIT_USER, QBIT_PASS = "symmedia", "contract-qbittorrent"


def qbit_hash(password):
    salt = hashlib.sha256(b"symmedia-contract-salt").digest()[:16]
    key = hashlib.pbkdf2_hmac("sha512", password.encode(), salt, 100000, 64)
    return f"@ByteArray({base64.b64encode(salt).decode()}:{base64.b64encode(key).decode()})"


SAB_INI = f"""[misc]
api_key = {SAB_KEY}
nzb_key = {SAB_KEY[::-1]}
host = 0.0.0.0
port = 8080
host_whitelist = sabnzbd, localhost, 127.0.0.1
inet_exposure = 4
download_dir = /downloads/incomplete
complete_dir = /downloads/complete
permissions = 775
enable_unrar = 0
enable_7zip = 0
[servers]
[[nntp]]
name = nntp
displayname = nntp
host = nntp
port = 119
timeout = 30
username = test
password = test
connections = 4
ssl = 0
enable = 1
required = 0
optional = 0
retention = 0
priority = 0
[categories]
[[*]]
name = *
pp = 3
script = Default
dir = ""
priority = 0
[[symmedia]]
name = symmedia
pp = 3
script = Default
dir = symmedia
priority = -100
"""


def qbit_conf(save_path):
    return f"""[BitTorrent]
Session\\DefaultSavePath={save_path}
Session\\TempPathEnabled=false
Session\\Port=6881
Session\\DHTEnabled=false
Session\\PeXEnabled=false
Session\\LSDEnabled=false
Session\\QueueingSystemEnabled=false

[LegalNotice]
Accepted=true

[Preferences]
Connection\\PortRangeMin=6881
Downloads\\SavePath={save_path}
WebUI\\Address=*
WebUI\\Port=8080
WebUI\\Username={QBIT_USER}
WebUI\\Password_PBKDF2="{qbit_hash(QBIT_PASS)}"
WebUI\\HostHeaderValidation=false
WebUI\\CSRFProtection=false
WebUI\\LocalHostAuth=true
"""


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)


# Films for the foreign history servers: folder per film, NFO with the IMDb id (offline match).
FOREIGN_FILMS = [
    ("Big Buck Bunny", 2008, "tt1254207", "Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST.mkv"),
    ("Sintel", 2010, "tt1727587", "Sintel.2010.German.DL.720p.WEB.h264-SYMTEST.mkv"),
    ("Elephants Dream", 2006, "tt0807840", "Elephants.Dream.2006.German.DL.1080p.WEB.h264-SYMTEST.mkv"),
]


def foreign_library(env):
    for title, year, imdb, source in FOREIGN_FILMS:
        folder = os.path.join(env, "foreign-library", f"{title} ({year})")
        os.makedirs(folder, exist_ok=True)
        target = os.path.join(folder, f"{title} ({year}).mkv")
        if not os.path.exists(target):
            src = os.path.join(env, "fixtures/media", source)
            try:
                os.link(src, target)
            except OSError:
                shutil.copyfile(src, target)
        write(os.path.join(folder, "movie.nfo"),
              f"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<movie><title>{title}</title><year>{year}</year>"
              f"<imdbid>{imdb}</imdbid><uniqueid type=\"imdb\" default=\"true\">{imdb}</uniqueid></movie>\n")


def abs_library(env):
    """Library of the Audiobookshelf contract server: an M4B with chapters next to an EPUB, and a
    two-file audiobook (self-made tones). The ABS folder is the same one symmedia would scan."""
    fixtures = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../crates/symmedia/tests/fixtures")
    root = os.path.join(env, "abs", "library", "Franz Kafka")
    for rel, src in (("Die Verwandlung/Die Verwandlung.m4b", "verwandlung.m4b"),
                     ("Die Verwandlung/Die Verwandlung.epub", "verwandlung.epub")):
        target = os.path.join(root, rel)
        if not os.path.exists(target):
            os.makedirs(os.path.dirname(target), exist_ok=True)
            shutil.copyfile(os.path.join(fixtures, src), target)
    for track in (1, 2):
        target = os.path.join(root, "Das Urteil", f"Das Urteil - Teil {track}.m4a")
        if not os.path.exists(target):
            os.makedirs(os.path.dirname(target), exist_ok=True)
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"sine=frequency={440 + track * 110}:sample_rate=22050",
                            "-t", "6", "-c:a", "aac", "-b:a", "32k", "-ac", "1", "-metadata", "album=Das Urteil",
                            "-metadata", f"title=Teil {track}", "-metadata", "artist=Franz Kafka",
                            "-metadata", "album_artist=Franz Kafka", "-metadata", f"track={track}/2", target], check=True)
    for d in ("config", "metadata"):
        os.makedirs(os.path.join(env, "abs", d), exist_ok=True)


def tls_cert(env):
    """Self-made certificate for the TLS news server; no public CA signs it (on purpose)."""
    tls = os.path.join(env, "tls")
    if os.path.exists(os.path.join(tls, "cert.pem")):
        return
    os.makedirs(tls, exist_ok=True)
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "3650",
                    "-subj", "/CN=nntp-tls", "-addext", "subjectAltName=DNS:nntp-tls,IP:127.0.0.1",
                    "-keyout", os.path.join(tls, "key.pem"), "-out", os.path.join(tls, "cert.pem")],
                   check=True, capture_output=True)
    os.chmod(os.path.join(tls, "key.pem"), 0o644)  # read by the container user


def main():
    env = sys.argv[1]
    for d in ("downloads/sabnzbd", "downloads/nzbget", "downloads/qbittorrent", "config/nzbget",
              "config/jellyfin", "config/emby", "arr/tv", "arr/movies"):
        os.makedirs(os.path.join(env, d), exist_ok=True)
    write(os.path.join(env, "config/sabnzbd/sabnzbd.ini"), SAB_INI)
    write(os.path.join(env, "config/qbittorrent/qBittorrent/qBittorrent.conf"), qbit_conf("/downloads/"))
    write(os.path.join(env, "config/seeder/qBittorrent/qBittorrent.conf"), qbit_conf("/seed/"))
    for app in ARR_KEYS:
        conf = os.path.join(env, f"config/{app}/config.xml")
        if not os.path.exists(conf):
            write(conf, arr_config(app))
    foreign_library(env)
    abs_library(env)
    tls_cert(env)
    print("prepared", env)


if __name__ == "__main__":
    main()
