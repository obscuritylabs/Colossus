"""Build the checked-in freestanding reactor from verified upstream archives.

Run: python build.py QUICKJS_SOURCE.tar.gz rquickjs-sys-0.14.0.crate PATH_TO_zig
The Zig 0.15.2 distribution supplies clang, wasm-ld and compiler builtins.
"""
import hashlib
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

PACKAGE_SHA256 = "cee271d0eeba64f0915b846cb7ae02e16faf3dfdffdca91731101d9d30fe3423"
QUICKJS_COMMIT = "d7215b0ad3fc2c562e8317fd9bca058fd4863804"
QUICKJS_SHA256 = "a49defe70cbcae9226d9fac025af116e87ebae2440dcff1ca3c80b79e1cdef0b"
root = Path(__file__).resolve().parent
quickjs, archive, zig = (Path(arg).resolve() for arg in sys.argv[1:])
if hashlib.sha256(archive.read_bytes()).hexdigest() != PACKAGE_SHA256:
    sys.exit("rquickjs-sys shim archive checksum mismatch")
if hashlib.sha256(quickjs.read_bytes()).hexdigest() != QUICKJS_SHA256:
    sys.exit("QuickJS-NG source archive checksum mismatch")
if subprocess.check_output([zig, "version"], text=True).strip() != "0.15.2":
    sys.exit("Zig 0.15.2 required")
with tempfile.TemporaryDirectory() as temp:
    with tarfile.open(archive) as package:
        package.extractall(temp, filter="data")
    with tarfile.open(quickjs) as package:
        package.extractall(temp, filter="data")
    src = Path(temp) / "rquickjs-sys-0.14.0"
    qjs, libc = Path(temp) / ("quickjs-" + QUICKJS_COMMIT), src / "vendor/wasi-libc"
    if (qjs / "LICENSE").read_text() != (root / "LICENSE-quickjs").read_text():
        sys.exit("QuickJS-NG distribution license mismatch")
    common = [
        "-target", "wasm32-freestanding", "-O2", "-DNDEBUG", "-std=gnu11",
        "-DEMSCRIPTEN=1", "-D_GNU_SOURCE", "-DFE_DOWNWARD=0", "-DFE_UPWARD=0",
        "-ffunction-sections", "-fdata-sections", "-fno-ident", "-isystem", libc / "include",
        f"-ffile-prefix-map={src}=rquickjs-sys-0.14.0", f"-ffile-prefix-map={root}=guest",
        f"-ffile-prefix-map={qjs}=quickjs-ng-0.18.0",
        "-I", qjs,
    ]
    sources = [qjs / name for name in ("libregexp.c", "libunicode.c", "quickjs.c", "dtoa.c")]
    sources += [src / "wasm-shim/shim.c", root / "reactor.c"]
    objects = []
    for source in sources:
        obj = Path(temp) / (source.stem + ".o")
        subprocess.run([zig, "cc", *common, "-c", source, "-o", obj], check=True)
        objects.append(obj)
    subprocess.run([
        zig, "cc", "-target", "wasm32-freestanding", *objects, libc / "lib/libc.a",
        "-Wl,--no-entry", "-Wl,--strip-all", "-Wl,--export-memory", "-Wl,-z,stack-size=524288",
        "-Wl,--max-memory=33554432", "-o", Path(temp) / "reactor.wasm"
    ], check=True)
    reactor = (Path(temp) / "reactor.wasm").read_bytes()
def leb(value):
    data = bytearray()
    while value >= 128:
        data.append(128 | (value & 127))
        value >>= 7
    data.append(value)
    return data


# Keep all distributor notices in every native product embedding this guest.
section_name = b"colossus.third-party-notices"
notices = "\n\n".join(path.name + "\n\n" + path.read_text(encoding="utf-8")
                      for path in sorted(root.glob("LICENSE*")))
section = leb(len(section_name)) + section_name + notices.encode()
reactor += b"\0" + leb(len(section)) + section
with tempfile.NamedTemporaryFile(dir=root, delete=False) as stream:
    stream.write(reactor)
Path(stream.name).replace(root / "quickjs-ng.wasm")
print(hashlib.sha256(reactor).hexdigest())
