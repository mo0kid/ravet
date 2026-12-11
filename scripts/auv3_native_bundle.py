"""Build a native AUv3 app extension from a trusted local ravet_plugin_v1 library."""
import hashlib
import json
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tomllib

import third_party_notices

MOCKS = ("effect", "instrument", "midi", "sidechain", "stems", "midi2")
TAGS = {"aufx": "Effects", "aumu": "Synthesizer", "aumf": "Effects"}


def run(*args, capture=False):
    command = [str(arg) for arg in args]
    if capture:
        return subprocess.check_output(command, text=True)
    subprocess.run(command, check=True)


def fourcc(value):
    text = value.to_bytes(4, "big").decode("ascii")
    if any(ord(c) < 32 or ord(c) > 126 for c in text):
        raise ValueError("AU identity must contain four printable ASCII characters")
    return text


def checked_code(text, what):
    if len(text) != 4 or any(ord(c) < 32 or ord(c) > 126 for c in text):
        raise ValueError(f"{what} must be four printable ASCII characters")
    return text


def plists(product, suffix, *, subtype=None, manufacturer=None):
    """Extension and container Info.plist dictionaries from the loaded table."""
    version = [int(part) for part in product["version"].split(".")]
    if len(version) != 3 or any(part < 0 or part > 255 for part in version):
        raise ValueError("AU version needs three components in 0..255")
    editor = bool(product.get("editor_width"))
    principal = ("RavetAUv3ViewController_" if editor else "RavetAUv3Factory_") + suffix
    au_type = fourcc(product["au_type"])
    container_id = product["plugin_id"] + ".auv3"
    component = {
        "name": product["vendor"] + ": " + product["name"],
        "description": product["name"],
        "factoryFunction": principal,
        "type": au_type,
        "subtype": subtype or fourcc(product["au_subtype"]),
        "manufacturer": manufacturer or fourcc(product["au_manufacturer"]),
        "version": (version[0] << 16) | (version[1] << 8) | version[2],
        # The extension runs sandboxed; this does not claim real-time safety.
        "sandboxSafe": True,
        "tags": [TAGS[au_type]],
    }
    extension = {
        "CFBundleDevelopmentRegion": "en",
        "CFBundleExecutable": "RavetAUv3Extension",
        "CFBundleIdentifier": container_id + ".extension",
        "CFBundleName": product["name"],
        "CFBundleDisplayName": product["name"],
        "CFBundlePackageType": "XPC!",
        "CFBundleShortVersionString": product["version"],
        "CFBundleVersion": product["version"],
        "LSMinimumSystemVersion": "12.0",
        "NSHighResolutionCapable": True,
        "NSExtension": {
            "NSExtensionPointIdentifier": "com.apple.AudioUnit-UI" if editor else "com.apple.AudioUnit",
            "NSExtensionPrincipalClass": principal,
            "NSExtensionAttributes": {"AudioComponents": [component]},
        },
    }
    container = {
        "CFBundleDevelopmentRegion": "en",
        "CFBundleExecutable": "RavetAUv3Container",
        "CFBundleIdentifier": container_id,
        "CFBundleName": product["name"],
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": product["version"],
        "CFBundleVersion": product["version"],
        "LSMinimumSystemVersion": "12.0",
        "LSUIElement": True,
    }
    return extension, container


def build(root, args, *, runner=None, sign=True):
    run_ = (lambda *a, capture=False: runner.run(a, capture=capture)) if runner else run
    if sys.platform != "darwin":
        raise ValueError("AUv3 builds require macOS and Xcode")
    if args.mock and (args.product_library or args.manifest_path):
        raise ValueError("choose --mock, --product-library or a Cargo product")
    manifest = args.manifest_path
    product_package = None
    if args.mock:
        library = None
    elif args.product_library:
        library = args.product_library.expanduser().resolve()
    else:
        manifest = (manifest or root / "examples" / (args.plugin + "-plugin") / "Cargo.toml").resolve()
        with manifest.open("rb") as stream:
            package = tomllib.load(stream)
        name = package["package"]["name"]
        product_package = name
        run_("cargo", "build", "--manifest-path", manifest, "-p", name, "--release", "--locked")
        metadata = json.loads(run_("cargo", "metadata", "--manifest-path", manifest, "--no-deps",
                                   "--format-version", "1", capture=True))
        library_name = package.get("lib", {}).get("name", name.replace("-", "_"))
        library = Path(metadata["target_directory"]) / "release" / ("lib" + library_name + ".dylib")
    build_dir = (args.build_dir or root / "target/auv3-native" /
                 ("mock-" + args.mock if args.mock else args.plugin)).resolve()
    source = root / "adapters/auv3"
    common = ["cmake", "-S", source, "-B", build_dir, "-DCMAKE_BUILD_TYPE=Release"]
    run_(*common, "-DRAVET_PRODUCT_LIBRARY=")
    targets = ["ravet_auv3_metadata", "ravet_auv3_contracts", "ravet_auv3_host_check"]
    if args.mock:
        targets.append("ravet_auv3_mock_" + args.mock.replace("-", "_"))
    run_("cmake", "--build", build_dir, "--target", *targets, "--parallel", "2")
    if args.mock:
        library = build_dir / ("libravet_auv3_mock_" + args.mock + ".dylib")
    product = json.loads(run_(build_dir / "ravet_auv3_metadata", library, capture=True))
    suffix = hashlib.sha256(product["plugin_id"].encode()).hexdigest()[:16]
    subtype = checked_code(args.au_subtype, "--au-subtype") if args.au_subtype else None
    extension_plist, container_plist = plists(product, suffix, subtype=subtype)
    (build_dir / "Extension-Info.plist").write_bytes(plistlib.dumps(extension_plist))
    (build_dir / "Container-Info.plist").write_bytes(plistlib.dumps(container_plist))
    staged = build_dir / "product" / ("libravet_" + suffix + ".dylib")
    staged.parent.mkdir(exist_ok=True)
    shutil.copy2(library, staged)
    run_("install_name_tool", "-id", "@rpath/" + staged.name, staged)
    run_("codesign", "--force", "--sign", "-", staged)
    run_(*common, f"-DRAVET_PRODUCT_LIBRARY={staged}", f"-DRAVET_AUV3_SUFFIX={suffix}",
         f"-DRAVET_AUV3_PLIST={build_dir / 'Extension-Info.plist'}",
         f"-DRAVET_AUV3_CONTAINER_PLIST={build_dir / 'Container-Info.plist'}")
    run_("cmake", "--build", build_dir, "--target", "ravet_auv3", "ravet_auv3_extension",
         "ravet_auv3_container", "--parallel", "2")

    # Assemble: Container.app/Contents/PlugIns/<name>.appex/Contents/Frameworks
    # holds the adapter and product dylibs.
    app = build_dir / "AUv3" / (product["name"] + ".app")
    if app.exists():
        shutil.rmtree(app)
    shutil.copytree(build_dir / "RavetAUv3Container.app", app, symlinks=True)
    appex = app / "Contents/PlugIns" / (product["name"] + ".appex")
    appex.parent.mkdir(parents=True)
    shutil.copytree(build_dir / "RavetAUv3Extension.appex", appex, symlinks=True)
    frameworks = appex / "Contents/Frameworks"
    frameworks.mkdir()
    adapter = build_dir / ("libravet_auv3_" + suffix + ".dylib")
    shutil.copy2(adapter, frameworks / adapter.name)
    shutil.copy2(staged, frameworks / staged.name)
    notices = app / "Contents/Resources/notices"
    notices.mkdir(parents=True, exist_ok=True)
    shutil.copy2(root / "LICENSE", notices / "RAVET-LICENSE.txt")
    if product_package:
        third_party_notices.write(root, product_package, notices, manifest_path=manifest,
                                  run=lambda arguments, capture=False: run_(*arguments, capture=capture))
    elif not args.mock:
        print("note: --product-library given; add its third-party notices to "
              f"{notices} yourself", file=sys.stderr)
    if sign:
        # Inside out, ad hoc. The extension must be sandboxed to load.
        for dylib in sorted(frameworks.glob("*.dylib")):
            run_("codesign", "--force", "--sign", "-", "--timestamp=none", dylib)
        run_("codesign", "--force", "--sign", "-", "--timestamp=none",
             "--entitlements", source / "Extension.entitlements", appex)
        run_("codesign", "--force", "--sign", "-", "--timestamp=none",
             "--entitlements", source / "Container.entitlements", app)
        run_("codesign", "--verify", "--deep", "--strict", app)
    if args.validate:
        run_(build_dir / "ravet_auv3_contracts", appex, *([] if args.mock else ["real"]))
    print(app)
    return app
