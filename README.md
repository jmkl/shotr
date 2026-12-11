# shotr

A lightweight Windows screenshot tool: press **PrintScreen**, drag to select a
region, and it is copied to the clipboard and saved as WebP. Hold **Shift**
while releasing the mouse to open the annotation editor instead.

## Features

- **Global hotkeys** (event-driven, no polling): PrintScreen for a screenshot,
  Shift+PrintScreen to record; both configurable.
- **Frozen full-desktop capture** with a dimmed selection overlay; works across
  multiple monitors.
- **Clipboard copy** as a native `CF_DIB` (paste into any app).
- **WebP export** (quality 90) saved to `Pictures\Screenshots`.
- **Annotation editor** (opened with Shift):
  - Tools: Pen, Rectangle, Filled rectangle (redaction), Arrow, Text.
  - 7 colors including white, 3 stroke widths.
  - Undo / Redo, smooth stabilized pen strokes.
  - Live preview, then a single render on **Done**.
- **Screen recording** to MP4, animated WebP or GIF (see below).
- **Notification** after each screenshot or recording; click it to open the file.
- **System tray** icon with recording commands and Quit.
- **Sound feedback** on capture completion (embedded `assets/sound.mp3`).
- **Per-user install** via `install.nu` (no admin rights, starts at login).

## Requirements

- Windows 10/11.
- Rust stable (MSVC toolchain).
- (Optional) [Nushell](https://www.nushell.sh/) for `install.nu`.

## Build

```sh
cargo build --release
```

The binary is at `target\release\shotr.exe`.

## Run

```sh
target\release\shotr.exe
```

A tray icon appears. Press **PrintScreen**, drag a region, release.

- Normal release: copy + save.
- Release with **Shift** held: open the annotation editor.

In the editor: pick a tool/color/width, draw, then **OK** (or Enter) to finish
or **Cancel** (or Esc) to discard.

## Screen recording

Right-click the tray icon, pick **Record screen as MP4...**, **...as WebP...** or
**...as GIF...**, then drag a region, or press **Shift+PrintScreen** to use the configured format
(MP4 by default). Press it again to stop and save. A 3-second countdown starts (Esc or **Cancel** aborts).

- **Pause** / **Play**: pause and resume; paused time is not in the output.
- **Stop**: save to `Pictures\Screenshots\Recording_*.mp4` (or `.webp`, `.gif`).
- **Cancel**: discard.

By default WebP is captured at up to 20 fps (lossless) and GIF at up to 10 fps
(256 colors per frame). The mouse cursor is included, audio is not. Recording stops and saves by
itself after 5 minutes. The control bar sits under the region, or above/inside it
when there is no room (hidden from the recording on Windows 10 2004+).

MP4 is H.264 without audio, encoded by Windows Media Foundation (Windows "N"
editions need the Media Feature Pack). It gives much smaller files than GIF and
suits long or busy recordings. Odd widths and heights lose one pixel, and sides
under 64 pixels are padded with black.

### Settings

`config.toml` sits next to `shotr.exe` and is created on first start. Recording
settings apply to the next recording; restart shotr after changing hotkeys.

```toml
[hotkeys]
screenshot = "PrintScreen"
record = "Shift+PrintScreen"  # e.g. "Ctrl+Alt+R" or "F9"

[record]
format = "mp4"  # for the record hotkey: "mp4", "webp" or "gif"

[mp4]
fps = 30       # 1 to 60
quality = 70   # 1 to 100; higher is sharper and larger

[webp]
fps = 20       # 1 to 60
quality = 100  # 1 to 100; 100 is lossless, lower is lossy (try 75 for video)

[gif]
fps = 10       # 1 to 50
quality = 100  # 1 to 100; lower means fewer colors per frame
```

## Install (autostart)

```nu
nu install.nu
```

Copies the built exe to `%LOCALAPPDATA%\Programs\shotr` and adds a per-user
Run entry so it starts at login. Use `nu install.nu --uninstall` to remove.

## Project layout

```
src/
  main.rs        entry point
  app.rs         lifecycle, message loop, finish pipeline
  capture.rs     virtual-desktop grab + crop
  selection.rs   selection overlay
  annotation.rs  annotation editor
  smooth.rs      stabilized pen strokes
  clipboard.rs   CF_DIB clipboard copy
  image.rs       pixel buffer + WebP encoding
  storage.rs     known-folder save path
  tray.rs        tray icon + menu
  config.rs      config.toml loading
  notify.rs      "saved" notification, opens the file on click
  record/        recording overlay (mod), capture threads (worker), encoders
  hotkey.rs      global hotkeys
```

## License

See repository.