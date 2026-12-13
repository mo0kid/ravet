#!/usr/bin/env python3
"""Regenerate (or check) ravet-midi-device's Windows MIDI Services bindings.

Downloads Microsoft's Windows.Devices.Midi2 NuGet package from the
microsoft/MIDI GitHub release, checks the package and metadata digests, and
runs tools/winmidi-bindings (windows-bindgen 0.65.0, pinned by its own
Cargo.lock) on Windows.Devices.Midi2.winmd. The output is
crates/ravet-midi-device/src/windows_midi/bindings.rs. See decision 0315.

    python3 scripts/generate-winmidi-bindings.py           # rewrite the file
    python3 scripts/generate-winmidi-bindings.py --check   # fail if it differs
    python3 scripts/generate-winmidi-bindings.py --nupkg PATH  # local copy

Only the .winmd is used; the package's implementation DLLs are not extracted.
"""
import argparse
import hashlib
import io
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

RELEASE = "inbox-preview-15"
PACKAGE = "Windows.Devices.Midi2.0.99.107-preview.15.nupkg"
URL = f"https://github.com/microsoft/MIDI/releases/download/{RELEASE}/{PACKAGE}"
PACKAGE_SHA256 = "267a321f3d07ab4c6702684c674cf001f4198a91cc73d5d061dd03f160ff5c3f"
WINMD = "ref/native/Windows.Devices.Midi2.winmd"
WINMD_SHA256 = "a2475ee2bf79d8892f9b8a8f3485f873325548c88e31154538e6e217e330339c"

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "crates/ravet-midi-device/src/windows_midi/bindings.rs"
TOOL = ROOT / "tools/winmidi-bindings/Cargo.toml"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def package_bytes(path):
    if path:
        return Path(path).read_bytes()
    with urllib.request.urlopen(URL, timeout=120) as response:
        return response.read()


def winmd_bytes(package):
    if digest(package) != PACKAGE_SHA256:
        raise SystemExit(f"{PACKAGE}: SHA-256 {digest(package)} is not the pinned {PACKAGE_SHA256}")
    with zipfile.ZipFile(io.BytesIO(package)) as archive:
        winmd = archive.read(WINMD)
    if digest(winmd) != WINMD_SHA256:
        raise SystemExit(f"{WINMD}: SHA-256 {digest(winmd)} is not the pinned {WINMD_SHA256}")
    return winmd


def generate(winmd, output):
    command = ["cargo", "run", "--quiet", "--locked", "--manifest-path", str(TOOL), "--",
               str(winmd), str(output)]
    subprocess.run(command, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="compare with the committed file instead of writing it")
    parser.add_argument("--nupkg", help="use this local copy of the package (its digest is still checked)")
    args = parser.parse_args()
    winmd = winmd_bytes(package_bytes(args.nupkg))
    with tempfile.TemporaryDirectory() as directory:
        metadata = Path(directory) / "Windows.Devices.Midi2.winmd"
        metadata.write_bytes(winmd)
        generated = Path(directory) / "bindings.rs"
        generate(metadata, generated)
        text = generated.read_text()
    if args.check:
        if not OUTPUT.is_file() or OUTPUT.read_text() != text:
            print(f"{OUTPUT.relative_to(ROOT)} differs from freshly generated bindings", file=sys.stderr)
            return 1
        print(f"{OUTPUT.relative_to(ROOT)} matches the pinned metadata")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(text)
    print(f"wrote {OUTPUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
