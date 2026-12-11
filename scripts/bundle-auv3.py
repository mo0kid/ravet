#!/usr/bin/env python3
"""Build a native AUv3 app extension (inside a minimal container app) from any
RAVET product; nothing is installed or registered unless --register is given."""
import argparse
from pathlib import Path
import sys

from auv3_native_bundle import MOCKS, build
from auv3_register import register_and_validate


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plugin", default="delay", help="Product in examples/<plugin>-plugin")
    parser.add_argument("--manifest-path", type=Path, help="Cargo.toml of an external product crate")
    parser.add_argument("--product-library", type=Path, help="Already built trusted dylib exporting ravet_plugin_v1")
    parser.add_argument("--mock", choices=MOCKS, help="Build a test-only C++ product instead of Rust")
    parser.add_argument("--build-dir", type=Path)
    parser.add_argument("--au-subtype", help="Override the AU subtype (four characters), e.g. to keep an "
                        "installed AUv2 of the same product apart while validating")
    parser.add_argument("--validate", action="store_true", help="Run in-process contracts on the built extension")
    parser.add_argument("--register", action="store_true", help="Register the extension with PlugInKit, run auval "
                        "and the out-of-process host check, then unregister it")
    parser.add_argument("--log", type=Path, help="With --register: save the auval output here")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    try:
        app = build(root, args)
    except ValueError as error:
        parser.error(str(error))
    if args.register:
        return register_and_validate(app, args.build_dir or app.parents[1], log=args.log)
    return 0


if __name__ == "__main__":
    sys.exit(main())
