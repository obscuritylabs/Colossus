#!/usr/bin/env python3
"""Stage, sign and verify the Apple Silicon Desktop browser, in that order.

Only the credential-free stage imports the compiler/staging utilities. Signing
never launches a staged executable or takes a path from its inventory.
"""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import plistlib
import re
import stat
import subprocess
import sys

SCRIPTS = Path(__file__).resolve().parent
NATIVE = SCRIPTS.parent / "native/browser"
sys.path.insert(0, str(NATIVE / "scripts"))
import component

HOST = "Colossus Browser Host.app"
HOST_ID = "com.obscuritylabs.colossus.native-browser-host.preview"
PROGRAM = "colossus-native-browser-host"
ENTRY = "Contents/MacOS/" + PROGRAM
FRAMEWORK = "Chromium Embedded Framework.framework"
HELPERS = ["Colossus Browser Helper" + suffix for suffix in
           ("", " (Renderer)", " (GPU)", " (Plugin)", " (Alerts)")]
LIBRARIES = ("libcef_sandbox.dylib", "libvk_swiftshader.dylib", "libvulkan.dylib")
LINKS = {name: "Versions/A/" + name for name in ("Chromium Embedded Framework", "Libraries", "Resources")}
LINKS["Versions/Current"] = "A"
PREFIX = b"COLOSSUS_MAC_BROWSER_V1="
SUFFIX = b":END_COLOSSUS_MAC_BROWSER"
SIGN = "/usr/bin/codesign"


def require(condition: bool, reason: str) -> None:
    if not condition:
        raise ValueError(reason)


def regular(path: Path) -> Path:
    metadata = path.lstat()
    require(path.resolve(strict=True) == path and stat.S_ISREG(metadata.st_mode)
            and not metadata.st_mode & 0o6022 and metadata.st_nlink == 1,
            "Expected a canonical unshared browser file")
    return path


def stage(host: Path, manifest: Path, native_build: Path, cef: Path, executable: Path) -> None:
    import stage_macos
    component.directory(host.parent, create=True)
    require(not manifest.exists() and not manifest.is_symlink(), "Unexpected existing inventory")
    stage_macos.stage_app(cef, native_build, executable, host, "macosarm64", HOST_ID,
                          host=True, functional_preview=True)
    inventory = host.with_suffix(".app.browser-component.json")
    # This inventory is only a consistency check on the unsigned handoff.
    # Restore the four precise local links after secure extraction, before
    # verifying that inventory. No ZIP symlink is ever admitted.
    framework = host / "Contents/Frameworks" / FRAMEWORK
    for name, target in LINKS.items():
        link = framework / name
        require(os.readlink(link) == target, "Unexpected CEF framework link")
        link.unlink()
    inventory.rename(manifest)


def inspect(path: Path, team: str) -> str:
    subprocess.run([SIGN, "--verify", "--strict", str(path)], check=True)
    info = subprocess.run([SIGN, "-d", "--verbose=4", str(path)], check=True,
                          stderr=subprocess.PIPE, text=True).stderr.splitlines()
    expected = "not set" if team == "ADHOC" else team
    require("TeamIdentifier=" + expected in info, "Browser signature belongs to the wrong team")
    if team != "ADHOC":
        require(any(line.startswith("Authority=Developer ID Application: ") for line in info)
                and any(line.startswith("Timestamp=") for line in info),
                "Stable browser requires a timestamped Developer ID signature")
    hashes = [line[7:] for line in info if line.startswith("CDHash=")]
    require(len(hashes) == 1 and re.fullmatch("[a-f0-9]{40}", hashes[0]) is not None,
            "Missing or ambiguous native browser code hash")
    return hashes[0]


def binding(sidecar: Path, value: bytes, patch: bool) -> None:
    require(len(value) == 144 and sidecar.stat().st_size <= 1024**3, "Invalid browser binding size")
    expected = PREFIX + (b"0" * len(value) if patch else value) + SUFFIX
    with regular(sidecar).open("r+b" if patch else "rb") as image:
        data = image.read()
        require(data.startswith(b"\xcf\xfa\xed\xfe") and data.count(expected) == 1,
                "Missing, repeated or mismatched Apple Silicon sidecar browser binding")
        if patch:
            image.seek(data.index(expected) + len(PREFIX))
            require(image.write(value) == len(value), "Incomplete browser binding write")
            image.flush()
            os.fsync(image.fileno())


def seal(host: Path, manifest: Path, sidecar: Path, team: str, sign: bool) -> None:
    require(team == "ADHOC" or re.fullmatch("[A-Z0-9]{10}", team) is not None, "Invalid browser team")
    component.directory(host)
    regular(manifest)
    frameworks = host / "Contents/Frameworks"
    framework = frameworks / FRAMEWORK
    version = framework / "Versions/A"
    for path in (host, frameworks, framework, version):
        require(path.is_dir() and path.resolve(strict=True) == path, "Unsafe native code directory")
    if sign:
        for path in host.rglob("*"):
            require(not path.is_symlink(), "Unexpected link in unsigned browser image")
        for name, target in LINKS.items():
            (framework / name).symlink_to(target)
    for name, target in LINKS.items():
        require(os.readlink(framework / name) == target, "Unexpected signed CEF framework link")
    initial = component.verify_installed(host, manifest)
    require(initial["executable"] == ENTRY and initial["platform"] == "macosarm64",
            "Unexpected installed browser target")
    require(sum(entry["kind"] == "symlink" for entry in initial["files"]) == len(LINKS),
            "Unexpected additional framework links")
    with regular(host / "Contents/Info.plist").open("rb") as info:
        application = plistlib.load(info)
    require(application.get("CFBundleIdentifier") == HOST_ID and application.get("CFBundleExecutable") == PROGRAM,
            "Incorrect browser host identity")
    helpers = [frameworks / (name + ".app") for name in HELPERS]
    libraries = [regular(version / "Libraries" / name) for name in LIBRARIES]
    front = regular(host / ENTRY)
    body = regular(front.with_name(PROGRAM + " Body"))
    bodies = [body] + [regular(helper / "Contents/MacOS" / (helper.stem + " Body")) for helper in helpers]
    # An internally consistent uploaded inventory cannot authorize extra
    # code, helper roles, or diagnostic material on the signing runner.
    programs = {front, *bodies, *libraries, regular(version / "Chromium Embedded Framework")}
    programs.update(helper / "Contents/MacOS" / helper.stem for helper in helpers)
    require(set(frameworks.iterdir()) == {framework, *helpers}, "Unexpected bundled component")
    require(set((version / "Libraries").iterdir()) ==
            {*libraries, version / "Libraries/vk_swiftshader_icd.json"}, "Unexpected Chromium libraries")
    found = set()
    for entry in initial["files"]:
        path = host / entry["path"]
        require("diagnostic" not in entry["path"] and "profile_crypto" not in entry["path"]
                and path.suffix != ".policy" and not path.name.endswith("-development.json"),
                "Unexpected diagnostic material")
        if entry["kind"] == "file" and (entry["mode"] & 0o111 or path.suffix == ".dylib"):
            found.add(path)
    require(found == programs, "Unexpected executable code in browser component")
    for helper in helpers:
        regular(helper / "Contents/MacOS" / helper.stem)
        with regular(helper / "Contents/Info.plist").open("rb") as info:
            metadata = plistlib.load(info)
        suffix = helper.stem.removeprefix("Colossus Browser Helper").strip(" ()").lower()
        identifier = HOST_ID + ".helper" + ("." + suffix if suffix else "")
        require(metadata.get("CFBundleExecutable") == helper.stem
                and metadata.get("CFBundleIdentifier") == identifier,
                "Unexpected helper identity")
    for name in ("LICENSE.txt", "CREDITS.html"):
        regular(host / "Contents/Resources/cef-notices" / name)
    if sign:
        identity = os.environ["COLOSSUS_DESKTOP_SIGNING_IDENTITY"]
        require((team == "ADHOC") == (identity == "-"), "Browser signing channel mismatch")
        for target in [*libraries, framework, *bodies, *helpers, host]:
            args = [SIGN, "--force", "--sign", identity, "--options", "runtime",
                    "--timestamp=none" if identity == "-" else "--timestamp"]
            if target in bodies:
                entitlements = (NATIVE / "mac/development.entitlements.plist" if identity == "-"
                                else SCRIPTS / "desktop-browser-macos.entitlements.plist")
                args.extend(["--entitlements", str(entitlements)])
            subprocess.run([*args, str(target)], check=True)
        # The runner's private staging area stays 0700. The public bundle
        # must also work when installed in /Applications by another account.
        # Normalize before sealing the final modes in the component inventory.
        application_root = host.parents[2]
        for item in [application_root, *application_root.rglob("*")]:
            mode = item.lstat().st_mode
            if stat.S_ISLNK(mode):
                continue
            if stat.S_ISDIR(mode):
                item.chmod(0o755)
            else:
                regular(item).chmod(0o755 if mode & 0o111 else 0o644)
        manifest.unlink()
        component.installed_inventory(host, "macosarm64", ENTRY, manifest)
        regular(manifest).chmod(0o644)
        component.verify_installed(host, manifest)
    subprocess.run([SIGN, "--verify", "--deep", "--strict", str(host)], check=True)
    hashes = {path: inspect(path, team) for path in [*libraries, framework, *bodies, *helpers, host]}
    binding(sidecar, (component.digest_file(manifest) + hashes[host] + hashes[body]).encode("ascii"), sign)


def main() -> None:
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    for command in ("stage", "sign", "verify"):
        sub = commands.add_parser(command)
        sub.add_argument("--app", required=True, type=Path)
        if command == "stage":
            for flag in ("--native-build", "--cef-root", "--executable"):
                sub.add_argument(flag, required=True, type=Path)
        else:
            sub.add_argument("--team-id", required=True)
    args = parser.parse_args()
    require(args.app.resolve(strict=True) == args.app and args.app.name == "Colossus Desktop.app",
            "Expected the exact canonical Desktop application")
    contents = args.app / "Contents"
    host = contents / "Frameworks" / HOST
    manifest = contents / "Resources/colossus-browser-manifest.json"
    if args.command == "stage":
        stage(host, manifest, args.native_build, args.cef_root, args.executable)
    else:
        seal(host, manifest, contents / "MacOS/colossus-sidecar", args.team_id, args.command == "sign")


if __name__ == "__main__":
    main()
