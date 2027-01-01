# Updates

## Publishing a version

1. Set the new `version` in `Cargo.toml`, run `cargo check` so `Cargo.lock` follows, and set `pkgver` in `PKGBUILD`.
2. Commit that to `master`.
3. Tag the commit and push the tag:

   ```bash
   git tag -a v0.2.0 -m v0.2.0
   git push origin v0.2.0
   ```

Installed copies notice the tag within 6 hours. A tag is offered only if all of these hold:

- it is named exactly `vX.Y.Z` (so `v1.0.0-rc1` is never offered)
- it is reachable from `master`
- its `Cargo.toml` has the same version. Otherwise the installed app would still report the old version and be offered the same update again.

Deleting a tag withdraws the version from copies that have not installed it yet.

The installed app runs the **new** version's `install.sh --update`, as the user and without sudo. A version that needs new system packages must make `update()` in `install.sh` check for them and stop with a message, as it does for the udev rule.

## How it works

`src/update.rs` has the logic. The tray and the GUI each call `Poller::tick` once a minute, and it checks when the last successful check is over 6 hours old. The daemon is not involved: its systemd unit blocks network access.

A check fetches `master` and the tags over HTTPS into a private clone. Nothing else is sent. Installing runs in a separate `th-linux-lcd --update` process, because the installer restarts the tray:

1. Check again and check out the newest tag in the private clone.
2. Run its `install.sh --update`: build, replace `~/.local/bin/th-linux-lcd`, then restart the daemon and the tray if they were running. The daemon finishes a flash write in progress before it stops.
3. Record the result and show a notification.

Automatic installs of the same version stop after three failures.

| File | Content |
|---|---|
| `~/.local/share/th-linux-lcd/update.json` | The two settings |
| `~/.cache/th-linux-lcd/update/state.json` | Result of the last check and install |
| `~/.cache/th-linux-lcd/update/update.log` | Output of the last install |
| `~/.cache/th-linux-lcd/update/src/` | Private clone |
