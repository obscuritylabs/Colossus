#!/usr/bin/env python3
"""Install a pinned workspace interpreter and print the required sandbox grants.

Use a trusted Python 3.10+ interpreter. Never executes the downloaded program,
modifies worker configuration or adds a directory to PATH.
"""

import argparse
from contextlib import ExitStack, contextmanager
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile


NODE = "24.24.0"
PYTHON = "3.12.16"
STANDALONE = "20261211"
# Node SHASUMS256.txt and Astral release asset SHA-256 digests, respectively.
PINS = {
    "linux-x86_64": (
        "e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17",
        "cd332a11067f6b347839bc5f88a350b0bc00437a1e1db7629d66e03a7d4fba56",
    ),
    "linux-aarch64": (
        "1d72b6c0f94bed300f455af7a57c373b1b899cf6768c51176b336a200db5de31",
        "f6ef16a71467610f47734e0621aaf4e7d3ea14e8000ca62999e43a02e25065a0",
    ),
    "darwin-x86_64": (
        "9f749d88dc6e897408052afabe47634f9543b3f79a1e019324cbc8adba4c4862",
        "d09ad35535460dab4e0138ff7773c6d28694efa012898b5ae82d278e9d6f157d",
    ),
    "darwin-aarch64": (
        "b44dda7ea8b483f634fc68905757ce3f75f20a52467d748a12dfc364eb605960",
        "3bd0bed8be496ce15ab7cd4e6d0426a43d72c238c3e101a618f078b8204ce937",
    ),
    "windows-x86_64": (
        "97cde0e6f2bfc44422cdb37ea507ca06f257b8bd70852ee532d44684e46561fc",
        "7e10570ab4d0c7b21560f86ddf8b2214f4192a9ec4428c57b8250adab68755cd",
    ),
    "windows-aarch64": (
        "e182bd1026a6811c5ef22d8380dcc0bbb78006f752ee911f830f9b418e0da22f",
        "57f85c827b81a001f5ee2776d1f828b025003e9f80f2949f5def18d3da8b1e00",
    ),
}


def distribution(kind, target):
    system, machine = target.split("-")
    windows = system == "windows"
    if kind == "node":
        arch = {"x86_64": "x64", "aarch64": "arm64"}[machine]
        base = f"node-v{NODE}-{'win' if windows else system}-{arch}"
        name = base + (".zip" if windows else ".tar.xz")
        url = f"https://nodejs.org/dist/v{NODE}/{name}"
        return url, PINS[target][0], base, "node.exe" if windows else "bin/node"
    suffix = {"linux": "unknown-linux-gnu", "windows": "pc-windows-msvc", "darwin": "apple-darwin"}
    name = f"cpython-{PYTHON}+{STANDALONE}-{machine}-{suffix[system]}-install_only_stripped.tar.gz"
    url = f"https://github.com/astral-sh/python-build-standalone/releases/download/{STANDALONE}/{name}"
    return url, PINS[target][1], "python", "python.exe" if windows else "bin/python3.12"


def digest(file):
    h = hashlib.sha256()
    with file.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    return h.digest()


def fingerprint(root):
    # Also checked by colossus-sandbox after approval, with the executable path
    # (including this digest) in the authorized request.
    h = hashlib.sha256()
    for name in sorted(path.relative_to(root).as_posix() for path in root.rglob("*") if path.is_file()):
        h.update(name.encode("utf-8") + b"\0" + digest(root / name))
    return h.hexdigest()


def fetch(url, expected, path, archives):
    source = archives / url.rsplit("/", 1)[1] if archives else None
    with source.open("rb") if source else urllib.request.urlopen(url, timeout=60) as stream:
        with path.open("xb") as output:
            total = 0
            while block := stream.read(1024 * 1024):
                total += len(block)
                if total > 128 * 1024 * 1024:
                    raise ValueError("runtime archive exceeds the size limit")
                output.write(block)
    if digest(path).hex() != expected:
        raise ValueError("runtime archive SHA-256 mismatch")


def extract(archive, prefix, executable, root):
    def publish(name, reader):
        member = PurePosixPath(name)
        if not member.parts or member.parts[0] != prefix or ".." in member.parts or "\\" in name or ":" in name:
            raise ValueError("invalid runtime archive path")
        relative = member.relative_to(prefix)
        if relative.as_posix() not in (executable, "LICENSE", "LICENSE.txt"):
            if prefix != "python":
                return
            # Only the interpreter, runtime libraries and stdlib. No package managers.
            if {"site-packages", "ensurepip", "__pycache__"}.intersection(relative.parts):
                return
            if relative.parts[0] not in ("lib", "Lib", "DLLs") and relative.suffix != ".dll":
                return
        target = root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        with reader() as data, target.open("xb") as output:
            shutil.copyfileobj(data, output)

    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as source:
            for entry in source.infolist():
                if not entry.is_dir():
                    publish(entry.filename, lambda: source.open(entry))
    else:
        with tarfile.open(archive, mode="r:*") as source:
            for entry in source:
                if entry.isfile():
                    publish(entry.name, lambda: source.extractfile(entry))
    if not (root / executable).is_file() or not any(root.rglob("LICENSE*")):
        raise ValueError("incomplete runtime archive")


@contextmanager
def stage(kind, target, root, archives, grant_read):
    url, expected, prefix, executable = distribution(kind, target)
    version = NODE if kind == "node" else PYTHON
    parent = root / f"{kind}-{version}-{target}"
    parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=parent) as temp:
        archive = Path(temp) / "download"
        fetch(url, expected, archive, archives)
        staging = Path(temp) / "payload"
        staging.mkdir()
        if grant_read:
            # Public distribution files only. Never grant access to the user's
            # profile, the staging parent directory or any existing installation.
            program = Path(os.environ["SystemRoot"]) / "System32" / "icacls.exe"
            subprocess.run([program, str(staging), "/grant:r", "*S-1-15-2-1:(OI)(CI)(RX)"],
                           check=True, stdout=subprocess.DEVNULL)
        extract(archive, prefix, executable, staging)
        manifest = {"runtime": kind, "version": version, "target": target,
                    "source": url, "sha256": expected, "executable": executable}
        (staging / "runtime.json").write_bytes(json.dumps(manifest, sort_keys=True).encode("utf-8"))
        destination = parent / ("colossus-runtime-v1-" + fingerprint(staging))
        if os.path.lexists(destination):
            raise FileExistsError(f"runtime already exists, refusing to replace {destination}")
        for path in staging.rglob("*"):
            if path.is_file():
                path.chmod(0o555 if path == staging / executable else 0o444)
        yield staging, destination, executable


def install(runtimes, target, root, archives, grant_read):
    """Verify every requested package before publishing the first one."""
    grants = {"executables": [], "filesystem": []}
    with ExitStack() as stack:
        packages = [
            stack.enter_context(stage(kind, target, root, archives, grant_read))
            for kind in runtimes
        ]
        for kind, (staging, destination, executable) in zip(runtimes, packages, strict=True):
            if os.path.lexists(destination):
                raise FileExistsError(f"runtime already exists, refusing to replace {destination}")
            staging.rename(destination)
            if os.name != "nt":
                for directory in destination.rglob("*"):
                    if directory.is_dir():
                        directory.chmod(0o555)
                destination.chmod(0o555)
            grants["executables"].append(str(destination / executable))
            for path in runtime_read_roots(kind, target, destination):
                grants["filesystem"].append({"mode": "read", "root": str(path)})
    return grants


def runtime_read_roots(kind, target, package):
    if kind == "python" and not target.startswith("windows-"):
        return [package]
    # Linux Node loads the system OpenSSL configuration even for offline scripts.
    # Propose only the file it reads. Installation never changes the worker policy.
    config = Path("/etc/ssl/openssl.cnf")
    if kind == "node" and target.startswith("linux-") and config.is_file():
        return [config]
    return []


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runtime", choices=("node", "python", "both"))
    parser.add_argument("--root", type=Path,
                        help="absolute, operator-controlled installation directory outside projects")
    parser.add_argument("--sources", action="store_true", help="print the pinned URLs and checksums without installing")
    parser.add_argument("--archives", type=Path, help="offline directory with the original archive names")
    parser.add_argument("--windows-appcontainer-read", action="store_true",
                        help="grant AppContainers read/execute access to the new public payload on Windows")
    args = parser.parse_args()
    if args.windows_appcontainer_read and os.name != "nt":
        parser.error("--windows-appcontainer-read is only available on Windows")
    machine = platform.machine().lower()
    arch = {"amd64": "x86_64", "arm64": "aarch64"}.get(machine, machine)
    target = platform.system().lower() + "-" + arch
    if target not in PINS:
        parser.error("unsupported runtime target")
    runtimes = ["node", "python"] if args.runtime == "both" else [args.runtime]
    if args.sources:
        for kind in runtimes:
            url, expected, _, _ = distribution(kind, target)
            print(f"{expected}  {url}")
        return
    if not args.root or not args.root.is_absolute():
        parser.error("--root must be absolute")
    grants = install(runtimes, target, args.root.resolve(), args.archives, args.windows_appcontainer_read)
    print(json.dumps({"sandbox": grants}, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Workspace runtime installation failed: {error}")
