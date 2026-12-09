"""Every text of the client app has a German translation (M3 phase 5).

Collects the keys of `L("…")` in apple/Sources/MediaApp and `String(localized: "…")` in
VideoPlayback and checks them against each target's Localizable.xcstrings. Exit 1 lists the gaps.

    python3 -I tests/apple/check_strings.py
"""
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2] / "apple" / "Sources"
TARGETS = {
    "MediaApp": re.compile(r'\bL\("((?:[^"\\]|\\.)*)"\)'),
    "VideoPlayback": re.compile(r'String\(localized: "((?:[^"\\]|\\.)*)"'),
    "ServerApp": re.compile(r'\bL\("((?:[^"\\]|\\.)*)"\)'),
    "ProviderHistory": re.compile(r'\bL\("((?:[^"\\]|\\.)*)"\)'),
}


def main():
    gaps = []
    for target, pattern in TARGETS.items():
        keys = set()
        for source in (ROOT / target).glob("*.swift"):
            keys.update(m.group(1) for m in pattern.finditer(source.read_text()))
        catalog = json.loads((ROOT / target / "Resources" / "Localizable.xcstrings").read_text())["strings"]
        for key in sorted(keys):
            value = catalog.get(key, {}).get("localizations", {}).get("de", {}).get("stringUnit", {}).get("value")
            if not value:
                gaps.append(f"{target}: {key}")
        print(f"{target}: {len(keys)} texts")
    for gap in gaps:
        print("missing German:", gap)
    sys.exit(1 if gaps else 0)


if __name__ == "__main__":
    main()
