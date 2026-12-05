# Embedded JavaScript guest

The worker instantiates a fresh QuickJS-NG 0.18.0 interpreter for each cell.
The [C source archive](https://codeload.github.com/quickjs-ng/quickjs/tar.gz/d7215b0ad3fc2c562e8317fd9bca058fd4863804)
is pinned to the [upstream release commit](https://github.com/quickjs-ng/quickjs/releases/tag/v0.18.0),
SHA-256 `a49defe70cbcae9226d9fac025af116e87ebae2440dcff1ca3c80b79e1cdef0b`.
The freestanding shim and wasi-sdk 24 libc object archive come from
[rquickjs-sys 0.14.0](https://crates.io/crates/rquickjs-sys/0.14.0),
[rquickjs commit d7ef5ee](https://github.com/DelSkayn/rquickjs/tree/d7ef5eeae702fea24c03643064de454f1c1dd4b0/sys).
The Colossus reactor accepts JavaScript source and exports a fixed mailbox in
the guest's own linear memory.

Rebuild with Python 3.12+ and [Zig 0.15.2](https://ziglang.org/download/0.15.2/).
The script checks both source archive hashes, the QuickJS license and compiler version. Cargo
compiles the checked-in guest into the Rust worker.

The verified build used the [Zig 0.15.2 Windows x64 wheel](https://pypi.org/project/ziglang/0.15.2/#files),
SHA-256 `ca80dc9c70dbdfdd9ee51d000de3501a95d33d9782ab9ab9b56f700484ebcd83`.
The source crate archive SHA-256 is
`cee271d0eeba64f0915b846cb7ae02e16faf3dfdffdca91731101d9d30fe3423`.

```sh
python build.py /path/to/quickjs-source.tar.gz /path/to/rquickjs-sys-0.14.0.crate /path/to/zig
```

The release SHA-256 is `828d41448acf46984e124903901944f8a2796832022de68efa5935216ac46e86`.
Its two function imports are `env.__rquickjs_host_now_us` and `colossus.request`.
The host supplies a constant clock value. The only exports are `memory`,
`source`, `run`, `output` and `output_size`. The guest's
`colossus.third-party-notices` custom section carries the upstream licenses.
The release review must verify the checksum, import/export table, notices and
resource/denial tests when updating either runtime. The worker accepts only
source cells and the bundled reactor.

Each cell has a fresh 32 MiB WebAssembly memory ceiling and a 24 MiB QuickJS
heap ceiling. The worker also limits Wasmi fuel, interpreter stack and host
requests. Linux applies a 512 MiB process address-space limit. Windows applies
a 512 MiB Job Object memory limit. On macOS, the worker measures its startup
virtual mappings, then permits up to 512 MiB of additional virtual address
space under `RLIMIT_AS`. The Darwin check includes a kernel-refused oversized
anonymous mapping before accepting source. A tighter inherited Unix limit wins.
The macOS limit includes the existing dyld mappings in its baseline and does
not measure resident memory. The release fixture runs a real cell through each
eligible platform's installed CLI to verify the guest can allocate and execute.
