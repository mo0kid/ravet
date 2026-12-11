"""AUv3 extension and container Info.plist generation from table metadata."""
import importlib.util
from pathlib import Path
import plistlib
import sys
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
spec = importlib.util.spec_from_file_location("auv3_native_bundle", SCRIPTS / "auv3_native_bundle.py")
bundle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bundle)

PRODUCT = dict(name="A & B Delay", vendor="A Test Vendor", version="1.2.3", plugin_id="org.example.delay",
               au_type=0x61756678, au_subtype=0x54455354, au_manufacturer=0x41624364,
               editor_width=400, editor_height=300)


class Auv3BundleTests(unittest.TestCase):
    def test_editor_product_is_a_ui_extension_with_table_identity(self):
        extension, container = (plistlib.loads(plistlib.dumps(p)) for p in bundle.plists(PRODUCT, "0123456789abcdef"))
        self.assertEqual(container["CFBundleIdentifier"], "org.example.delay.auv3")
        self.assertEqual(container["CFBundlePackageType"], "APPL")
        self.assertEqual(extension["CFBundleIdentifier"], "org.example.delay.auv3.extension")
        self.assertEqual(extension["CFBundlePackageType"], "XPC!")
        ns = extension["NSExtension"]
        self.assertEqual(ns["NSExtensionPointIdentifier"], "com.apple.AudioUnit-UI")
        self.assertEqual(ns["NSExtensionPrincipalClass"], "RavetAUv3ViewController_0123456789abcdef")
        component = ns["NSExtensionAttributes"]["AudioComponents"][0]
        self.assertEqual((component["type"], component["subtype"], component["manufacturer"]), ("aufx", "TEST", "AbCd"))
        self.assertEqual(component["factoryFunction"], ns["NSExtensionPrincipalClass"])
        self.assertEqual(component["version"], 0x010203)
        self.assertEqual(component["tags"], ["Effects"])
        self.assertTrue(component["sandboxSafe"])

    def test_editorless_instrument_uses_the_plain_factory(self):
        product = dict(PRODUCT, au_type=0x61756D75, editor_width=0, editor_height=0)
        extension, _ = bundle.plists(product, "feed")
        ns = extension["NSExtension"]
        self.assertEqual(ns["NSExtensionPointIdentifier"], "com.apple.AudioUnit")
        self.assertEqual(ns["NSExtensionPrincipalClass"], "RavetAUv3Factory_feed")
        self.assertEqual(ns["NSExtensionAttributes"]["AudioComponents"][0]["tags"], ["Synthesizer"])

    def test_subtype_override_and_invalid_codes(self):
        extension, _ = bundle.plists(PRODUCT, "x", subtype=bundle.checked_code("RvD3", "--au-subtype"))
        self.assertEqual(extension["NSExtension"]["NSExtensionAttributes"]["AudioComponents"][0]["subtype"], "RvD3")
        for bad in ("abc", "abcde", "ab\x01c"):
            with self.assertRaises(ValueError):
                bundle.checked_code(bad, "--au-subtype")
        with self.assertRaises(ValueError):
            bundle.plists(dict(PRODUCT, version="1.2"), "x")


if __name__ == "__main__":
    unittest.main()
