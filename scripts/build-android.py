#!/usr/bin/env python3
"""Build an Android APK of a RAVET product with the Android standalone runner.

The product crate calls `ravet_plugin::export_android!(Product)` and depends on
`ravet-plugin` with the `android` feature for Android targets (see
examples/mpe-synth-plugin). This script, without Gradle:

1. builds the product's library with Cargo for each requested ABI, linking
   with the pinned NDK's clang (API 29, Android 10, the first with AMidi);
2. compiles the Java shell in templates/android with javac against the
   pinned android-36 platform and converts it with d8;
3. writes the manifest, links it with aapt2, adds classes.dex, the libraries
   and the licence notices (assets/notices: linked crates, RAVET, the Rust
   standard library and the NDK), aligns the APK with zipalign and signs it
   with apksigner.

The toolchain comes from scripts/fetch-android-toolchain.py (RAVET_ANDROID_HOME,
default <data>/ravet/sdks/android). Without --keystore the APK is signed with a
generated debug key kept in the output directory: fine for installing on a
test device, not for distribution. --test-midi adds test-only virtual MIDI
devices and a broadcast receiver that sends bytes through them (see
docs/android.md); never ship such a build.

Example:
    python3 scripts/build-android.py -p ravet-mpe-synth-plugin \\
        --application-id ravet.examples.mpesynth --label "RAVET MPE Synth" \\
        --abi arm64-v8a --abi x86_64 --release
"""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import third_party_notices  # noqa: E402
TEMPLATE = ROOT / "templates/android"
NDK_REVISION = "29.0.14206865"
BUILD_TOOLS = "36.0.0"
PLATFORM = "android-36"
JDK = "jdk-17.0.13+11"
MIN_API = 29
TARGET_API = 36
# Android ABI -> (Rust target, clang target prefix).
ABIS = {
    "arm64-v8a": ("aarch64-linux-android", "aarch64-linux-android"),
    "x86_64": ("x86_64-linux-android", "x86_64-linux-android"),
    "armeabi-v7a": ("armv7-linux-androideabi", "armv7a-linux-androideabi"),
}
APPLICATION_ID = re.compile(r"^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$")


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


def host_tag():
    system = platform.system()
    if system == "Darwin":
        return "darwin-x86_64"  # The NDK's macOS binaries are universal.
    if system == "Linux":
        return "linux-x86_64"
    raise SystemExit("Android builds need a macOS or Linux host")


def java_home(home):
    candidates = [home / JDK / "Contents/Home", home / JDK]
    if os.environ.get("JAVA_HOME"):
        candidates.append(Path(os.environ["JAVA_HOME"]))
    for candidate in candidates:
        if (candidate / "bin/javac").is_file():
            return candidate
    javac = shutil.which("javac")
    if javac:
        return Path(javac).resolve().parents[1]
    raise SystemExit("no JDK found; run scripts/fetch-android-toolchain.py")


def xml_escape(text):
    return (text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
            .replace('"', "&quot;"))


def manifest(application_id, label, library, test_midi):
    test = ""
    if test_midi:
        test = """
    <!-- Test only: virtual MIDI devices for build-android.py test builds. -->
    <service android:name="ravet.standalone.TestMidiService" android:exported="true"
        android:permission="android.permission.BIND_MIDI_DEVICE_SERVICE">
      <intent-filter><action android:name="android.media.midi.MidiDeviceService" /></intent-filter>
      <meta-data android:name="android.media.midi.MidiDeviceService"
          android:resource="@xml/ravet_test_midi" />
    </service>
    <service android:name="ravet.standalone.TestUmpService" android:exported="true"
        android:permission="android.permission.BIND_MIDI_DEVICE_SERVICE">
      <intent-filter><action android:name="android.media.midi.MidiUmpDeviceService" /></intent-filter>
      <property android:name="android.media.midi.MidiUmpDeviceService"
          android:resource="@xml/ravet_test_ump" />
    </service>
    <receiver android:name="ravet.standalone.TestMidiInjector" android:exported="true" />"""
    return f"""<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="{application_id}">
  <uses-feature android:name="android.software.midi" android:required="false" />
  <uses-feature android:name="android.hardware.audio.output" android:required="true" />
  <application android:label="{xml_escape(label)}" android:allowBackup="false"
      android:extractNativeLibs="true">
    <activity android:name="ravet.standalone.RavetActivity" android:exported="true"
        android:launchMode="singleTask"
        android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboard|keyboardHidden|navigation|uiMode|density">
      <meta-data android:name="ravet.library" android:value="{library}" />
      <intent-filter>
        <action android:name="android.intent.action.MAIN" />
        <category android:name="android.intent.category.LAUNCHER" />
      </intent-filter>
    </activity>{test}
  </application>
</manifest>
"""


def run(command, env=None, cwd=None):
    print("+", " ".join(str(part) for part in command), flush=True)
    subprocess.run([str(part) for part in command], check=True, env=env, cwd=cwd)


def package_version(package):
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
        check=True, capture_output=True, cwd=ROOT).stdout)
    for entry in metadata["packages"]:
        if entry["name"] == package:
            library = next((t["name"] for t in entry["targets"] if "cdylib" in t["kind"]), None)
            return entry["version"], library, Path(metadata["target_directory"])
    raise SystemExit(f"no package {package} in the workspace")


def build(args):
    home = (args.android_home or default_home()).resolve()
    ndk = home / "ndk" / NDK_REVISION
    tools = home / "build-tools" / BUILD_TOOLS
    android_jar = home / "platforms" / PLATFORM / "android.jar"
    for required in (ndk, tools, android_jar):
        if not required.exists():
            raise SystemExit(f"missing {required}; run scripts/fetch-android-toolchain.py")
    jdk = java_home(home)
    if not APPLICATION_ID.match(args.application_id):
        raise SystemExit("--application-id must look like org.example.product")
    version, library, target_dir = package_version(args.package)
    if library is None:
        raise SystemExit(f"{args.package} has no cdylib library target")
    profile = "release" if args.release else "debug"
    out = (args.out or target_dir / "android" / args.package).resolve()
    work = out / "work"
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    llvm = ndk / "toolchains/llvm/prebuilt" / host_tag() / "bin"
    env = dict(os.environ, JAVA_HOME=str(jdk),
               PATH=f"{jdk / 'bin'}{os.pathsep}{os.environ.get('PATH', '')}")
    libraries = []
    for abi in args.abi:
        target, clang = ABIS[abi]
        key = target.replace("-", "_")
        cc = llvm / f"{clang}{MIN_API}-clang"
        env[f"CC_{key}"] = str(cc)
        env[f"AR_{key}"] = str(llvm / "llvm-ar")
        env[f"CARGO_TARGET_{key.upper()}_LINKER"] = str(cc)
        command = ["cargo", "build", "--locked", "--lib", "-p", args.package, "--target", target]
        if args.release:
            command.append("--release")
        run(command, env=env, cwd=ROOT)
        built = target_dir / target / profile / f"lib{library}.so"
        staged = work / "lib" / abi / built.name
        staged.parent.mkdir(parents=True, exist_ok=True)
        if args.release:
            run([llvm / "llvm-strip", "--strip-unneeded", "-o", staged, built])
        else:
            shutil.copy2(built, staged)
        libraries.append(staged)

    # Java shell.
    sources = sorted((TEMPLATE / "java").rglob("*.java"))
    if args.test_midi:
        sources += sorted((TEMPLATE / "test-java").rglob("*.java"))
    classes = work / "classes"
    classes.mkdir()
    run([jdk / "bin/javac", "-source", "8", "-target", "8", "-Xlint:-options", "-encoding",
         "UTF-8", "-bootclasspath", android_jar, "-d", classes, *sources], env=env)
    dex = work / "dex"
    dex.mkdir()
    run([tools / "d8", "--release" if args.release else "--debug", "--min-api", MIN_API,
         "--lib", android_jar, "--output", dex, *sorted(classes.rglob("*.class"))], env=env)

    # Manifest and resources.
    (work / "AndroidManifest.xml").write_text(
        manifest(args.application_id, args.label, library, args.test_midi))
    link = [tools / "aapt2", "link", "-o", work / "unsigned.apk", "-I", android_jar,
            "--manifest", work / "AndroidManifest.xml", "--min-sdk-version", MIN_API,
            "--target-sdk-version", TARGET_API, "--version-code", args.version_code,
            "--version-name", version]
    if args.test_midi:
        run([tools / "aapt2", "compile", "--dir", TEMPLATE / "test-res", "-o",
             work / "resources.zip"], env=env)
        link.append(work / "resources.zip")
    run(link, env=env)
    # Licence notices: linked crates, RAVET, the Rust standard library, and
    # the NDK (its static unwinder and builtins are linked into the library).
    notices = work / "notices"
    third_party_notices.write(ROOT, args.package, notices,
                              target=[ABIS[abi][0] for abi in args.abi])
    for name in ("NOTICE", "NOTICE.toolchain"):
        shutil.copy2(ndk / name, notices / f"NDK-{name.replace('.', '-')}.txt")
    with zipfile.ZipFile(work / "unsigned.apk", "a", zipfile.ZIP_DEFLATED) as apk:
        apk.write(dex / "classes.dex", "classes.dex")
        for staged in libraries:
            apk.write(staged, f"lib/{staged.parent.name}/{staged.name}")
        for notice in sorted(notices.iterdir()):
            apk.write(notice, f"assets/notices/{notice.name}")
    run([tools / "zipalign", "-P", "16", "-f", "4", work / "unsigned.apk",
         work / "aligned.apk"], env=env)

    # Signing.
    keystore = args.keystore
    password = os.environ.get("RAVET_ANDROID_KEYSTORE_PASSWORD")
    alias = args.key_alias
    if keystore is None:
        keystore = out / "ravet-debug.keystore"
        password, alias = "android", "ravetdebug"
        if not keystore.exists():
            run([jdk / "bin/keytool", "-genkeypair", "-keystore", keystore, "-storepass",
                 password, "-keypass", password, "-alias", alias, "-keyalg", "RSA",
                 "-keysize", "2048", "-validity", "10000", "-dname", "CN=RAVET debug"], env=env)
    elif not password:
        raise SystemExit("set RAVET_ANDROID_KEYSTORE_PASSWORD for --keystore")
    suffix = "-test-midi" if args.test_midi else ""
    apk = out / f"{args.package}-{profile}{suffix}.apk"
    run([tools / "apksigner", "sign", "--ks", keystore, "--ks-key-alias", alias,
         "--ks-pass", f"pass:{password}", "--out", apk, work / "aligned.apk"], env=env)
    run([tools / "apksigner", "verify", apk], env=env)
    shutil.rmtree(work)
    print(apk)
    return apk


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("-p", "--package", required=True, help="Cargo package of the product")
    parser.add_argument("--application-id", required=True,
                        help="Android application ID, such as org.example.product")
    parser.add_argument("--label", required=True, help="application name shown by Android")
    parser.add_argument("--abi", action="append", choices=sorted(ABIS),
                        help="ABI to build (repeatable; default arm64-v8a)")
    parser.add_argument("--release", action="store_true", help="optimized, stripped library")
    parser.add_argument("--version-code", type=int, default=1)
    parser.add_argument("--test-midi", action="store_true",
                        help="add test-only virtual MIDI devices (never ship)")
    parser.add_argument("--keystore", type=Path,
                        help="signing keystore; its password in RAVET_ANDROID_KEYSTORE_PASSWORD")
    parser.add_argument("--key-alias", default="release", help="key alias in --keystore")
    parser.add_argument("--android-home", type=Path, help="toolchain (RAVET_ANDROID_HOME)")
    parser.add_argument("--out", type=Path,
                        help="output directory (default <target>/android/<package>)")
    args = parser.parse_args(argv)
    args.abi = list(dict.fromkeys(args.abi or ["arm64-v8a"]))
    build(args)


if __name__ == "__main__":
    sys.exit(main())
