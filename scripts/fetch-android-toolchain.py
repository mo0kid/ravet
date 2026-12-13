#!/usr/bin/env python3
"""Fetch the pinned Android toolchain for RAVET's Android standalone runner.

Installs, for the current host (macOS arm64/x86_64 or Linux x86_64):

- Android NDK r29 (29.0.14206865), the C toolchain and sysroot Cargo links
  the runner's shared library with (AAudio, AMidi, liblog);
- SDK build-tools 36.0.0 (aapt2, d8, zipalign, apksigner);
- SDK platform android-36 revision 2 (android.jar, compiled against);
- Eclipse Temurin JDK 17.0.13+11 (javac and the Java the build tools run on),
  unless --no-jdk is given and a JDK 17 or later is on PATH or in JAVA_HOME.

Archives come from Google's SDK repository (dl.google.com/android/repository)
and Adoptium's GitHub releases, and are verified against SHA-256 pins before
they are opened. The Google pins were computed from downloads on 2026-12-13;
the JDK pins equal Adoptium's published .sha256.txt files. The NDK,
build-tools and platform versions match scripts/build-mobile.py's defaults, so
one install serves both scripts. Nothing is fetched
through sdkmanager, so no licence prompt or Java is needed to fetch; using the
SDK components accepts the Android SDK licence terms. No emulator or system
image is installed: emulators are virtual machines and are run, if at all, on
a separate test machine (see docs/android.md).

The default destination is <data>/ravet/sdks/android: ~/Library/Application
Support on macOS, $XDG_DATA_HOME or ~/.local/share on Linux. Point
RAVET_ANDROID_HOME at it for scripts/build-android.py (the default location
is found without it).
"""
import argparse
import hashlib
import os
from pathlib import Path, PurePosixPath
import platform
import shutil
import stat
import sys
import tarfile
import tempfile
import urllib.request
import zipfile

NDK_VERSION = "r29"
NDK_REVISION = "29.0.14206865"
BUILD_TOOLS = "36.0.0"
PLATFORM = "android-36"
JDK = "jdk-17.0.13+11"

GOOGLE = "https://dl.google.com/android/repository/"
ADOPTIUM = "https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.13%2B11/"

# (file name, SHA-256, archive top directory, install directory) per host.
COMPONENTS = {
    "darwin": {
        "ndk": (f"android-ndk-{NDK_VERSION}-darwin.zip",
                "ce5e4b100ec5fe5be4eb3edcb2c02528824ff9cda3860f5304619be6c3da34d3",
                f"android-ndk-{NDK_VERSION}", f"ndk/{NDK_REVISION}"),
        "build-tools": ("build-tools_r36_macosx.zip",
                        "04e7f3a72044de4926fa038fa0e251a37bba1e1c3fb8beab6f8401bfd9eb4bf3",
                        "android-16", f"build-tools/{BUILD_TOOLS}"),
        "platform": ("platform-36_r02.zip",
                     "37607369a28c5b640b3a7998868d45898ebcb777565a0e85f9acf36f29631d2e",
                     "android-36", f"platforms/{PLATFORM}"),
    },
    "linux": {
        "ndk": (f"android-ndk-{NDK_VERSION}-linux.zip",
                "4abbbcdc842f3d4879206e9695d52709603e52dd68d3c1fff04b3b5e7a308ecf",
                f"android-ndk-{NDK_VERSION}", f"ndk/{NDK_REVISION}"),
        "build-tools": ("build-tools_r36_linux.zip",
                        "5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b",
                        "android-16", f"build-tools/{BUILD_TOOLS}"),
        "platform": ("platform-36_r02.zip",
                     "37607369a28c5b640b3a7998868d45898ebcb777565a0e85f9acf36f29631d2e",
                     "android-36", f"platforms/{PLATFORM}"),
    },
}
JDKS = {
    ("darwin", "arm64"): ("OpenJDK17U-jdk_aarch64_mac_hotspot_17.0.13_11.tar.gz",
                          "d8b2f77f755d06e81a540834c5be22ed86f3c8a51a20396606c074303f8f9e2d"),
    ("darwin", "x86_64"): ("OpenJDK17U-jdk_x64_mac_hotspot_17.0.13_11.tar.gz",
                           "840535070200a944a6b582d258ee84608bd25c9f2b5d1cdddb58dfadb019675a"),
    ("linux", "x86_64"): ("OpenJDK17U-jdk_x64_linux_hotspot_17.0.13_11.tar.gz",
                          "8682892fc02965930b9022c066fa164dd6f458ef4a5dc262016aa28333b30f49"),
}


def host():
    system = {"Darwin": "darwin", "Linux": "linux"}.get(platform.system())
    machine = {"aarch64": "arm64", "amd64": "x86_64"}.get(platform.machine().lower(),
                                                         platform.machine().lower())
    if system is None:
        raise SystemExit("The Android toolchain fetcher supports macOS and Linux hosts")
    return system, machine


def default_home(environment=None):
    env = os.environ if environment is None else environment
    if env.get("RAVET_ANDROID_HOME"):
        return Path(env["RAVET_ANDROID_HOME"])
    home = Path(env.get("HOME", str(Path.home())))
    if sys.platform == "darwin":
        data = home / "Library/Application Support"
    else:
        data = Path(env["XDG_DATA_HOME"]) if env.get("XDG_DATA_HOME") else home / ".local/share"
    return data / "ravet/sdks/android"


def fetch(name, url, sha256, archives):
    """Bytes of a verified archive, from --archives or the network."""
    if archives is not None and (archives / name).is_file():
        data = (archives / name).read_bytes()
    else:
        with urllib.request.urlopen(url, timeout=1800) as response:
            data = response.read()
    if hashlib.sha256(data).hexdigest() != sha256:
        raise ValueError(f"SHA-256 mismatch for {name}")
    return data


def inside(root, relative):
    target = (root / relative).resolve()
    if target != root and root not in target.parents:
        raise ValueError(f"refusing to write outside the destination: {relative}")
    return target


def extract_zip(data_path, top, destination):
    """Extract members below `top/` into `destination`, keeping modes and links."""
    destination.mkdir(parents=True, exist_ok=True)
    root = destination.resolve()
    links = []
    with zipfile.ZipFile(data_path) as zipped:
        for info in zipped.infolist():
            path = PurePosixPath(info.filename)
            if path.is_absolute() or ".." in path.parts or not path.parts or path.parts[0] != top:
                continue
            relative = PurePosixPath(*path.parts[1:])
            if not relative.parts:
                continue
            target = inside(root, relative)
            mode = info.external_attr >> 16
            if info.filename.endswith("/"):
                target.mkdir(parents=True, exist_ok=True)
            elif stat.S_ISLNK(mode):
                links.append((target, zipped.read(info).decode()))
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                with zipped.open(info) as source, open(target, "wb") as sink:
                    shutil.copyfileobj(source, sink)
                if mode & 0o111:
                    target.chmod(0o755)
    for target, link in links:
        # Links must resolve inside the destination.
        if PurePosixPath(link).is_absolute():
            raise ValueError(f"absolute link in archive: {target}")
        resolved = (target.parent / link).resolve()
        if resolved != root and root not in resolved.parents:
            raise ValueError(f"link leaves the destination: {target}")
        target.parent.mkdir(parents=True, exist_ok=True)
        if target.is_symlink() or target.exists():
            target.unlink()
        target.symlink_to(link)


def extract_tar(data_path, destination):
    destination.mkdir(parents=True, exist_ok=True)
    with tarfile.open(data_path) as archive:
        archive.extractall(destination, filter="data")


def install(destination, archives=None, jdk=True):
    system, machine = host()
    destination = destination.resolve()
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination) as scratch:
        scratch = Path(scratch)
        for name, sha256, top, target in COMPONENTS[system].values():
            final = destination / target
            if (final / ".ravet-sha256").is_file() and \
                    (final / ".ravet-sha256").read_text().strip() == sha256:
                continue
            data = fetch(name, GOOGLE + name, sha256, archives)
            archive = scratch / name
            archive.write_bytes(data)
            del data
            staging = scratch / (name + ".d")
            extract_zip(archive, top, staging)
            archive.unlink()
            if final.exists():
                shutil.rmtree(final)
            final.parent.mkdir(parents=True, exist_ok=True)
            staging.rename(final)
            (final / ".ravet-sha256").write_text(sha256 + "\n")
            print(f"installed {target}")
        if jdk:
            if (system, machine) not in JDKS:
                raise SystemExit(f"no pinned JDK for {system} {machine}; use --no-jdk")
            name, sha256 = JDKS[(system, machine)]
            final = destination / JDK
            if not ((final / ".ravet-sha256").is_file() and
                    (final / ".ravet-sha256").read_text().strip() == sha256):
                data = fetch(name, ADOPTIUM + name, sha256, archives)
                archive = scratch / name
                archive.write_bytes(data)
                del data
                staging = scratch / "jdk"
                extract_tar(archive, staging)
                if final.exists():
                    shutil.rmtree(final)
                (staging / JDK).rename(final)
                (final / ".ravet-sha256").write_text(sha256 + "\n")
                print(f"installed {JDK}")
    return destination


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("destination", type=Path, nargs="?", default=None,
                        help="install directory (default: <data>/ravet/sdks/android)")
    parser.add_argument("--archives", type=Path,
                        help="use already downloaded archives from this directory "
                             "(still verified against the pins)")
    parser.add_argument("--no-jdk", action="store_true",
                        help="do not install Temurin; a JDK 17+ must be on PATH or in JAVA_HOME")
    args = parser.parse_args(argv)
    destination = install(args.destination or default_home(), args.archives, not args.no_jdk)
    print(destination)


if __name__ == "__main__":
    sys.exit(main())
