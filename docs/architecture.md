# Architecture

## Overview

`th-linux-lcd` is a single binary that runs in these modes:

| Mode | Command | Role |
|------|---------|------|
| GUI | `th-linux-lcd` | Renders the UI, sends commands over Unix socket |
| Daemon | `th-linux-lcd --daemon` | Owns the USB device, streams frames, handles uploads |
| Tray | `th-linux-lcd --tray` | StatusNotifierItem icon: shows status, opens the GUI, quick actions |
| Updater | `th-linux-lcd --update` | Installs the newest version tagged on master, then exits |

Each mode is single-instance per user, enforced with a lock file in `$XDG_RUNTIME_DIR` (`th-lcd.lock`, `th-lcd-gui.lock`, `th-lcd-tray.lock`). A second GUI launch connects to `th-lcd-gui.sock`, asks the running window to come forward, and exits. The tray polls the daemon's `Status` every 2 s and never touches USB itself.

The GUI starts the daemon on startup if it is not reachable — via `systemctl --user start th-linux-lcd` when the service is installed, otherwise by spawning `th-linux-lcd --daemon`. Only one daemon can run per user: it holds an exclusive lock on `$XDG_RUNTIME_DIR/th-lcd.lock`.

---

## Process diagram

```
┌─────────────────────────────────────┐
│  GUI process (egui/eframe)          │
│                                     │
│  - renders all UI (immediate mode)  │
│  - polls daemon status every 2s     │
│  - sends commands over socket       │
│  - no USB access                    │
└──────────────┬──────────────────────┘
               │ Unix domain socket
               │ $XDG_RUNTIME_DIR/th-lcd.sock
               │ newline-delimited JSON
┌──────────────▼──────────────────────┐
│  Daemon process                     │
│                                     │
│  ┌─────────────────┐                │
│  │  Socket thread  │  one thread    │
│  │  per connection │  per client    │
│  └────────┬────────┘                │
│           │ sync_channel (cap 32)   │
│  ┌────────▼────────┐                │
│  │   USB thread    │  single thread │
│  │                 │  owns handle   │
│  │  - streams GIF  │                │
│  │  - uploads      │                │
│  │  - reconnects   │                │
│  └─────────────────┘                │
└─────────────────────────────────────┘
```

---

## IPC protocol

All messages are newline-delimited JSON. The GUI opens a fresh TCP-like connection for each command.

### Commands (GUI → daemon)

```json
{ "cmd": "Play",          "frames_dir": "/path/...", "fps": 15.0, "frame_count": 42, "id": "uuid" }
{ "cmd": "Stop" }
{ "cmd": "ScreenOn" }
{ "cmd": "ScreenOff" }
{ "cmd": "UploadStandby", "path": "/path/to/image.jpg" }
{ "cmd": "UploadBoot",    "path": "/path/to/anim.bootanim" }
{ "cmd": "SetOverlay",    "settings": { "enabled": true, "style": "RetroClock", "size": 1.0, "vertical": 0.78, "cpu_temp": true, "coolant": true, "gpu_temp": true, "cpu_load": true, "gpu_load": true, "ram": true } }
{ "cmd": "Status" }
```

### Responses (daemon → GUI)

```json
{ "type": "Ok" }
{ "type": "Err", "msg": "Device not found" }
{ "type": "Status", "streaming": true, "playing_id": "uuid", "device_found": true, "fps": 15.0 }
```

### Timeouts

| Command | GUI waits | Daemon waits for USB thread |
|---------|-----------|-----------------------------|
| Most commands | 10 s | 10 s |
| `UploadStandby` / `UploadBoot` | 210 s | 180 s (transfer + 30 s flash settle for boot) |

Requests are capped at 64 KiB per connection and 16 concurrent connections. Commands are queued with `try_send`; a full queue returns "busy" instead of blocking. An upload that cannot start within 10 s is cancelled rather than written to flash later.

### Validation

The daemon validates everything it receives before touching the device: ids must be UUIDs, fps is clamped to 1–30, `frame_count` to 1–600, frame files are size-limited, and upload files are size-checked before being read and then fully validated (`shared::validate_standby_jpeg`, `shared::validate_boot_container`). The socket lives in the per-user `$XDG_RUNTIME_DIR` (mode 0700) with mode 0600; there is no `/tmp` fallback.

---

## USB thread

The USB thread owns the device handle and runs an event loop:

1. If no device: try `usb::open()` every 2 s (errors are logged only when they change). While idle, check every 5 s that the device is still on the bus, and reopen it if it misses 3 status polls in a row. A libusb hotplug callback (on its own `hotplug` thread) wakes the loop immediately when the cooler is plugged in or unplugged, so both are noticed at once; polling remains the fallback. An active stream is kept across an unplug and resumes when the device returns.
2. Publish `DaemonStatus` when it changes.
3. Block on the command channel until the next frame is due, the flash-settle period ends, or the next reconnect attempt — whichever is first.
4. If streaming and a frame is due: `usb::send_frame()`; on error drop the handle and reconnect.

Every 2 s the thread samples host sensors and sends the `0x82` status poll to read coolant temperature (never during an upload or flash settle). The readings go into `DaemonStatus.metrics`.

When the stats overlay is on, each frame is sent with the stats drawn in. The overlay layer is rendered once per change of the displayed text; each frame is then decoded, blended and re-encoded the first time it is sent with that text, and cached until the text changes (about 6 % of one core at 12.5 fps).

After a boot upload commits, the thread enters a 30 s settle period: no frames, no screen commands, no new uploads; the upload reply is sent when it ends. The period also applies if a step after the commit fails, and the error is reported at its end. If the cooler is unplugged meanwhile, the upload is reported as failed at once.

On SIGINT/SIGTERM the thread finishes any upload and settle period, then exits; dropping the handle releases the interfaces and re-attaches the kernel driver. If the USB thread panics the process exits non-zero so systemd restarts it.

---

## GUI state

The GUI uses egui's immediate-mode paradigm. Key state:

```rust
struct App {
    lib:           Library,         // items and their renditions
    slot:          Slot,            // Live | Idle | Startup
    selected:      [Option<String>; 3], // selected item per slot
    bg_task:       Option<BgTask>,  // running import or upload (non-blocking channel)
    daemon_status: DaemonStatus,
    preview_texture: Option<TextureHandle>,
    thumb_cache:   HashMap<String, TextureHandle>,
    // ...
}
```

Imports (file picker + Pillow), preparing uploads at the current screen rotation, and the uploads themselves run on a background thread and post a `BgDone` result back via a `channel`; the UI thread never blocks on them. Quick commands (play, stop, screen, overlay) run in order on a second thread for the same reason. Uploads to flash ask for confirmation first. Removing an item deletes its files only once it can no longer be undone.

### The library

An item is one GIF or picture the user added, with a copy of the original in `sources/`. It has up to three *renditions*: the frames streamed live, the idle picture and the startup container. Adding an item makes the live one; the others are made the first time they are saved to the cooler, with the crop chosen when it was added.

`library.json` holds only the items. The renditions stay in `videos.json`, `standby.json` and `boot.json`, which the daemon and the tray read. A library from before `library.json` existed is converted when it is loaded: each entry becomes an item, and a GIF that was added as both an animation and a boot animation becomes one.

The built-in animations (`assets/animations/`, drawn by `generate.py` there) are added once; the file `defaults-added` keeps removed ones from coming back.

---

## Module map

| File | Responsibility |
|------|---------------|
| `src/main.rs` | Entry point — routes to `daemon::run()` or `gui::run()` |
| `src/daemon.rs` | Unix socket server, validation, USB thread (streaming, uploads, reconnect) |
| `src/gui.rs` | App state and actions, background tasks, single-instance guard |
| `src/gui/screens.rs` | What each screen looks like |
| `src/gui/theme.rs` | Colours, fonts and widgets |
| `src/library.rs` | The shared library: items, renditions, conversion of old libraries, built-in animations |
| `src/tray.rs` | System tray icon (`ksni`, D-Bus StatusNotifierItem) |
| `src/lib.rs` | Library crate shared by the app and the example |
| `src/usb.rs` | Low-level USB protocol: open, send_frame, set_screen, upload |
| `src/shared.rs` | IPC types, data model, atomic persistence, boot container build/validate, unit tests |
| `src/import.rs` | python3/Pillow import scripts (paths passed as argv) |
| `src/backup.rs` | Backup files: export the library and settings to a `.tar`, validate and restore one |
| `src/metrics.rs` | Host sensors: CPU temp (hwmon), CPU load (`/proc/stat`), RAM (`/proc/meminfo`), GPU (NVML or amdgpu sysfs) |
| `src/overlay.rs` | Stats overlay: aligned grid layout (inline, or label-over-value "dashboard" for Metal/Kawaii), four styles (Terminal, Retro amber CRT, Heavy-metal chrome, Kawaii bubble stickers) built from coverage masks, gradients, extrusion and outlines; fonts from `assets/fonts/` (OFL) and Hack; size and vertical position adjustable; blended onto frames and re-encoded as 4:4:4 JPEG |
| `examples/test_boot.rs` | Standalone upload tool for debugging the boot animation protocol |

---

## Data persistence

All state is stored in `~/.local/share/th-linux-lcd/`:

```
library.json     Vec<Item>       — the library: which renditions belong together
videos.json      Vec<Video>      — frames to stream
standby.json     Vec<StandbyImage>
boot.json        Vec<BootAnim>
autoplay.json    id of the video to resume when the daemon starts
on_device.json   ids of the standby image / boot animation last written by the app (the device has no read-back command)
overlay.json     stats overlay settings (owned by the daemon)
sources/<id>     copy of each item's original file
defaults-added   present once the built-in animations were added
frames/<id>/     f00001.jpg … fNNNNN.jpg  (extracted animation frames)
settings.json    global settings (screen rotation)
standby/<id>-rot<deg>.jpg                 (standby image rotated for the screen, made on upload)
standby/<id>.jpg                          (converted standby images)
boot/<id>.bootanim                        (Update_Boot_GIF container)
boot/<id>.gif                             (copy of the source GIF, for rebuilding at another rotation)
restore.tmp/                              (staging folder while a backup is imported)
```

Manifests store base64-encoded 96×96 JPEG thumbnails inline to avoid extra disk reads on startup. They are written atomically (temp file + fsync + rename). A manifest that fails to parse is copied to `*.json.corrupt` and reported in the window instead of being silently overwritten.

### Backups

A backup is an uncompressed tar (the media is already JPEG). `backup.json` comes first and holds a format version, the library items, the three rendition lists, the settings, the overlay settings, the update preferences and the autoplay id; the media files follow under the same relative names as above. `on_device.json` is left out, because a backup cannot know what is on the cooler when it is restored.

On import, items are matched by id. Items the library already has are kept, unless their files are missing or damaged. Files are unpacked to `restore.tmp/`, checked with the same validators the daemon uses, and only then moved into place; absolute paths in the manifest are rewritten for the new library. Incomplete or damaged items are skipped and counted.
