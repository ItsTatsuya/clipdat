<p align="center">
  <img src="assets/brand/logo-256.png" width="112" alt="Clipdat logo">
</p>

<h1 align="center">Clipdat</h1>

<p align="center">
  <b>Clip it. Fit it. Paste it.</b><br>
  A fast, native video player for Windows that doubles as a clipper for your gaming recordings.
</p>

<p align="center">
  <a href="../../releases/latest"><b>Download for Windows</b></a> ·
  <a href="#features">Features</a> ·
  <a href="#keyboard-shortcuts">Shortcuts</a> ·
  <a href="#faq">FAQ</a>
</p>

<p align="center">
  <img src="docs/screenshots/clip.png" alt="Clipdat in clip mode: the video, the timeline with a waveform per audio track, and the size buttons" width="860">
</p>

---

You just hit the best play of your night. Open the recording in Clipdat, press **C**, drag the handles around the moment and press **Ctrl+E**. A few seconds later the clip is saved at the size you picked and already on your clipboard. Press **Ctrl+V** in any chat and it's posted.

There are no upload sites, no re-encoding guesswork, and no 400 MB files to trim by hand.

## Features

### A player you'll actually keep as your default
- Plays practically anything (MKV, MP4, MOV, WebM, TS, AVI and more) with **hardware decoding**, smooth even at 1440p 144 fps.
- A clean, borderless window with a floating controller that gets out of the way.
- Opens on your **recordings**, with a filter for each game and a button that clips the last 15 s, 30 s or 1 min of the newest one.
- Thumbnail previews when you hover the seek bar, and frame-by-frame stepping.
- Light on your PC: the interface uses about 100 MB of memory and almost no CPU while you watch.

<p align="center">
  <img src="docs/screenshots/recordings.png" alt="The recordings page" width="420">
  <img src="docs/screenshots/player.png" alt="The player" width="420">
</p>

### Clipping in the same window
- Press **C** to slide in the timeline: a thumbnail strip with start and end handles you can grab. Scroll to zoom in on it.
- **Keep last 15 s / 30 s / 1 min** buttons for instant replays, where the good part is at the end.
- **A waveform for every audio track.** Tick the ones that go into the clip: the full mix, just the game, game + mic… each with its own volume. You hear the result while you edit, and Clipdat remembers it per recorder.
- **16:9, 1:1 or 9:16** with one click, shown on the video.
- **HUD layouts** for upright and square clips: the gameplay fills the clip, or fits in it over a blurred copy of itself or a color, with the kill feed, scoreboard, minimap or facecam cut out of the recording and placed on top. Every piece can have rounded corners, a border, a shadow and see-through. A piece the game draws at an angle can be turned and slanted to match and comes out straight; a round or odd-shaped one can be traced round (point by point or freehand) so only it shows; and any piece can be turned or slanted on the clip. Add **text** too: a title or your name, in a choice of fonts, bold or italic, with an outline, a shadow and a box behind it in any color (pick it, or type a hex code). The editor snaps pieces to the clip's edges and middle and to each other, with guide lines, and has a **grid**, **Ctrl+Z** / **Ctrl+Y**, **Shift**-drag to move straight or keep a cut-out's shape, **Alt**-drag to size around the middle and **Ctrl**-drag to place freely; pieces snap clear of TikTok's and Shorts' buttons. A slider picks which moment of the recording the editor shows, and the player plays the clip through the layout, live, as it will be exported. Layouts work in the recording's own shape too (**Original**), e.g. for a facecam on a 16:9 clip. Make a layout once per game, or start from one made for Valorant, CS2, Fortnite, Apex, Overwatch 2, Call of Duty, League or Rocket League, and pick it from **HUD** next to the shape buttons; Clipdat uses it again for every recording of that game. It fits every recording of the same shape, at any resolution. Layouts can be exported to a file and imported, or copied and pasted, to share them.
- **Multiple parts** per video. Export them joined into one clip, or as separate files. They never overlap, and **Ctrl+Z** / **Ctrl+Y** take changes to them back and forth.
- Mark the start and end with **A** / **D** while the video plays, right next to **C**, and nudge frame by frame with **Z** and **X**: clipping needs one hand.
- **Speed** from 0.25× to 4× (**[** / **]**): slow motion or sped up, with the sound kept at its pitch.

### Exports that fit
| Pick | What you get |
|---|---|
| **10, 20, 50 or 500 MB**, or your own size | Clipdat **looks at your footage** first: a hectic fight gets the resolution that keeps it clean, a calm scene stays in 1080p. Then it encodes up to the limit and **checks the result**. You never get a file that's too big. |
| **Best quality** | As good as you set it, at whatever size that takes. |
| **Original quality** | Cuts without re-encoding, nearly instantly, with zero quality loss. |

- The resolution and the quality to expect are shown **before you export**.
- **NVIDIA NVENC** H.264, HEVC and AV1. Decoding, scaling and encoding all happen on the GPU, many times faster than real time.
- **After export** the file is copied to your clipboard, ready to paste into a chat.
- **Options** (**E**) has the format, resolution, frame rate, track volumes and file name. **More options** is for power users:
  - **Encoding:** rate control, encoder presets, adaptive quantization, B-frames, keyframe interval, 10-bit
  - **Picture:** 4:3 and 21:9 crops, HDR→SDR tone mapping
  - **Audio:** codec and bitrate, loudness normalization
  - **Workflow:** saved presets, and a live preview of the exact FFmpeg command

### Set up the way you like it
Choose how every new clip starts (length, size, shape, format), how files are named (`{name}`, `{game}`, `{date}`…), where they go, how far the arrow keys skip, and more. Press **Ctrl+,** for the settings.

## Install

1. Download **`Clipdat-Setup-x.y.z.exe`** from the [latest release](../../releases/latest).
2. Run it. It installs just for you: no admin rights needed, nothing else to install.
3. On the last page, tick **Make Clipdat my default video player** if you want videos to open in it.

**Updates** come in the app: Clipdat asks GitHub once a day whether there's a new version, and shows a button at the top when there is. Click it to download, click again to restart into the new version. The download is checked before it runs. You can turn this off in Settings. (From 0.4.0 or older, run the new setup once.) To uninstall, go to **Settings → Apps → Clipdat**.

There's also a **portable zip** if you'd rather not install anything. Extract it anywhere and run `clipdat.exe`. It tells you about new versions, but you replace the folder yourself.

**Clipdat Nightly** is for trying new things early. It's a test build, so expect bugs. Find the newest one marked *Pre-release* under [all releases](../../releases) and run its `Clipdat-Nightly-Setup-….exe`. It installs next to Clipdat as an app of its own (purple icon), starts with a copy of your settings, and then keeps its own. It updates itself to newer nightlies only, and Clipdat never becomes a nightly. Uninstall it whenever you like; Clipdat isn't affected.

> **"Windows protected your PC"?** Clipdat isn't code-signed yet, so SmartScreen doesn't recognize it. Click **More info → Run anyway**.

### Requirements
- Windows 10 (1809 or newer) or Windows 11, 64-bit
- An **NVIDIA GeForce GTX 16-series or newer** with **driver 610 or newer** to export. AV1 export needs an RTX 40-series or newer. GTX 10-series cards can't export, because their drivers stop at 580. Playback works on any GPU.

## Keyboard shortcuts

| Key | Action | | Key | Action |
|---|---|---|---|---|
| `Space` | Play / pause | | `C` | Clip mode |
| `←` `→` | Skip 5 s (`Shift`: 1 s) | | `A` / `D` | Set clip start / end, `Shift` to go there |
| `Z` `X` | Previous / next frame (also `,` `.`) | | `N` | Add a part |
| `[` `]` `\` | Slower / faster / normal speed | | `R` | Loop the part (also `L`) |
| `Home` `End` | Start / end of the video | | `Del` | Delete part |
| `↑` `↓` | Volume | | `E` | Options |
| `M` | Mute | | `Ctrl+E` | Export |
| `F` | Fullscreen (or double-click) | | `+` `-` `0` | Zoom the timeline / show all |
| `Ctrl+O` | Open file | | `Ctrl+,` | Settings |
| `I` | Details of the video | | `Ctrl+Z` / `Ctrl+Y` | Undo / redo changes to the parts |
| | | | `Esc` | Cancel a drag, close, go back |

You can also drop a file onto the window, drag the video to move the window, and scroll over the video to change the volume.

## FAQ

**Which format should I pick?**
**H.264**, the default. It plays inline everywhere: desktop, browser and mobile. HEVC and AV1 are clearly sharper at the same size, but take about twice as long to export, and not every Discord client plays them inline.

**Are "Original quality" clips cut on the exact frame?**
Yes. The few frames before your start point that can't be removed without re-encoding are hidden, and players skip them. If you join several parts, each later part starts on the keyframe before its start point. The timeline shows how far that is.

**My clip is long. Will it still fit in 20 MB?**
Clipdat lowers the resolution and frame rate step by step (1080p60 → 720p60 → 540p60…) to keep the clip watchable. The resolution and the quality to expect are shown next to the size buttons. If even the lowest step wouldn't fit, it tells you before you export, so you can shorten the clip or raise the limit.

**Does it support AMD or Intel GPUs?**
They work for playback today. Exporting with AMD and Intel encoders is planned.

**Where do my clips go?**
By default, `Videos\Clips`. You can change that in Settings.

## Building from source

See [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md). Clipdat is written in Rust with [GPUI](https://www.gpui.rs/), plays video with [mpv](https://mpv.io) and encodes with [FFmpeg](https://ffmpeg.org).

## Credits

Clipdat ships these open-source components:
- **[mpv](https://mpv.io) 0.42** (GPLv2+), built from the [official source](https://github.com/mpv-player/mpv/tree/v0.42.0) by `scripts/build-mpv.ps1`
- **[FFmpeg](https://ffmpeg.org) 9.1**: an LGPL shared build by [BtbN](https://github.com/BtbN/FFmpeg-Builds)
- **[Inter](https://rsms.me/inter/)** typeface (SIL Open Font License)

## License

Clipdat is released under the [MIT License](LICENSE). The bundled mpv and FFmpeg binaries keep their own licenses, listed above.
