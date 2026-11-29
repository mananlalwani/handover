# Handover user guide

Linux apps talk to `handoverd` for Android devices. The CLI and Quickshell
reconnect and read a fresh snapshot when they start.

## Install

Tagged releases include a Linux tarball. Unpack it and run `./install.sh`.

Or install from source:

```sh
make install-user
```

Put `~/.local/bin` on `PATH`, then check the daemon:

```sh
systemctl --user status handoverd
handoverctl devices
```

Start the reference client with:

```sh
quickshell --path ~/.local/share/handover/quickshell/example.qml
```

## Native Android connection

The native connection is the primary connection path. Install the signed Android
APK from the [latest release](https://github.com/mananlalwani/handover/releases/latest).
Open Handover and enable the connection while the phone and Linux machine can
reach each other. For source builds, see [Contributing](../CONTRIBUTING.md).

On Linux, get the pending pairing request:

```sh
handoverctl native pending
```

Compare the eight-digit code shown on Linux with the code shown on the phone,
then approve the same request:

```sh
handoverctl native pair <pending-id> <eight-digit-code>
```

List trusted native peers with `handoverctl native peers`. To revoke a peer,
use `handoverctl native unpair <peer-id>` and remove the connection from the
phone when needed.

If multicast discovery does not work, enter the Linux address and port `24837`
in the Android app. A reachable Tailscale address works as well.

## Common commands

The [CLI reference](cli/handoverctl.md) links to the command pages for
[native pairing](cli/native.md), [messaging](cli/messages.md), [sharing and
clipboard](cli/sharing-clipboard.md), and [operations](cli/operations.md).
The installed man page is `handoverctl(1)`.

List devices:

```sh
handoverctl devices
```

Inspect notifications and media sessions:

```sh
handoverctl notifications
handoverctl media
handoverctl contacts list
```

Send a URL or file to one device selected by name or ID:

```sh
handoverctl send-url "Phone name" https://example.com
handoverctl send-file "Phone name" /path/to/file.txt
```

An accepted command means the selected backend accepted the request. It does
not always mean that the phone received the item or that playback changed.
Later state and completion events are authoritative when the backend provides
them.

Monitor changes as they arrive:

```sh
handoverctl monitor
```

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

Install the optional setup component with `./install.sh --with-google-messages-setup`
from a release archive, or `make install-user GOOGLE_MESSAGES_SETUP=1` from source.
It needs Python 3 and an installed Chromium browser. It discovers Chrome,
Chromium, Brave, Edge, Vivaldi, Opera, and Helium, prefers a supported default
browser, and lets you choose another executable. No browser is downloaded.

In Messages, click **Connect Google Messages**, choose a browser, and continue.
Sign in normally, then choose **Exit** in the browser menu. Handover reopens its
temporary browser profile briefly to finish authentication, closes that browser,
and starts native setup. If phone confirmation is needed, confirm the displayed
symbol on your phone. A saved account with matching registered device and phone
identities refreshes credentials instead of creating another pairing.

Your normal browser profile is not accessed. The temporary profile is removed
after authentication; required Google authentication is saved in desktop Secret
Service. Messages pause during setup, while other Handover features keep running.
Cancellation resumes the helper. A crashed setup's pause expires after fifteen
minutes. Interrupted registration or pairing is not retried automatically.
Check your phone's linked devices before repeating a failed attempt.

An account is shown connected only after the daemon reports a usable session.

Message windows and fetched history can survive daemon restarts. See
[message storage and recovery](message-storage.md) for disk limits, the archive
size setting, privacy, and disabling persistence. Stored history can be incomplete.

To disconnect a confirmed native account, select it while online and click
**Disconnect**, then confirm **Disconnect and unpair**. Handover asks the phone
to unpair before removing saved credentials. If unpairing is not confirmed,
credentials remain. Check the phone's linked devices before retrying an uncertain
attempt.

For terminal setup, run `handover-google-messages-setup`. It prints setup progress
and the confirmation symbol. `--browser /path/to/browser` selects an executable;
`--list-browsers` lists detected choices without changing account state.

## Notifications, media, calls, and clipboard

Android notification access, media control, call control, and background access
are optional permissions. Enable only the capabilities in use.

In the Android app, open **Notifications** to choose which apps can forward
notifications to your laptop. Search by app name or package name. Each row
shows the app icon, name, and package name. Tap the row to allow or block that
app. **Allow all** and
**Block all** apply to every app in the list. New apps are allowed by default.
If an app is missing, let it post a notification and reopen the page.

Blocking an app stops forwarding its notifications and removes its current
entries from the laptop. It does not dismiss them on the phone. Allowing it again
forwards its active notifications. Preferences are saved on the phone and apply
after reconnects. Google Messages received directly by the Linux helper uses the
conversation's desktop mute setting instead.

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
retain their MIME type. On Android, tap "Send files to desktop" and select one
or more files in the picker. You can select up to 32 files, with a limit of
100 MiB per file. Review the filenames and destination, then tap Send once for
the selection. Files are sent individually, in selection order. You can also
share files or a URL from another app to Handover. The phone must be connected
to its paired desktop. On Android 15 and newer, Handover checks that the app
offering a file had read access to it; older Android versions use the
Handover picker for files rather than trusting another app's file grant. Check
Activity > Recent transfers for the receiver's result. A queued transfer is not
a delivery confirmation.

To browse phone files entirely from Linux, select Share all phone storage in the
Android app's Files & commands page and allow all-files access once. This mode
requires Android 11 or newer. Linux's Files > On phone view then lists Internal
storage and mounted removable volumes, including Downloads, photos, and
documents. Download files or whole folders, or select several entries together.
Matching builds keep original names and bytes for files up to 8 GiB, with a
10,000-entry folder limit. Saved files appear in Downloads/Handover. Progress,
Cancel, and explicit Resume are available in Files. Paused downloads survive a
daemon restart. Older phone builds retain the 100 MiB single-file limit.

Android protects other apps' private data and system files even with this
permission. See [Android's all-files access rules](https://developer.android.com/training/data-storage/manage-all-files).
Share one folder instead offers narrower access. Stop sharing disables remote
file access in either mode. Both apps need requested-download support.

The reverse direction is off by default. Linux desktop file names are not
listed to a paired phone until the user opts in. Choose a dedicated directory
for that pairing:

```sh
mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/handover/desktop-browse"
printf '%s\n' "$HOME/Public" > "${XDG_CONFIG_HOME:-$HOME/.config}/handover/desktop-browse/PEER_FINGERPRINT.root"
```

`PEER_FINGERPRINT` is the 64-character SHA-256 fingerprint for that phone from
`handoverctl native peers`. Handover will not list outside the chosen root, and
it does not follow symlinks while serving listings. Remove the file to turn the
direction off.

The Android app also provides presentation controls, a pointer pad, and Linux
volume controls. These commands report acceptance of the request; they do not
claim that the presentation or volume changed.

On Linux, Media and Calls can adjust the phone's reported media, ringtone, alarm,
and call volume where Android permits it. Calls also offers explicit Bluetooth
phone, microphone, and speaker selection for PipeWire call audio. Arm the route
with Use laptop for calls; the microphone stays off until the selected phone
reports an active call. Stop using laptop disarms it. See the
[control center guide](control-center.md#calls) for requirements and limitations.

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
  Enforce this same reserve on both platforms for complete downloads.
- Google Messages authentication stays inside the native helper and desktop
  credential store. It does not enter
  Handover's normalized state. Never put login bundles in command arguments,
  shell history, logs, or committed files.
- Handover logs identifiers, counts, and state transitions, not message bodies,
  notification text, URLs, tokens, keys, or file contents.
- On the phone, Handover refuses notification actions and replies while the
  device is locked. It also hides actions that require device authentication
  and never treats a displayed action differently from an executed one.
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

The daemon rebuilds backend state. A native peer reconnects without a new
pairing ceremony while its trust record remains and the saved endpoint is
reachable. If pairing was revoked or the Android app was reinstalled, pair
again.

## Remove Handover

Remove the installed user service and binaries with:

```sh
make uninstall-user
```

Uninstalling leaves local state on disk. The following command deletes all
Handover state at this location, including pairing records, clipboard history,
cached messages, messaging sessions, and the older private receive cache. Files
saved in Downloads/Handover remain there. Back up anything you
want to keep first:

```sh
rm -rf "${XDG_STATE_HOME:-$HOME/.local/state}/handover"
```

The Android app keeps its own identity in app storage and Keystore. Uninstall
the Android package separately if you want that side gone too.

See [known limitations](KNOWN_LIMITATIONS.md) for current gaps.
