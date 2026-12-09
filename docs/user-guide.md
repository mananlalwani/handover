# Handover user guide

Handover's desktop apps (`handover-control` and `handover-messages`) and CLI (`handoverctl`) talk to the background `handoverd` service.

## Install and pair

Follow the [installation and pairing instructions](../README.md#install).

## Guides

- [Control center](control-center.md): pairing, notifications, file transfers, phone folders, calls, contacts, remote desktop, and clipboard history.
- [Messages](messages-app.md): conversations, drafts, search, attachments, shortcuts, and desktop message alerts.
- [Laptop audio](laptop-audio.md): stream laptop sound to your phone and manage app routing and quality presets.
- [CLI reference](cli/handoverctl.md): terminal commands and daemon operation.
- [Message storage](message-storage.md): local history limits, recovery, and disabling persistence.
- [Known limitations](KNOWN_LIMITATIONS.md): current gaps and platform requirements.

## Idle and sleep

By default, Handover prevents idle locking and sleep while a paired phone is connected. Set `HANDOVER_INHIBIT_ON_CONNECT=0` in the daemon's environment to allow normal idle behavior while connected. Explicit keep-awake requests from the phone and `handoverctl screensaver inhibit` still hold an inhibitor.

## Google Messages

Google Messages runs inside `handoverd` and requires Google Messages on your phone.

### Browser setup

Install the optional browser setup helper with `./install.sh --with-google-messages-setup` (from a release) or `make install-user GOOGLE_MESSAGES_SETUP=1` (from source). It requires Python 3 and an installed Chromium browser (Chrome, Chromium, Brave, Edge, Vivaldi, Opera, or Helium, or any custom executable path).

1. In Messages, choose **Connect Google Messages** and pick a browser.
2. Sign in to Google Messages, then choose **Exit** from the browser menu.
3. Setup briefly reopens its temporary profile to finish authentication, closes it, deletes the temporary profile, and starts pairing. Confirm the displayed symbol on your phone if prompted.

Your regular browser profile is untouched, and Google credentials stay in your desktop Secret Service keyring. Messaging pauses during setup while other Handover features keep working. If pairing is interrupted, check your phone's linked devices before trying again.

To disconnect an online account, choose **Disconnect** → **Disconnect and unpair**. Credentials remain unless the phone confirms unpairing.

From a terminal, run `handover-google-messages-setup` (`--browser PATH` to pick a browser, `--list-browsers` to inspect detected browsers).

## Notifications

Grant Android permissions only for the features you use. On Android's **Notifications** page, search by app or package and tap a row to allow or block forwarding (**Allow all** and **Block all** apply to the full list; new apps are allowed by default).

Blocking removes notifications from your desktop without dismissing them on your phone; allowing restores active ones. Direct Google Messages alerts use desktop conversation mute settings instead.

## Clipboard

Clipboard transfer is manual by default: use **Send current clipboard to Linux** on Android, or from Linux:

```sh
handoverctl clipboard "Phone" "text to copy"
# Or send the current Wayland clipboard:
handoverctl clipboard "Phone"
```

- Text clipboard values are limited to 32 KiB; image and file-backed clipboard items up to 10 MiB are sent over the authenticated file stream.
- Received text is stored in a bounded history (up to 25 recent and 25 pinned entries) at `${XDG_STATE_HOME:-$HOME/.local/state}/handover/clipboard-history.json`.
- Background text clipboard mirroring is an opt-in Android setting (off by default).

## Files and links

On Android, tap **Send files to desktop** to pick up to 32 files (100 MiB each), or share files/links to **Send to PC** from another app while connected. Files arrive in your desktop Downloads folder under `Handover/YYYY-MM-DD_HH-MM-SS/` with original filenames preserved. Check **Activity → Recent transfers** for results.

### Browse phone files

On Android's **Files, power & commands** page, choose:

- **Share all phone storage** (Android 11+ with all-files access) to browse internal storage and removable volumes.
- **Share one folder** to grant read-only access to a single directory.
- **Stop sharing** to disable either mode immediately.

Android always blocks access to private app data and protected system files. See [Phone folders](control-center.md#phone-folders) for download limits, cancel, and resume.

### Share a desktop folder

Desktop browsing is off by default. Opt in per paired phone by creating a root file named after the phone's 64-character SHA-256 fingerprint (from `handoverctl native peers`):

```sh
mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/handover/desktop-browse"
printf '%s\n' "$HOME/Public" > "${XDG_CONFIG_HOME:-$HOME/.config}/handover/desktop-browse/PEER_FINGERPRINT.root"
```

Handover stays within that directory and does not follow symlinks. Delete the file to disable browsing for that phone.

## Media, calls, and desktop controls

Android provides presentation, pointer, keyboard, Linux volume, and confirmed laptop sleep/power-off controls. Linux's **Media** and **Calls** views adjust supported phone volume streams; **Calls** can also route Bluetooth call audio through selected laptop speakers and microphone during active calls.

## Privacy and security

- Connections use TLS pinned to each peer's certificate fingerprint; the Android private key stays in Android Keystore.
- Received files are size-limited and written atomically (Android caps received files at 128 files / 2 GiB while keeping 256 MiB free).
- Google Messages credentials stay in the desktop credential store and are never exposed in logs or normalized Handover state.
- Handover logs identifiers, counts, and state transitions—never message bodies, notification text, URLs, tokens, keys, or file contents.
- Android blocks notification actions and replies while the phone is locked, and hides actions that require device authentication.
- Verify `SHA256SUMS` and GitHub build provenance attestations before installing release downloads.

## Troubleshooting

Check the daemon and recent logs:

```sh
systemctl --user status handoverd
journalctl --user -u handoverd --since today
```

Restart the daemon if its socket or connection gets stuck:

```sh
systemctl --user restart handoverd
```

Trusted peers reconnect automatically. Pair again if you revoked a device or reinstalled the Android app.

## Remove Handover

Remove installed binaries and the user service:

```sh
make uninstall-user
```

Uninstalling keeps local state (pairing records, clipboard history, cached messages). Delete it if you want a clean slate:

```sh
rm -rf "${XDG_STATE_HOME:-$HOME/.local/state}/handover"
```

Files in `Downloads/Handover` remain. Uninstall the Android app separately to clear its storage and Keystore identity.
