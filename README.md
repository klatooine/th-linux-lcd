# th-linux-lcd

A Linux app for the LCD screen on the **Thermaltake TH420V2 Ultra** AIO cooler (USB `264a:233c`).
Stream GIFs to the screen with live PC stats on top, set the standby image, and set the boot animation, with no Windows required.

<p align="center"><img src="docs/lcd-saiyan.png" width="320" alt="A GIF streaming on the LCD with CPU, coolant and GPU temperatures and CPU, GPU and RAM load drawn on top"></p>

> [!WARNING]
> Unofficial and unsupported. Not affiliated with Thermaltake. The standby image and boot animation are
> written to the cooler's flash memory using a reverse-engineered protocol. It works on the author's unit,
> but there is no guarantee it works on yours, and a bad write could leave the screen in a bad state.
> Use at your own risk. Streaming GIFs never writes to flash.

## What it does

- **Live**: stream a GIF or picture to the screen. It keeps playing while the app is closed and resumes after a reboot.
- **Idle**: the picture the screen shows when nothing is playing.
- **Startup**: the animation shown when the cooler powers on.
- **One library**: add a GIF or picture once and use it for any of the three. Six animations are included.
- **Stats on the screen**: CPU, coolant and GPU temperature, plus CPU, GPU and RAM load, drawn on top of the streamed GIF. See [below](#stats-on-the-screen).
- **Screen rotation**: set it once to match how your cooler is mounted, and it applies to everything you send.
- **Screen on/off** and a **tray icon** that shows the status and opens the app.
- **Updates**: get a notification when a new version is out, and install it with one click or automatically. See [below](#updates).
- **Plug and play**: unplug the cooler's USB and streaming pauses; plug it back in and it picks up again.

## Install

```bash
git clone https://github.com/klatooine/th-linux-lcd.git
cd th-linux-lcd
bash install.sh
```

The installer works on Arch/CachyOS, Debian/Ubuntu, Fedora and openSUSE. It asks for your sudo password once to install packages and a USB permission rule. It then builds the app, installs it to `~/.local/bin`, and starts the background service and the tray icon.

The app tells you about new versions and can install them itself, see [Updates](#updates). To remove everything except your library: `bash install.sh --uninstall`.

On Arch you can also run `makepkg -si` instead, then `systemctl --user enable --now th-linux-lcd`.

## Use

Open **TH Linux LCD** from your app menu, click the tray icon, or run `th-linux-lcd`.

![The TH Linux LCD app: what the cooler shows on the left, a large preview, and the library](docs/app.png)

The left side shows what the cooler has for **Live**, **Idle** and **Startup**. Pick one, then pick something from the library to preview it.

- **Add** a GIF or picture with the button, or drop it on the window (not on Wayland yet). If it isn't square, choose what part fills the circle, or show all of it.
- **Play on LCD** streams it live. **Save to cooler** stores it as the idle picture or startup animation. Don't unplug or power off until the app says it's saved (up to a minute). To see a new startup animation, power-cycle the cooler.
- **Remove** takes an item out of the library. You have a few seconds to undo it.
- **Rotation**: if the picture comes out sideways, open **Settings** and pick the one that looks upright. It applies to everything you send from then on.
- Switch between Live, Idle and Startup with **Ctrl+1 / 2 / 3**.

| Idle: saved in the cooler | Startup: being saved |
|---|---|
| ![City rain saved as the idle picture](docs/app-idle.png) | ![Ringed planet being written to the cooler as the startup animation](docs/app-startup.png) |
| **Adding a GIF that isn't square** | **Settings** |
| ![The add dialog, with a slider to choose what fills the circle](docs/app-add.png) | ![Settings with screen rotation, backup and updates](docs/app-settings.png) |

The cooler has no way to send back what's stored on it, so for Idle and Startup the app shows what it last saved there.

## Updates

When a new version is tagged on `master`, you get a desktop notification with **Update now**, and the app shows it at the top of the window. Under **Settings**, *Updates*, you can check right away and choose what happens:

- **Install it automatically**: installs new versions in the background and tells you when it's done.
- **Tell me, and I decide** (the default): looks for a new tag on GitHub every 6 hours while the tray icon or the app is running.
- **Don't check**.

An update is built on your PC, which takes a few minutes. It doesn't need your password. Streaming pauses for a moment while the background service restarts, and if the build fails, the version you have stays in place. From a terminal, run `th-linux-lcd --update`.

If a version needs something only root can change, or the app is older than 0.2.0, update by hand with `git pull && bash install.sh`. If you installed with `makepkg`, the app only notifies you; update with `git pull && makepkg -si`.

## Stats on the screen

![The five overlay styles: Terminal, Retro, Metal, Kawaii, Saiyan](docs/lcd-styles.png)

Pick **Live**, then **Stats**. You can:

- pick a style: **Terminal**, **Retro** (amber CRT), **Metal** (chrome), **Kawaii** (bubble stickers) or **Saiyan** (anime title)
- choose which stats to show: CPU, coolant and GPU temperature; CPU, GPU and RAM load
- change the size, and drag the stats up or down on the preview. At larger sizes the stats rearrange into columns so they really get bigger.

![The Stats panel: styles, what to show, size and height](docs/app-stats.png)

The stats update every 2 seconds and are drawn on streamed GIFs only. Coolant temperature comes from the pump itself, CPU and RAM from Linux, and GPU from the NVIDIA driver or AMD's sysfs.

## Backups

Use **Export backup** and **Import backup** under **Settings** to save everything to one `.tar` file and restore it later or on another PC.

- **A backup contains** your library (with the original GIFs and pictures), the screen rotation, the stats and update settings, and which animation was playing.
- **Add to what I have** adds what's missing. It removes nothing and keeps your settings.
- **Replace my library and settings** makes everything match the backup, and deletes what isn't in it.
- If nothing is playing, the animation from the backup starts.
- Importing never writes to the cooler's flash. To put a restored picture or animation there, pick it and click **Save to cooler**.

## Troubleshooting

| Problem | Fix |
|---|---|
| **Cooler not found** | Unplug and re-plug the cooler's USB cable. If that doesn't help, run `bash install.sh` again to reinstall the USB permission rule. |
| **Background service stopped** | Click **Start it**, or run `systemctl --user restart th-linux-lcd`. |
| No tray icon | Your panel needs system tray support: waybar's `tray` module, or on GNOME the *AppIndicator* extension. Start it with `th-linux-lcd --tray &`. |
| Idle picture or startup animation looks wrong | Save it again. The official Windows app can also restore it. |
| Anything else | Check the logs: `journalctl --user -u th-linux-lcd -f` |

## How it works

A small background service owns the USB connection and does all the talking to the cooler. The window and the tray icon only send it commands. Everything you import is kept in `~/.local/share/th-linux-lcd/`.

The [docs](docs/) folder covers the USB protocol and how it was reverse-engineered.

## Requirements

`libusb`, `python3` with Pillow, `zenity`, and `git` for updates; the installer sets these up. Building needs Rust 1.95 or newer, which the installer also handles.

## License

MIT. The fonts in `assets/fonts/` keep their own licences: Instrument Sans, Sniglet, VT323 and Metal Mania are under the SIL Open Font License, and Luckiest Guy is under the Apache License 2.0. See each folder.
