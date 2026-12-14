# Developing Clipdat

## Stack

**Rust + GPUI** (Zed's GPU UI framework). It renders through DirectX 11 / DirectComposition on Windows, so there's no WebView or browser runtime. Text inputs come from `gpui-component`.

| Piece | How |
|---|---|
| Video | mpv (sidecar) renders into a **child window** of the GPUI window (`--wid`), controlled over its JSON IPC pipe |
| UI over video | GPUI's DirectComposition target is *topmost*, so its transparent UI is composited **above** mpv's child window. The child window is disabled for input, so every click goes to GPUI |
| Processing | FFmpeg 9.1 / ffprobe sidecars, with progress from `-progress pipe:1`, on a tokio runtime |
| One FFmpeg | mpv is built from source against the **same shared FFmpeg DLLs** that ffmpeg/ffprobe use, so FFmpeg ships once |
| Font / icons | Inter Regular (embedded) with tabular digits. Its hinting is stripped: with it, text below 14 px looks squeezed. A custom two-tone SVG icon set. Sizes in the UI code go through `px` and `tx` in `src/ui/theme.rs`, which scale them |
| Brand | `assets/brand/logo.svg` is the source for `assets/icon.ico` (`scripts/make-icon.ps1`) and the in-app `logo` icon (copy the paths to `src/ui/icons.rs` by hand) |

Measured during 1440p144 playback (release build): the UI process uses about 85 MB, at about 3% of one core while playing and 0.3% while paused. mpv adds about 245 MB for the 1440p decode buffers.

The plan and design notes are in `docs/PLAN.md`.

## Layout

```
src/
  main.rs            app bootstrap, theme, window
  planner.rs         fit-to-size planner (resolution/fps/bitrate ladder)
  fmt.rs             time/size formatting
  backend/           mpv IPC, ffprobe/thumbnails, export jobs, GPU detection,
                     settings, single instance, Windows integration
  ui/                GPUI views: recordings, player, clip dock, clip options, settings
installer/clipdat.iss  Inno Setup script (per-user installer)
scripts/             fetch-deps, build-mpv, make-icon, package
```

## Build

Requirements:
- Rust with the MSVC toolchain
- Visual Studio Build Tools with the Windows 10/11 SDK. GPUI compiles its shaders with `fxc`.
- To build mpv: MSYS2 in `build\msys64` or `C:\msys64` (or pass `-Msys <path>`), with:

```sh
pacman -S git mingw-w64-ucrt-x86_64-{gcc,meson,ninja,pkgconf,libplacebo,libass,shaderc,spirv-cross,ffnvcodec-headers,zlib}
```

```powershell
pwsh scripts/fetch-deps.ps1     # shared FFmpeg (DLLs + ffmpeg/ffprobe) into bin/, its SDK into build/
pwsh scripts/build-mpv.ps1      # mpv 0.42 built against that same FFmpeg, + its support DLLs into bin/
cargo +stable-x86_64-pc-windows-msvc run --release -- "C:\path\to\recording.mkv"
pwsh scripts/package.ps1        # dist/Clipdat-Setup-<ver>.exe + dist/Clipdat-portable.zip
```

`package.ps1` uses an installed copy of Inno Setup 6 or 7. If there isn't one, it downloads Inno Setup into `build/inno` the first time. `.cargo/config.toml` links the C runtime statically, so users don't need the Visual C++ Redistributable.

To change the logo, edit `assets/brand/logo.svg`, then run `pwsh scripts/make-icon.ps1`. That regenerates `assets/icon.ico` and the PNGs.

## Upgrading GPUI

`vendor/gpui-pre-d3d11` is a copy of that crate with one change: `CreateTargetForHwnd(hwnd, true)` instead of `false`. It makes GPUI's DirectComposition target topmost. Without it the whole UI disappears behind mpv's child window as soon as a video is open, and no test notices. `build.rs` stops the build if the patched copy isn't used.

After a `gpui-kit` update: copy the new `gpui-pre-d3d11` from the cargo registry over `vendor/`, make the change again, and open a video to check that the controls show.

## Compression quality

Fit to size was tuned with VMAF on 1080p60 game recordings (Overwatch, Deadlock). What the measurements showed at 20 MB, and where that lives in the code:

| Finding | Where |
|---|---|
| Spatial AQ costs about 5 VMAF points at 5 Mbps. Off by default | `Adv::default` |
| A 2× peak bitrate lifts the worst 5% of frames by about 3 points | `Adv::default` |
| The best resolution depends on the footage: 720p beats 1080p once a clip needs about 1.9× the bits it gets (H.264). HEVC and AV1 hold 1080p up to about 4.8× | `planner::fit`, `planner::stretch` |
| A 4 s × 3 probe encode at QP 30 measures what a clip needs, in about a second | `export::complexity` |
| H.264 NVENC rounds its average bitrate down to whole KiB per frame (491 kbps steps at 60 fps). Two steps within one clip, switched on a keyframe, fill the budget | `export::plan_rates` |
| `-tune uhq` is worth about 5 points on HEVC and AV1. H.264 doesn't have it | `encoder_args` |
| Constant quality (`-cq`) ties with VBR at equal size, but needs 2–3 passes to hit it | not used |

Old against new defaults at 20 MB, H.264 (VMAF mean / mean of the worst 5%):

| Clip | 0.3.0 | 0.4.0 |
|---|---|---|
| Overwatch, hectic, 30 s | 58.9 / 33.9 | 73.0 / 51.5 |
| Overwatch, 30 s | 77.4 / 48.7 | 81.5 / 59.9 |
| Deadlock, 30 s | 83.3 / 70.7 | 88.9 / 77.3 |
| Deadlock, 30 s | 80.7 / 64.1 | 85.5 / 74.0 |
| Overwatch, 60 s | 48.6 / 23.8 | 58.2 / 40.9 |
| Deadlock, 60 s | 70.5 / 54.0 | 76.2 / 59.2 |
| Deadlock, 15 s | 91.0 / 82.1 | 96.4 / 86.3 |

`bench_export` (an ignored test) makes such exports from any recording through the real export path.

If a default changes, bump `VERSION` in `settings.rs` and extend `migrate`: every option is saved, so existing users keep the old default otherwise.

## Tests

The planner and formatting tests, plus **real NVENC exports** against any sample video:

```powershell
$env:CLIPDAT_BIN_DIR = "bin"; $env:CLIPDAT_SAMPLE = "C:\path\to\recording.mkv"
$env:CLIPDAT_SAMPLE_HDR = "C:\path\to\hdr.mp4"   # optional: tests tone mapping
cargo test -- --test-threads=1
```

The sample has to be 1440p with at least two audio tracks, 30 s or longer, with keyframes 10 s apart and no B-frames. `CLIPDAT_DATA_DIR` moves settings and caches elsewhere, so a test run of the app leaves the real ones alone.

`every_advanced_option_is_accepted` runs every choice in the Advanced panel through the bundled ffmpeg. Run it after updating FFmpeg, because major versions drop NVENC options and filters.

## Updates

The app asks GitHub for the latest release once a day (`src/backend/update.rs`). To be offered, a release needs a tag like `v1.2.3` that matches `Cargo.toml`, and `Clipdat-Setup-1.2.3.exe` as `scripts/package.ps1` names it. GitHub adds the checksum by itself; without one the update is refused. Drafts and pre-releases are ignored. Dev builds read `CLIPDAT_UPDATE_URL`, to try an update from another server.

## Known gaps

- Lossless cuts from sources with B-frames come out about two frames long.
- Lossless cuts are frame-exact through an MP4 edit list: the frames from the previous keyframe are kept but hidden. Players that ignore edit lists show them. In a merged lossless export, every segment after the first starts on its previous keyframe, because an edit list only works at the head of a file. Smart cut (re-encoding just the first GOP) isn't implemented.
- Export uses NVENC only. AMD (AMF) and Intel (QSV) encoders are detected but not used yet.
- The bundled FFmpeg needs NVENC API 13.1, so NVIDIA driver 610 or newer. That rules out the GTX 10-series, whose last driver branch is 580.
- The installer and exe aren't code-signed, so SmartScreen warns about them.
- Panels over the video are tinted glass, not blurred. GPUI can't blur mpv's separate video surface.
- Controls hide when idle, but the mouse cursor itself doesn't.
