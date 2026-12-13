"""The Android toolchain fetcher and APK builder: pins, safe extraction, manifests."""
import importlib.util
import io
from pathlib import Path
import stat
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ElementTree
import zipfile

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / file)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


fetch = load("ravet_fetch_android", "fetch-android-toolchain.py")
build = load("ravet_build_android", "build-android.py")
ANDROID = "{http://schemas.android.com/apk/res/android}"


class FetcherTests(unittest.TestCase):
    def test_every_host_pins_the_same_versions(self):
        for host, components in fetch.COMPONENTS.items():
            self.assertEqual(set(components), {"ndk", "build-tools", "platform"}, host)
            for name, sha256, top, target in components.values():
                self.assertRegex(sha256, r"^[0-9a-f]{64}$", name)
                self.assertTrue(name.endswith(".zip"), name)
            self.assertEqual(components["ndk"][3], f"ndk/{fetch.NDK_REVISION}")
            self.assertEqual(components["build-tools"][3], f"build-tools/{fetch.BUILD_TOOLS}")
            self.assertEqual(components["platform"][3], f"platforms/{fetch.PLATFORM}")
        for (system, machine), (name, sha256) in fetch.JDKS.items():
            self.assertRegex(sha256, r"^[0-9a-f]{64}$", name)
            self.assertIn("17.0.13_11", name)

    def test_the_builder_expects_what_the_fetcher_installs(self):
        self.assertEqual(build.NDK_REVISION, fetch.NDK_REVISION)
        self.assertEqual(build.BUILD_TOOLS, fetch.BUILD_TOOLS)
        self.assertEqual(build.PLATFORM, fetch.PLATFORM)
        self.assertEqual(build.JDK, fetch.JDK)

    def test_default_home(self):
        self.assertEqual(fetch.default_home({"RAVET_ANDROID_HOME": "/x/y"}), Path("/x/y"))
        self.assertEqual(build.default_home({"RAVET_ANDROID_HOME": "/x/y"}), Path("/x/y"))
        home = fetch.default_home({"HOME": "/home/u"})
        self.assertTrue(str(home).endswith("ravet/sdks/android"))

    def test_mismatched_archives_are_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            Path(directory, "a.zip").write_bytes(b"not the pinned archive")
            with self.assertRaises(ValueError):
                fetch.fetch("a.zip", "https://invalid.example/a.zip", "0" * 64, Path(directory))

    def zip_with(self, path, entries):
        with zipfile.ZipFile(path, "w") as archive:
            for name, data, mode in entries:
                info = zipfile.ZipInfo(name)
                info.external_attr = mode << 16
                archive.writestr(info, data)

    def test_extraction_keeps_modes_and_links_inside_the_destination(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / "a.zip"
            self.zip_with(archive, [
                ("top/bin/tool", b"#!/bin/sh\n", stat.S_IFREG | 0o755),
                ("top/lib/data.txt", b"data", stat.S_IFREG | 0o644),
                ("top/bin/alias", b"tool", stat.S_IFLNK | 0o777),
                ("other/skipped.txt", b"x", stat.S_IFREG | 0o644),
                ("top/../escape.txt", b"x", stat.S_IFREG | 0o644),
            ])
            fetch.extract_zip(archive, "top", root / "out")
            self.assertTrue((root / "out/bin/tool").stat().st_mode & 0o100)
            self.assertEqual((root / "out/lib/data.txt").read_bytes(), b"data")
            self.assertTrue((root / "out/bin/alias").is_symlink())
            self.assertFalse((root / "out/skipped.txt").exists())
            self.assertFalse((root / "escape.txt").exists())

    def test_links_leaving_the_destination_are_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / "a.zip"
            self.zip_with(archive, [("top/evil", b"../../outside", stat.S_IFLNK | 0o777)])
            with self.assertRaises(ValueError):
                fetch.extract_zip(archive, "top", root / "out")


class ManifestTests(unittest.TestCase):
    def parse(self, text):
        return ElementTree.parse(io.StringIO(text)).getroot()

    def test_release_manifest(self):
        root = self.parse(build.manifest("org.example.synth", "Synth & <Co>", "my_synth", False))
        self.assertEqual(root.get("package"), "org.example.synth")
        application = root.find("application")
        self.assertEqual(application.get(ANDROID + "label"), "Synth & <Co>")
        activity = application.find("activity")
        self.assertEqual(activity.get(ANDROID + "name"), "ravet.standalone.RavetActivity")
        meta = activity.find("meta-data")
        self.assertEqual(meta.get(ANDROID + "name"), "ravet.library")
        self.assertEqual(meta.get(ANDROID + "value"), "my_synth")
        self.assertEqual(application.findall("service"), [])
        self.assertEqual(application.findall("receiver"), [])

    def test_test_midi_manifest_adds_the_virtual_devices(self):
        root = self.parse(build.manifest("org.example.synth", "Synth", "my_synth", True))
        services = root.find("application").findall("service")
        names = {service.get(ANDROID + "name") for service in services}
        self.assertEqual(names, {"ravet.standalone.TestMidiService",
                                 "ravet.standalone.TestUmpService"})
        for service in services:
            self.assertEqual(service.get(ANDROID + "permission"),
                             "android.permission.BIND_MIDI_DEVICE_SERVICE")
        self.assertEqual(len(root.find("application").findall("receiver")), 1)

    def test_application_ids_and_abis(self):
        for good in ("org.example.synth", "ravet.examples.mpesynth", "a.b_c"):
            self.assertTrue(build.APPLICATION_ID.match(good), good)
        for bad in ("synth", "org.example-synth", "1org.example", "org..example"):
            self.assertFalse(build.APPLICATION_ID.match(bad), bad)
        self.assertEqual(build.ABIS["arm64-v8a"][0], "aarch64-linux-android")
        self.assertEqual(build.ABIS["x86_64"][0], "x86_64-linux-android")

    def test_shell_sources_exist(self):
        for name in ("RavetActivity.java", "RavetNative.java"):
            self.assertTrue((build.TEMPLATE / "java/ravet/standalone" / name).is_file())
        for name in ("TestMidiService.java", "TestUmpService.java", "TestMidiInjector.java"):
            self.assertTrue((build.TEMPLATE / "test-java/ravet/standalone" / name).is_file())
        for name in ("ravet_test_midi.xml", "ravet_test_ump.xml"):
            ElementTree.parse(build.TEMPLATE / "test-res/xml" / name)


if __name__ == "__main__":
    unittest.main()
