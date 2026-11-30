# Handover user guide

Use Handover's control center for phone tasks and Handover Messages for
conversations. Both apps connect to the background `handoverd` service.

## Install and pair

Follow the [installation and pairing instructions](../README.md#install) for
Linux and Android. Launch `handover-control` for device tasks or
`handover-messages` for conversations.

## Choose a task

- [Control center](control-center.md): pairing, notifications, file transfers,
  phone folders, calls, contacts, and clipboard history.
- [Messages](messages-app.md): conversations, drafts, search, attachments,
  keyboard shortcuts, and desktop message alerts.
- [Laptop audio](laptop-audio.md): stream laptop sound to the phone and choose
  apps, outputs, and quality settings.
- [CLI reference](cli/handoverctl.md): terminal commands and daemon operation.
- [Message storage](message-storage.md): local private data, storage limits,
  recovery, and disabling persistence.

[Known limitations](KNOWN_LIMITATIONS.md) lists unsupported operations and
compatibility requirements. If a command is accepted, wait for its reported
result before treating it as completed. Check the device before retrying an
operation whose outcome is unknown.

## Idle and sleep

By default, Handover prevents idle locking and sleep while a paired native
phone is connected. Set `HANDOVER_INHIBIT_ON_CONNECT=0` in the daemon's
environment to let the desktop's idle policy run while connected. Explicit
keep-awake requests from the phone and `handoverctl screensaver inhibit` still
hold the inhibitor.

## Google Messages

Google Messages uses the native MIT helper bundled with Handover. It still
requires Google Messages on the phone and Google's service.

### Browser setup

Install setup with `./install.sh --with-google-messages-setup` from a release,
or `make install-user GOOGLE_MESSAGES_SETUP=1` from source. It requires Python 3
and an installed Chromium browser. It detects Chrome, Chromium, Brave, Edge,
Vivaldi, Opera, and Helium; you can choose another executable.

In Messages, choose Connect Google Messages and a browser. Sign in, then choose
Exit from the browser menu. Setup briefly reopens its temporary profile to finish
authentication, closes it, and starts native pairing. Confirm the displayed
symbol on your phone if asked. Matching saved device and phone identities refresh
credentials instead of creating another pairing.

Your normal browser profile is untouched. The temporary profile is deleted;
Google authentication stays in desktop Secret Service. Messaging pauses during
setup; other Handover features continue. Cancellation resumes the helper, and a
crashed setup's pause expires after fifteen minutes. Interrupted pairing or
registration never retries automatically. Check the phone's linked devices before
repeating an uncertain attempt. Connected means the daemon reports a usable session.

To disconnect an online account, choose Disconnect, then Disconnect and unpair.
Credentials remain unless the phone confirms unpairing.

Terminal setup uses `handover-google-messages-setup`. `--browser PATH` chooses an
executable; `--list-browsers` lists choices without changing account state.
See [message storage](message-storage.md) for saved-history limits and privacy.

## Notifications

Enable Android permissions only for the capabilities you use. In Notifications,
search by app or package and tap a row to allow or block forwarding. Allow all
and Block all apply to the whole list; new apps are allowed by default. If an
app is missing, let it post a notification and reopen the page.

Blocking removes laptop entries without dismissing phone notifications. Allowing
restores active entries. Preferences survive reconnects on the phone. Direct
Google Messages alerts use desktop conversation mute settings instead.

## Clipboard

Native clipboard transfer is explicit rather than a background mirror. On the
phone, use "Send current clipboard to Linux". From Linux, use:

```sh
handoverctl clipboard "Phone name" "text to put on the phone"
# Or read the current Wayland clipboard:
handoverctl clipboard "Phone name"
```

The native path limits each clipboard text value to 32 KiB. Text received from
the phone is kept in the daemon's bounded clipboard history, with up to 25
recent and 25 pinned entries, and is stored at
`${XDG_STATE_HOME:-$HOME/.local/state}/handover/clipboard-history.json`.
An opt-in Android setting can mirror text clipboard changes while the Handover
foreground service is active. It uses content hashes to avoid echoing a change
back to its origin.

Native transfers also carry HTML and URI clipboard data. Image and other
file-backed clipboard items up to 10 MiB use the authenticated file stream and
retain their MIME type.

## Files and links

On Android, tap "Send files to desktop" and select one or more files in the picker. You can select up to 32 files, with a limit of
100 MiB per file. Review the filenames and destination, then tap Send once for
the selection. Files are sent individually, in selection order. You can also
share files or a URL from another app to Handover. The phone must be connected
to its paired desktop. On Android 15 and newer, Handover checks that the app
offering a file had read access to it; older Android versions use the
Handover picker for files rather than trusting another app's file grant. Check
Activity > Recent transfers for the receiver's result. A queued transfer is not
a delivery confirmation.

### Browse phone files

In Android's Files & commands, choose Share all phone storage and grant all-files
access, requiring Android 11 or newer. Linux's Files > On phone lists Internal
storage and removable volumes. Share one folder offers narrower access on older
Android versions too. Stop sharing disables either mode. Private app data and
protected system files remain inaccessible under [Android's access rules](https://developer.android.com/training/data-storage/manage-all-files).

Use [Phone folders](control-center.md#phone-folders) for downloads, limits, Cancel,
and Resume. Paused downloads survive daemon restarts. Both apps need
requested-download support.

### Share a desktop folder

Desktop browsing is off by default. Opt in per paired phone with a dedicated root:

```sh
mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/handover/desktop-browse"
printf '%s\n' "$HOME/Public" > "${XDG_CONFIG_HOME:-$HOME/.config}/handover/desktop-browse/PEER_FINGERPRINT.root"
```

`PEER_FINGERPRINT` is the 64-character SHA-256 fingerprint for that phone from
`handoverctl native peers`. Handover will not list outside the chosen root, and
it does not follow symlinks while serving listings. Remove the file to turn the
direction off.

## Media, calls, and desktop controls

Android provides presentation, pointer, and Linux volume controls. Linux's Media
and Calls adjust supported phone volume streams. [Calls](control-center.md#calls)
also routes Bluetooth call audio through explicitly selected laptop devices;
the microphone stays off until the phone reports an active call.

## Privacy and security

- Native pairing stores the peer certificate fingerprint and requires TLS.
- The Android identity private key stays in Android Keystore.
- Native received files are size-limited and written atomically. The daemon saves
  them in the desktop's configured Downloads directory under
  `Handover/YYYY-MM-DD_HH-MM-SS/`, using local time and preserving the original
  filename. A numbered folder suffix prevents collisions. It resolves desktop
  settings through `xdg-user-dir`, falling back to `~/Downloads` when that
  utility or the setting is unavailable. Completed downloads are not
  automatically deleted; the aggregate receive quota bounds transfers still in
  progress. Older builds' private receive cache remains in Handover state.
- Android received files have a separate aggregate cap of 128 files or 2 GiB,
  including files still arriving, and Handover keeps 256 MiB of free space.
- Google Messages authentication stays inside the native helper and desktop
  credential store. It does not enter
  Handover's normalized state. Never put login bundles in command arguments,
  shell history, logs, or committed files.
- Handover logs identifiers, counts, and state transitions, not message bodies,
  notification text, URLs, tokens, keys, or file contents.
- On the phone, Handover refuses notification actions and replies while the
  device is locked. It also hides actions that require device authentication.
- Linux desktop file browsing is per-peer and disabled until a root file exists
  under `handover/desktop-browse` in the user configuration directory.
- Release assets have a published `SHA256SUMS` file and a GitHub build
  provenance attestation. Verify both before installing a download.

## Troubleshooting

Check the daemon and recent logs:

```sh
systemctl --user status handoverd
journalctl --user -u handoverd --since today
```

Restart the daemon when its client socket or backend connection is stuck:

```sh
systemctl --user restart handoverd
```

Trusted peers reconnect through saved endpoints. Pair again after revocation
or reinstalling the Android app.

## Remove Handover

Remove the installed user service and binaries with:

```sh
make uninstall-user
```

Uninstalling preserves state. Back it up before deleting pairing records,
clipboard history, cached messages, sessions, and the older private receive cache:

```sh
rm -rf "${XDG_STATE_HOME:-$HOME/.local/state}/handover"
```

Files in Downloads/Handover remain. Uninstall Android separately to remove its
app storage and Keystore identity.
