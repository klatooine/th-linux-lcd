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

- **Animation**: stream a GIF to the screen live. It keeps playing while the app is closed and resumes after a reboot.
- **Standby image**: the picture the screen shows when nothing is streaming.
- **Boot animation**: the animation shown when the PC powers on.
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

![The TH Linux LCD app streaming an animation with the stats overlay](docs/app.png)

- **Animation**: click **+ ADD GIF**, select it, then **SEND TO LCD**.
- **Standby / Boot**: add an image or GIF, then **WRITE TO LCD**. Don't unplug or power off until the status bar says it's done (up to a minute). To see a new boot animation, power-cycle the cooler.
- **Rotation**: if the picture comes out sideways, press **↺** or **↻** until it's upright. That's remembered for every animation, standby image and boot animation, including ones you add later.
- Switch tabs with **Ctrl+1 / 2 / 3**.

The cooler has no way to send back what's stored on it, so the app marks the items it last wrote with **ON LCD**.

## Updates

When a new version is tagged on `master`, you get a desktop notification with **Update now**, and the app shows a banner. Click the version number at the bottom left of the app to check right away or to change these settings:

- **Notify me about new versions** (on by default): looks for a new tag on GitHub every 6 hours while the tray icon or the app is running.
- **Install new versions automatically** (off by default): installs them in the background and tells you when it's done.

An update is built on your PC, which takes a few minutes. It doesn't need your password. Streaming pauses for a moment while the background service restarts, and if the build fails, the version you have stays in place. From a terminal, run `th-linux-lcd --update`.

If a version needs something only root can change, or the app is older than 0.2.0, update by hand with `git pull && bash install.sh`. If you installed with `makepkg`, the app only notifies you; update with `git pull && makepkg -si`.

## Stats on the screen

![The five overlay styles: Terminal, Retro, Metal, Kawaii, Saiyan](docs/lcd-styles.png)

Turn it on in the **Stats on LCD** card on the Animation tab. You can:

- pick a style: **Terminal**, **Retro** (amber CRT), **Metal** (chrome), **Kawaii** (bubble stickers) or **Saiyan** (anime title)
- choose which stats to show: CPU, coolant and GPU temperature; CPU, GPU and RAM load
- change the size and move it up or down. At larger sizes the stats rearrange into columns so they really get bigger.

The stats update every 2 seconds and are drawn on streamed GIFs only. Coolant temperature comes from the pump itself, CPU and RAM from Linux, and GPU from the NVIDIA driver or AMD's sysfs.

## Backups

Use **EXPORT** and **IMPORT** under *Backup*, at the bottom of the sidebar, to save everything to one `.tar` file and restore it later or on another PC.

- **A backup contains** your animations, standby images and boot animations (with their source GIFs, if those still exist), the screen rotation, the stats and update settings, and which animation was playing.
- **Importing** adds what's missing and never removes anything from your library. The rotation, stats and update settings are replaced with the backup's. If nothing is playing, the animation from the backup starts.
- Importing never writes to the cooler's flash. To put a restored standby image or boot animation on the LCD, select it and click **WRITE TO LCD**.

## Troubleshooting

| Problem | Fix |
|---|---|
| **NO DEVICE** | Unplug and re-plug the cooler's USB cable. If that doesn't help, run `bash install.sh` again to reinstall the USB permission rule. |
| **NO DAEMON** | Click **START DAEMON**, or run `systemctl --user restart th-linux-lcd`. |
| No tray icon | Your panel needs system tray support: waybar's `tray` module, or on GNOME the *AppIndicator* extension. Start it with `th-linux-lcd --tray &`. |
| Standby or boot image looks wrong | Write it again. The official Windows app can also restore it. |
| Anything else | Check the logs: `journalctl --user -u th-linux-lcd -f` |

## How it works

A small background service owns the USB connection and does all the talking to the cooler. The window and the tray icon only send it commands. Everything you import is kept in `~/.local/share/th-linux-lcd/`.

The [docs](docs/) folder covers the USB protocol and how it was reverse-engineered.

## Requirements

`libusb`, `python3` with Pillow, `zenity`, and `git` for updates; the installer sets these up. Building needs Rust 1.89 or newer, which the installer also handles.

## License

MIT. The overlay fonts in `assets/fonts/` keep their own licences: Sniglet, VT323 and Metal Mania are under the SIL Open Font License, and Luckiest Guy is under the Apache License 2.0. See each folder.
