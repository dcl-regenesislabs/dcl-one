# UUAV

A video/audio player for the Explorer built on a Rust core and FFmpeg 9.1,
with hardware-accelerated video decoding where the platform offers it and a
software decoder otherwise: VideoToolbox on macOS (Metal), D3D11VA on
Windows, VAAPI on Linux. Decoding runs **out of process**: FFmpeg never
shares the host's address space or GPU device, so a decoder crash cannot
take the engine down, and the decode process is **sandboxed** on every
platform (see [Sandboxing](#sandboxing)).

- `src/` (**uuav-core**) - the decode/playback core, linked into the helper
- `uuav-client/` - the library the host links (a plain `rlib`; its surface
  is the C ABI `uuav_*` entry points, called as ordinary Rust functions)
- `uuav-server/` - compiled to `uuav-helper(.exe)`, the process that hosts
  the core
- `uuav-ipc/` - the wire protocol and the native channels shared by both
- `dist/<target>/` - a runtime set built here with `build.sh` (ignored):
  the helper, the FFmpeg libraries it links and their license texts. On
  Linux and macOS `nix build .#uuav-dist` from the repository root builds
  the same set from [`infra/packages/uuav.nix`](../../infra/packages/uuav.nix)

The workspace is self-contained and pins its own compiler
(`rust-toolchain.toml`, independent of the Explorer's): the helper is a
separate process shipped as a binary, while the client crate builds on any
stable compiler the host uses. Its crates keep their `uuav-*` names rather
than the `dcl-*` convention of `library/`
([ADR](../../docs/adr/2026-11-03-uuav-native-video.md), amended by
[the Nix build](../../docs/adr/2026-11-08-uuav-nix-built-runtime.md)).

## How it works

The host initializes the runtime once with `uuav_init`: a probe texture
(an `id<MTLTexture>` on macOS, an `ID3D11Texture2D*` on Windows; ignored on
Linux, null accepted), the audio output format, three log callbacks and the
FFmpeg protocol whitelist. Everything else goes through per-player calls by
id. The client then:

- creates a duplex OS channel - a message-mode named pipe on Windows, an
  `AF_UNIX` socketpair on macOS and Linux - and on Linux a second
  socketpair that carries file descriptors;
- spawns `uuav-helper` **from the directory of the executable it is linked
  into** (resolved from one of its own symbols) and hands it its channel
  end by inheritance. A session token in the first message guards against a
  stale helper generation and the helper's ABI version must equal the
  client's;
- sends `Configure`: the helper creates its own GPU device on the same
  adapter (LUID on Windows, registry id on macOS; nothing on Linux) and
  runs the core init against it.

From then on the helper adapts IPC messages onto the core's C API:

- **Commands** (open/play/pause/seek/looping/rate) are fire-and-forget;
  only init-time calls block on replies.
- **State** is pushed back at ~50 Hz per player; every per-frame getter is
  served from that local cache (`uuav_player_current_time` extrapolates
  between snapshots), so getters never touch the wire. `MediaInfo` is sent
  once per open and again if the decoder changes (see below).
- **Video**: the helper drives the core's render events itself (~60 Hz),
  copies each presented frame into one of 3 cross-process shared slots and
  publishes the slot. On the host's render event (`uuav_get_render_callback`,
  called with the player id) the client copies the latest published slot
  into client-owned presentation planes and `uuav_player_get_video_texture`
  returns them: two `MTLTexture`s (plane 0 = Y `R8Unorm`, plane 1 = UV
  `RG8Unorm`) on macOS; one NV12 `ID3D11Texture2D` on Windows (`plane`
  ignored, the host creates R8/RG8 views over it); two tightly packed CPU
  buffers (Y at w x h, UV at w/2 x h/2) on Linux that the host uploads to
  its own textures. The pointers are stable across frames and survive
  resolution changes with a one-poll retire grace. The host converts
  NV12 to RGB itself.
- **Audio** crosses the boundary as messages: the helper pulls interleaved
  `f32` from the core every 10 ms and the client feeds a ~50 ms jitter ring
  that the host's audio callback drains with `uuav_player_read_audio`
  (never blocks, pads silence). UUAV opens no audio device.

### Decoding: hardware first, software otherwise

Every stream opens on the platform hardware decoder when the codec has one
and the device exists; otherwise, and when `UUAV_FORCE_SW_DECODE=1` is set
in the host's environment (inherited by the helper), it opens on the plain
`libavcodec` decoder with frame threading. A hardware decoder that fails
before its first frame - a profile the hardware rejects only surfaces from
the first packets - is replaced by a software decoder and the packets it
was fed are replayed, so the stream restarts from its parameter sets with no
visible gap. Software-decoded frames are converted to NV12 (`libswscale`)
and uploaded into the same presentation planes the hardware path blits
into, so the host sees one contract. `MediaInfo.decoder` names what is in
use (`videotoolbox`, `d3d11va`, `vaapi`, `software`); the warning callback
reports every fallback once. The hardware lookup goes by hwaccel, not by
registry order: for AV1 the native decoder (hwaccel hooks only) is chosen
on a capable GPU and libdav1d otherwise.

On Linux the VAAPI surfaces are downloaded to system memory after decoding
(nothing shares them with the host), so hardware and software frames take
the same CPU path there; zero-copy DMA-BUF sharing is a follow-up.

### Crash recovery

The helper is watched by a recovery worker inside the client. If it dies,
playback self-heals with no host involvement: every command keeps a
per-player *desired state* (url, play/pause, looping, rate, resume
position) current, so the worker respawns the helper (backoff 0 s/1 s/3 s),
re-runs the init handshake, and rebuilds every player - reopen, resume
playback, seek back to where the clock was. During the outage players read
`UUAV_OPENING`, commands are absorbed into desired state, the video freezes
on the last presented frame (the presentation planes are client-owned and
never die), and audio pads silence. Public player ids stay stable across
helper generations. After three failed respawns the runtime parks
(`UUAV_ERROR`) until the next open/play re-arms it. Every death still
reports once through the error callback.

The helper never outlives the host: it watches the parent pid and exits
when the host goes away for any reason; `uuav_deinit` shuts it down
gracefully (≤1 s, then kill).

### Sandboxing

FFmpeg demuxes attacker-controlled media (URLs come from untrusted scenes),
so the helper runs with the least authority that still allows decoding and
outbound network access. On every platform a compromised decoder cannot
launch another process or persist files on disk; the mechanism is the
native one of each OS:

- **Windows: restricted at spawn, by the client** (`uuav-client/src/sandbox_windows.rs`).
  The helper is created suspended under a restricted low-integrity token,
  assigned to a single-process kill-on-close job object, given a process
  mitigation policy (DEP, ASLR, CFG, strict handle checks, heap
  terminate-on-corruption), and only then resumed. The low-IL helper cannot
  duplicate texture handles into the host, so the client pulls them out.
- **macOS: self-lockdown under Seatbelt** (`uuav-server/src/sandbox_macos.rs`,
  `uuav-server/helper.sb`). As the first act of `main` the helper applies a
  deny-by-default profile: system library reads, Metal/IOSurface/VideoToolbox
  user clients, outbound TCP/UDP plus the DNS and trustd brokers, and
  `mach-lookup` of exactly the one per-session service the client
  registered for IOSurface transfer. `process-exec`, `process-fork` and
  every file write are denied. The IOSurface channel authenticates its
  sender by the kernel audit trailer.
- **Linux: Landlock plus seccomp** (`uuav-server/src/sandbox_linux.rs`).
  As the first act of `main` the helper restricts the filesystem to
  read-only access to the system library and configuration trees and its
  own directory, with read-write only on `/dev/dri` (VAAPI) and
  `/dev/null`, then installs a seccomp filter that denies `execve`,
  `execveat`, `fork`, `vfork`, `clone` without `CLONE_THREAD`, `ptrace` and
  `process_vm_*` (`clone3` answers `ENOSYS` so glibc falls back to the
  inspectable `clone`). This is weaker than Seatbelt: devices, IPC and the
  network are not enumerated, and a kernel without Landlock (5.13+) keeps
  only the seccomp half; the helper's startup log line says which. The
  descriptor channel authenticates its sender by `SO_PASSCRED`.

**Fail closed** everywhere: if the sandbox fails to apply the helper exits
and the client's recovery surfaces `UUAV_ERROR`; there is no bypass switch.
The `file:` protocol works for local development because the client passes
`--allow-file-read` when the protocol whitelist contains `file`, which opens
broad *reads* only; shipped hosts never pass it.

Debugging a macOS denial: `log stream --style compact --predicate 'sender == "Sandbox"'`
and look for `uuav-helper(pid) deny(1) <operation> <name>` lines. On Linux,
`strace -f -e trace=openat,execve` on the helper shows `EACCES`/`EPERM`
from the two layers.

### Headless smoke test

`uuav-client/examples/smoke.rs` exercises the whole pipeline without a
host engine: it creates a real GPU probe (nothing on Linux), walks the C
ABI like the Explorer does, expects a stream to reach PLAYING with video
pointers and audible audio, then kills the helper and asserts playback
self-recovers. Build the runtime set, stage it next to the example and run:

```bash
bash build.sh                                                   # dist/<target>/
cargo build -p uuav-client --example smoke
python3 ../../tooling/uuav/stage-dist.py host .target/debug/examples
.target/debug/examples/smoke [media-url]                        # hardware decode
UUAV_FORCE_SW_DECODE=1 .target/debug/examples/smoke [media-url] # software decode
```

With Nix the same run needs no cargo: `nix build .#uuav-dist .#uuav-smoke`
from the repository root, stage `result` into a directory, copy
`result-1/bin/smoke` beside it and run that.

`samples/av1.mp4` is a 10 s AV1 test pattern without audio. CI plays it
from the checkout with `UUAV_SMOKE_NO_AUDIO=1`, so the AV1 check needs no
other host.

`gaps.rs` and `soak.rs` probe audio gaps and pacing the same way.

## Building

The FFmpeg prefix lives in `.third_party/ffmpeg` (`FFMPEG_DIR` in
`.cargo/config.toml`); `build.sh` links the helper against it and copies
the runtime libraries into `dist/<target>/` from the same prefix, so the
majors can never drift apart. FFmpeg is configured from `--disable-everything`
up with the decoders, demuxers, parsers, protocols, bitstream filters and
hardware decoders scene media needs (the lists in
[`infra/packages/uuav.nix`](../../infra/packages/uuav.nix)); libavfilter and
libavdevice are not built, and neither is libxml2, so there is no `dash`
demuxer. AV1 decodes in software through libdav1d (BSD-2-Clause, linked
statically into libavcodec): FFmpeg's own `av1` decoder carries the hwaccel
hooks only. FFmpeg is used as shared libraries under LGPL-2.1 on all three
platforms; the license texts ship next to the binaries. The build has no
https, tls or crypto protocol: the helper fetches `http(s)` itself
(`src/playback/http.rs`: ureq over rustls, roots from the OS store, with
Mozilla's bundle only where that store is empty; HLS
AES-128 segments decrypted in process) and hands
FFmpeg custom I/O contexts; `tcp`, `udp` and `rtp` stay for RTSP, and
FFmpeg's `http` protocol stays linked only because the `rtsp` demuxer
selects it for HTTP tunnelling: no `http:` url reaches it. See the
[ADR](../../docs/adr/2026-11-08-uuav-http-in-the-helper.md).

### Linux and macOS: Nix

[`infra/packages/uuav.nix`](../../infra/packages/uuav.nix) builds FFmpeg
`n9.1` (with `uuav-ffmpeg-hls-https.patch`, which lets the HLS demuxer
name `https` urls while no https protocol is registered), libva on Linux
and VideoToolbox on macOS, then the helper with the compiler
`rust-toolchain.toml` names. From the repository root:

```bash
nix build .#uuav-dist                                # result/: the runtime set
nix build .#uuav-ffmpeg -o library/uuav/.third_party/ffmpeg   # the prefix for cargo
nix build .#uuav-checks                              # fmt, clippy -D warnings, tests
```

The first build compiles FFmpeg (a few minutes); every later one is a store
hit until an input changes. With the prefix linked, `build.sh` and plain
`cargo` commands in this directory work as on any machine: the helper
links against the Nix FFmpeg and `dist/<target>/` is assembled from it
(`macos-arm64`, `linux-x86_64`). `cargo build -p uuav-client --example
smoke` and the tests need nothing else. On Linux `patchelf` must be on
`PATH` for `build.sh` (`nix shell nixpkgs#patchelf`).

Everything shipped carries `$ORIGIN` (Linux) or `@loader_path` (macOS)
first in its runtime search path, so the set resolves from the helper's
directory. The Linux set still resolves glibc, zlib and libdrm from the Nix
store it was built in; the explorer packaging step that relinks them against
the distribution comes with the Explorer integration. libva is built and
shipped so the package does not depend on the distribution's; the hardware
driver (`iHD`, `i965`, `radeonsi`, ...) is the distribution's, dlopened from
its DRI directory. On a machine without a usable driver (CI runners,
containers) the core logs a warning and decodes in software. The macOS set
links system libraries and frameworks only: nixpkgs links Apple's libiconv
from the store, so `uuav.nix` points every binary back at
`/usr/lib/libiconv.2.dylib`, re-signs it and fails on any store reference
left. macOS ships Apple Silicon only; ad-hoc code signing is mandatory there
and `build.sh` does it.

### Windows (x86_64, mingw)

Prerequisites: MSYS2 with `mingw-w64-x86_64-gcc` on `PATH` (the linker is
`x86_64-w64-mingw32-gcc`; GNU ld is used because it can be told not to stamp
the PE header, which is what makes two builds byte-identical),
`rustup target add x86_64-pc-windows-gnu` (done by `rust-toolchain.toml`),
LLVM (`winget install LLVM.LLVM`: libclang serves bindgen) and Python 3
(`python`; `python3` is the Store stub on a stock Windows). bindgen's
libclang does not always find clang's builtin headers on Windows
(`mm_malloc.h` missing from mingw's `malloc.h`); `build.sh` and the
workflow export `BINDGEN_EXTRA_CLANG_ARGS` from
`tooling/uuav/bindgen-clang-args.sh`, do the same before a bare `cargo`
command. The same arguments predefine the guards of clang's AMX headers,
which `winnt.h` pulls in through `immintrin.h` and whose tile struct
bindgen cannot express; the Nix cross build passes the same defines.

```bash
bash ../../tooling/uuav/fetch-ffmpeg-windows.sh   # the hash-pinned BtbN LGPL shared build
bash build.sh                                     # dist/windows-x86_64
```

The BtbN build is the prefix for the native cargo path (headers, import
libraries, the full DLL set); `build.sh` stages the five DLLs the helper
imports (`avcodec`, `avformat`, `avutil`, `swresample`, `swscale`). The pin
is [`tooling/uuav/ffmpeg-windows.json`](../../tooling/uuav/ffmpeg-windows.json):
a month-end `autobuild` release (the only ones BtbN keeps), its asset and
sha256. The shipped set is not that build: on Linux, and on Windows inside
a WSL2 distribution with Nix, `nix build .#uuav-dist-windows` cross-compiles
FFmpeg with the same component lists as the other platforms (D3D11VA for
hardware decode) and the helper with mingw-w64; a `result-*` copied to the
Windows side is the set.

## Runtime deployment

Everything ships in one directory, next to the executable that links
`uuav-client` - that is where the client looks for the helper and where the
helper's libraries resolve from:

```
macos-arm64/                   windows-x86_64/            linux-x86_64/
  uuav-helper                    uuav-helper.exe            uuav-helper
  libavcodec.63.dylib            avcodec-63.dll             libavcodec.so.63
  libavformat.63.dylib           avformat-63.dll            libavformat.so.63
  libavutil.61.dylib             avutil-61.dll              libavutil.so.61
  libswresample.7.dylib          swresample-7.dll           libswresample.so.7
  libswscale.10.dylib            swscale-10.dll             libswscale.so.10
  LICENSE-ffmpeg.txt             LICENSE-ffmpeg.txt         libva.so.2
                                                            libva-drm.so.2
                                                            LICENSE-*.txt
```

`tooling/uuav/stage-dist.py <set|host> <dir>` copies a set (a `nix build`
result, or `dist/<host target>/` with `host`) next to a binary (a packaged
app, a test binary, the smoke example) and refuses an incomplete one. The
FFmpeg majors (avcodec **63**, avformat **63**, avutil **61**, swresample
**7**, swscale **10**) are those of the 9.0 and 9.1 releases and must match
what the helper linked; keep the FFmpeg commit in `infra/packages/uuav.nix`, the
Windows asset and `ffmpeg-sys-next = "9.1.1"` in `Cargo.toml` in lockstep.
If a library is missing on a user machine the helper dies at load - watch
for the "uuav helper terminated" error with a loader exit code.

## CI

[`uuav.yml`](../../.github/workflows/uuav.yml) runs on every pull request
that touches this tree, `tooling/uuav/`, `infra/packages/uuav.nix` or the
flake, and on `main`:

- **Linux and macOS** restore the Nix store snapshot
  (`nix-community/cache-nix-action`, saved from `main` runs, keyed on
  `flake.nix`, `flake.lock`, the package file and patch, `Cargo.lock` and
  the toolchain), build `uuav-dist`, `uuav-smoke` and `uuav-checks` (fmt, clippy with
  `-D warnings`, the workspace tests), stage the set and upload it. Linux
  also runs the headless smoke in software decode and cross-builds the
  Windows set. A cache hit makes the whole job a store restore plus the
  copy; a miss rebuilds exactly what changed.
- **Windows** checks the crates on a Windows runner (the fetch script,
  MSYS2's mingw gcc, fmt, clippy, the tests with the DLLs on `PATH`),
  downloads the Linux leg's `uuav-windows-x86_64` set, builds the smoke
  harness natively and runs it against that set in software decode. The
  shipped Windows set comes from the Nix build only.

`tooling/tests/test_uuav_workflow.py` pins the workflow's shape (the cache
steps and key, the installables, the smoke after the roots, the Windows pin
format) and `test_uuav_stage_dist.py` the staging tool. Nothing built is
committed: the pins are `flake.lock`, the FFmpeg commit, hash and component
lists in `infra/packages/uuav.nix`, nixpkgs' libva, the workspace
`Cargo.lock` and, for the native Windows path, the BtbN asset digest.
Bumping any of them is an ordinary pull request whose CI builds the
result.

FFmpeg ships its security fixes as releases, so the pin follows them:
`python3 tooling/uuav/ffmpeg-update.py` compares the pin with the highest
FFmpeg release tag. For a newer release it rewrites the commit, the hash
and the version in `infra/packages/uuav.nix` and the documents, and checks
that the HLS patch applies. A patch that no longer applies, a new
`ffmpeg-sys-next` version or a new Windows asset are the work of a person
on that pull request.

An FFmpeg bump also refreshes `infra/packages/uuav-ffmpeg-hls-https.patch`,
the one change to FFmpeg's source. In an FFmpeg checkout at the new commit:

```bash
git apply --3way <repository>/infra/packages/uuav-ffmpeg-hls-https.patch
# resolve libavformat/hls.c if open_url() changed, then
git diff -- libavformat/hls.c > <repository>/infra/packages/uuav-ffmpeg-hls-https.patch
```

The patch touches `open_url()` only: every `avio_find_protocol_name` call
there goes through `uuav_protocol_name`. `http_persistent=0`
(`src/playback/input.rs`) is an option of the HLS demuxer, not a patch, and
needs no refresh. No unit test opens an `https` playlist, so after a bump
run the smoke with an `https` HLS url: without the patch the demuxer refuses
every `https` segment as invalid data.

## For the host

What the Explorer integration (a later change) relies on:

- Link `uuav-client` as a path dependency and call the `uuav_*` functions;
  `uuav_init` once with a probe texture from the render device, players
  per scene entity. Callbacks fire on the client's IO and recovery threads,
  never on the caller's.
- Call `uuav_get_render_callback()(player_id)` once per frame on the
  render thread, then `uuav_player_get_video_texture` for the planes; on
  Windows the client copies on its own D3D11 device's immediate context, so
  that call must stay on one thread.
- Run an audio output and pull `uuav_player_read_audio` from its callback
  at the sample rate and channel count passed to `uuav_init`.
- Ship the runtime set next to the executable (`stage-dist.py` on a
  `nix build .#uuav-dist` result or `dist/<target>/`), including the license
  texts.
