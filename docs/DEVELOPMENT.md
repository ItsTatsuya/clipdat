# Developing Clipdat

## Stack

**Rust + GPUI** (Zed's GPU UI framework). It renders through DirectX 11 / DirectComposition on Windows, so there's no WebView or browser runtime. Text inputs come from `gpui-component`.

| Piece | How |
|---|---|
| Video | mpv (sidecar) renders into a **child window** of the GPUI window (`--wid`), controlled over its JSON IPC pipe. That window has its own thread and exists before GPUI starts (`video_host` in `util.rs`), so a file given at launch loads while the interface is still starting |
| UI over video | GPUI's DirectComposition target is *topmost*, so its transparent UI is composited **above** mpv's child window. The child window is disabled for input, so every click goes to GPUI |
| Processing | FFmpeg 9.1 / ffprobe sidecars, with progress from `-progress pipe:1`, on a tokio runtime |
| One FFmpeg | mpv is built from source against the **same shared FFmpeg DLLs** that ffmpeg/ffprobe use, so FFmpeg ships once |
| Font / icons | Inter Regular (embedded) with tabular digits. Its hinting is stripped: with it, text below 14 px looks squeezed. A custom two-tone SVG icon set. Sizes in the UI code go through `px` and `tx` in `src/ui/theme.rs`, which scale them |
| Brand | `assets/brand/logo.svg` is the source for `assets/icon.ico` (`scripts/make-icon.ps1`) and the in-app `logo` icon (copy the paths to `src/ui/icons.rs` by hand) |

Measured on a 144 Hz display with 1440p recordings (release build): the UI process uses about 100 MB. It takes 0.03% of one core while nothing happens, 0.3% during playback with the controls hidden, 1% with them shown and 4% in clip mode. mpv adds about 5.6% of a core and 200 MB, most of it for decoding.

The plan and design notes are in `docs/PLAN.md`.

## Layout

```
src/
  main.rs            app bootstrap, theme, window
  planner.rs         fit-to-size planner (resolution/fps/bitrate ladder)
  fmt.rs             time/size formatting
  channel.rs         stable or nightly: version and every name that differs
  backend/           mpv IPC, ffprobe/thumbnails, export jobs, GPU detection,
                     settings, single instance, Windows integration
  ui/                GPUI views: recordings, player, clip dock, clip options, settings
installer/clipdat.iss  Inno Setup script (per-user installer)
scripts/             fetch-deps, build-mpv, make-icon, package, release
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

To change the logo, edit `assets/brand/logo.svg`, then run `pwsh scripts/make-icon.ps1`. That regenerates `assets/icon.ico` and the PNGs. `-Nightly` makes the purple `assets/icon-nightly.ico` from the same logo.

## Upgrading GPUI

GPUI comes through `gpui-kit` 1.0, which uses the crates `gpui`, `gpui_platform_windows` and `gpui_renderer_d3d11` (0.3.0). Three of them are copies with changes, in `vendor/`.

`vendor/gpui_renderer_d3d11` has one change: `CreateTargetForHwnd(hwnd, true)` instead of `false`. It makes GPUI's DirectComposition target topmost. Without it the whole UI disappears behind mpv's child window as soon as a video is open, and no test notices.

`vendor/gpui_platform_windows` draws on demand. The original invalidates every window on every refresh of the display, 144 times a second with nothing to show. The vsync thread now sleeps until something asks for a frame:

- `src/demand.rs` (new): who is awake and for how long. It still looks around once a second.
- `platform.rs`: the vsync thread waits there, and draws the first frame after a sleep at once.
- `window.rs`: implements `frame_waker` and `schedule_frame`, which GPUI already calls.
- `events.rs`: messages that change how the window looks or where it is wake it too. Also `sync_mouse_for_hit_test`: `WM_NCHITTEST` arrives before the mouse move that would tell GPUI where the mouse is, so min/max/close were hit-tested for the old position.

`vendor/gpui` (without its examples) has one change in `window.rs`: `reuse_paint` also brings along the window-control areas (min/max/close and the drag strip) of a cached view. Without it they're gone for every frame that only redraws `Live`, which is most frames during playback, and clicks on the window's buttons do nothing.

Every change is marked `Clipdat`. `build.rs` stops the build if a patched copy isn't used. After a `gpui-kit` update: copy the new crates from the cargo registry over `vendor/` (diff the old copy against the crate it came from to get the changes), make the changes again, open a video to check that the controls show, check that the process uses no CPU while the start screen is left alone, and click minimize and maximize while a video plays.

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
| The measured need doesn't settle the resolution near the threshold: at about the same need, a Deadlock clip looked 4 points better at 1080p and an Overwatch clip 5 points better at 720p. When the neighbouring resolution is close, both are encoded on the probe stretches (p4, quarter-res multipass, which ranks them the same as p7) and scored with VMAF. Takes a few seconds, all trials at once | `planner::rival`, `export::best_rung` |
| Rechecked (Dec 2026, RTX 4060 Ti, 10 MB): GOP 10–20 s, lookahead 32, 3× peak, 3 B-frames and 10-bit HEVC/AV1 all land within ±0.2 VMAF of the defaults. Turning temporal AQ off costs 1.7, spatial AQ costs 2.8 | `Adv::default` |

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

Deadlock, 30 s at 10 MB, H.264, through the app: 53.8 with the measured guess (720p), 64.6 after `best_rung` (1080p).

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

## Stable and nightly

| | Stable | Nightly |
|---|---|---|
| For | everyone | people who install it on purpose |
| Version | `1.2.3`, from `Cargo.toml` | `1.2.4-nightly.202612191430`: the version being worked on and the time (UTC) |
| On GitHub | the latest release | a pre-release |
| Updates to | newer stable versions | newer nightlies |
| App | Clipdat, `clipdat.exe` | Clipdat Nightly, `clipdat-nightly.exe` |

They are two apps that install side by side. Settings, caches, the single-instance pipe, file types and the installer's id are all separate, so a broken nightly can't harm an installed Clipdat. On its first start the nightly copies Clipdat's settings, without changing them.

The names are in `src/channel.rs` and `installer/clipdat.iss`, and a test compares the two. **Never change the stable names:** every installed copy finds its updates and its settings by them. `build.rs` takes the channel from `CLIPDAT_CHANNEL` and `CLIPDAT_VERSION`, which `package.ps1` sets. A plain `cargo build` is stable.

## Releasing

Commit and push first. A release is always made from what is on GitHub.

```powershell
pwsh scripts/release.ps1 nightly                    # notes: the commits since the last release
pwsh scripts/release.ps1 stable -Notes notes.md     # from main, with a new version in Cargo.toml
pwsh scripts/release.ps1 nightly -DryRun            # everything except publishing, also with uncommitted changes
```

The script runs the tests, builds, starts the app once and asks before it publishes. The files go into a draft first, and their checksums are compared. At the end it checks what `/releases/latest` offers. If a nightly shows up there, it's taken back. Close Clipdat Nightly (or Clipdat, for a stable release) before you start.

A good order: publish a nightly, use it for a few days, then raise the version in `Cargo.toml` and release stable from the same code.

**If a release turns out to be bad**, stop offering it, then release a fix with a higher version. Nobody who has the bad one gets an older version back, because the app never goes down in version.

```powershell
gh release edit v1.2.3 --draft      # works for both channels; stable copies are offered the release before it again
```

Saved settings have to stay readable in both directions, because someone may go back to an older installer by hand. Add fields with a default, and don't give an old field a new meaning.

## Updates

The app asks GitHub once a day (`src/backend/update.rs`). Stable asks for the latest release, which is never a draft or a pre-release, and only takes a tag like `v1.2.3` with `Clipdat-Setup-1.2.3.exe`. Nightly reads the list of releases and takes the newest `v1.2.4-nightly.…` with its `Clipdat-Nightly-Setup-….exe`. GitHub adds the checksum by itself; without one the update is refused. Dev builds read `CLIPDAT_UPDATE_URL`, to try an update from another server.

## Opening fast

- mpv compiles its shaders once and keeps them in `<cache>/shaders`. The first video after an install or a cleared cache takes longer.
- ffprobe's answer is kept in `<cache>/posters/<key>/info.json`, so a recording listed on the start screen opens without waiting for it.
- Nothing is behind the video: where mpv hasn't drawn, the desktop shows through. The start screen therefore stays up until mpv reports its first picture (350 ms at most), and `video_inset` / `place_video` keep the video's window from shrinking before the interface is drawn around it.
- The timeline's thumbnails and waveforms are made by two ffmpeg runs, and shown while they're being made (`media::strip`). Don't merge them into one run: that reads the whole file, where each alone skips what it doesn't need in an MP4. On a 1.7 GB recording that was 1677 MB instead of 59 MB and 253 MB, and took 3 to 25 s, depending on the disk. An MKV is always read whole.
- While the mouse rests on a recording, `prime` (`app.rs`) already loads it: hidden, muted and repeating its first 0.2 s, for at most 6 s. Being paused would not be enough. An idle graphics card only wakes up once a video plays, and that stalls the screen for 0.1 to 0.2 s.

## Drawing little

GPUI draws a whole view again when anything in it changes, so the aim is to change little and rarely.

- `Clipdat`, the interface, is cached. What moves with the video or the mouse (clock, playhead, previews) is in `src/ui/live.rs`, a view on top of it. Use `notify_live` for those and `cx.notify` for the rest. While a menu, the settings or an animation is in the way, `sync_layered` hands them back to `Clipdat`.
- `clock` (`app.rs`) decides whether a new time can be seen at all. While the controls are hidden, mpv only reports whole seconds and `catch_up` works out the rest.
- There is no ticking. `arm_tick` sets one timer for whatever ends by itself next: a message, the controls, a download's progress. Something new that disappears after a time has to be added there.
- Cards outside the window aren't built (`home.rs`), and their stills are scaled down to what is shown (`still.rs`).
- Many small shapes that don't overlap belong in one `window.paint_layer`, or GPUI compares each with all others.
- A progress report moves an export's bar by a pixel or less, so `job_cards` only animates real jumps. An animation that is restarted by every report would draw the whole interface for as long as the export runs.

## Layout filters

mpv runs a layout's filter graph live, so it has to keep up with the video. Whatever is the same in every frame (corner masks, traced outlines, shadows) is made once, as a source of a single picture (`color=…:r=1:d=1`, or `trim=end_frame=1` on the first frame). `alphamerge` and `overlay` keep the last picture they got. Never let such a source run on, not even at one frame a second: after a seek to 10:00, mpv would first make 600 of them.

`fps` comes first in an export's filters, so frames that are dropped anyway aren't filtered.

Builds with debug assertions log every redraw to the file in `CLIPDAT_PROF`: when (ms), how long building it took (µs), and `w` for the window or `l` for the live layer.

Animations go through `src/ui/anim.rs`. They are off when Windows' "Animation effects" setting is off.

## Known gaps

- The dock shows the resolution the measurement suggests. When the export's own trial picks the other one, the job card shows what was made.
- Lossless cuts from sources with B-frames come out about two frames long.
- Lossless cuts are frame-exact through an MP4 edit list: the frames from the previous keyframe are kept but hidden. Players that ignore edit lists show them. In a merged lossless export, every segment after the first starts on its previous keyframe, because an edit list only works at the head of a file. Smart cut (re-encoding just the first GOP) isn't implemented.
- Export uses NVENC only. AMD (AMF) and Intel (QSV) encoders are detected but not used yet.
- The bundled FFmpeg needs NVENC API 13.1, so NVIDIA driver 610 or newer. That rules out the GTX 10-series, whose last driver branch is 580.
- The installer and exe aren't code-signed, so SmartScreen warns about them.
- Panels over the video are tinted glass, not blurred. GPUI can't blur mpv's separate video surface.
- Controls hide when idle, but the mouse cursor itself doesn't.
