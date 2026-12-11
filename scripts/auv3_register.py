"""Temporarily register a built AUv3 extension, validate it, and unregister it.

Registration uses LaunchServices (`lsregister -f`) on the built container
app and PlugInKit (`pluginkit -a`) on its extension, in place. Before registering, the AudioComponent
registry must not already hold the same type/subtype/manufacturer, so the
validator cannot pick up another installation (for example an AUv2 of the same
product). `finally` always unregisters with `pluginkit -r` and LaunchServices.
"""
from pathlib import Path
import plistlib
import subprocess
import time

LSREGISTER = ("/System/Library/Frameworks/CoreServices.framework/Frameworks/"
              "LaunchServices.framework/Support/lsregister")


def _count(tool, identity):
    # AudioComponentFindNext in a fresh process (faster than `auval -a`).
    return int(subprocess.check_output([str(tool), "--count", *identity], text=True).strip().splitlines()[-1])


def register_and_validate(app, build_dir, *, log=None):
    app = Path(app).resolve()
    appex = next((app / "Contents/PlugIns").glob("*.appex"))
    with (appex / "Contents/Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    component = info["NSExtension"]["NSExtensionAttributes"]["AudioComponents"][0]
    identity = (component["type"], component["subtype"], component["manufacturer"])
    tool = Path(build_dir) / "ravet_auv3_host_check"
    if _count(tool, identity):
        raise SystemExit(f"{' '.join(identity)} is already registered; refusing to validate a different installation "
                         "(build with --au-subtype to use a separate identity)")
    status = 1
    try:
        # LaunchServices must know the container before PlugInKit accepts the
        # extension (launching the container app once has the same effect).
        subprocess.run([LSREGISTER, "-f", "-R", str(app)], check=True)
        subprocess.run(["pluginkit", "-a", str(appex)], check=True)
        # Registration reaches the AudioComponent registry asynchronously.
        for _ in range(30):
            if _count(tool, identity) == 1:
                break
            time.sleep(1)
        else:
            print("The extension did not appear in the AudioComponent registry within 30 s")
            subprocess.run(["pluginkit", "-m", "-v", "-i", info["CFBundleIdentifier"]])
            return 1
        command = ["auval", "-v", *identity]
        result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=300)
        if log:
            Path(log).parent.mkdir(parents=True, exist_ok=True)
            Path(log).write_text(result.stdout)
        print(result.stdout, end="")
        print("Command:", " ".join(command), "exit:", result.returncode)
        host = subprocess.run([str(tool), *identity], timeout=120)
        print("Out-of-process host check exit:", host.returncode)
        status = result.returncode or host.returncode
    finally:
        subprocess.run(["pluginkit", "-r", str(appex)])
        subprocess.run([LSREGISTER, "-u", str(app)])
        print("Unregistered:", appex)
    return status
