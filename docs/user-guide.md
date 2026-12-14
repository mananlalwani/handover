# Handover user guide

Follow [README.md](../README.md#install) to install Handover and pair your phone.

## Apps and CLI

- **Android** — Use **Search tools and settings** on the home screen to find a tool by name or purpose. Clear the search to see all tools.
- **Handover** (`handover-control` / `handover-gui`): pairing, notifications, file transfers, phone folders, calls, contacts, remote desktop, laptop audio, and clipboard history. Use `handover-gui --send` to share a file or URL.
- **Handover Messages** (`handover-messages` / `handover-control --messages`): SMS/RCS conversations, search (`Ctrl+K` / `Ctrl+F`), drafts, reactions, quoted replies, attachments (up to 10 files, 50 MiB each), and local archive browsing.
- **CLI** (`handoverctl`): run `handoverctl --help` or `man handoverctl` for all commands.
- **Quit Handover** in the Linux tray stops the background service, including active connections and audio. Start it again with `systemctl --user start handoverd.service`. Quitting leaves autostart enabled for the next login.

## Google Messages

Google Messages runs inside `handoverd` and requires Google Messages on your phone.

### Browser setup

Browser setup is included by default (requires Python 3 and an installed Chromium browser; pass `--without-google-messages-setup` or `GOOGLE_MESSAGES_SETUP=0` to omit it).

1. In Messages, choose **Connect Google Messages** and pick a browser.
2. Sign in, then choose **Exit** from the browser menu.
3. Setup finishes authentication in a temporary profile, deletes it, and starts pairing. Confirm the symbol on your phone if prompted.

Your regular browser profile stays untouched. To start setup from a terminal, run `handover-google-messages-setup`.

Handover stores Google credentials in your desktop keyring. Locking the keyring prevents a new session from loading those credentials. An existing session can keep syncing. Programs running under your Linux account may also access locally saved messages and attachments.

To disconnect, open **Settings → Accounts** and choose **Sign out**. Handover keeps the saved credentials until the phone confirms unpairing. If the phone is offline, reconnect it and try again.

If you opened Google Messages in a web browser, close that tab and choose **Reconnect** in the Messages menu to resume syncing.

## Notifications and media

- On Android's **Notifications** page, allow or block forwarding per app (new apps are allowed by default). Blocking removes desktop entries without dismissing phone notifications.
- **Focus** in desktop Settings mutes new Handover phone, message and battery popups while sync continues. On Android 15 or later, **Notifications → Phone Focus** manages a separate priority-only rule with your permission. Other Android rules still apply. Older phones open system settings.
- The Notifications page and the CLI show current and total units when the app provides them. Indeterminate progress has no estimated percentage. A disconnected card is marked last reported until the daemon removes it. Reconnection rebuilds from active phone notifications.
- On Android 12 or later, **Review on phone** requests a one-minute confirmation on an unlocked phone for eligible activity notifications. Tap the phone prompt to open the current notification. Changes, removal, or blocked forwarding invalidate the request. Android may still prevent the app from opening.
- An action may still appear on your desktop while your phone is locked. Unlock the phone before invoking the action or sending a reply.
- `handoverd` mirrors notifications and MPRIS media controls to your Linux desktop automatically when a D-Bus session bus is available.
- **Drop a file on the phone viewer** — Drop one local file onto the picture, including in view-only mode. Wait for the phone to confirm storage. On Android 10 or later, expand its received-file notification and tap **Share** to choose an app. Cancelling leaves the download intact. APKs do not get a Share action. A drop cannot insert into a particular field.
- **Open an app** — In Handover on Android, go to **Phone apps** and enable **Share app list with paired desktop**. In Handover Control, choose **Phone → Browse apps**, search by name and select an app. Confirm **Open app** on the unlocked phone. The list is requested only when you browse. You can still use **Open by package ID** or `handoverctl native launch-app DEVICE PACKAGE` without sharing the list.
- **View phone screen** — On Android open **Phone screen** to set up optional remote control and the keyboard. With the phone unlocked and notifications enabled, choose **View phone screen** in Handover Control on Linux. Review or decline the request within a minute on the Android home page, under **Phone screen**, or from the notification. You can stop sharing from the same page. Press F11 to toggle full screen and Escape to exit full screen. With control approved, click to tap, drag to swipe, right-click to hold or use the wheel to scroll. The viewer menu contains two-finger gestures, pinch and text controls.
- **Mirror one app** — On Android 14 or later, use **Choose what to share** under **View only** in the phone approval dialog. Select an app in the system picker if offered. Input stays off for this route. For remote control, approve input and use **Share entire screen**. Resizing follows the shared content.
- **Ask for location** beside Ring or run `handoverctl native locate DEVICE`. Android 11 or later offers a two-minute review notification. Choose whether to get an approximate fix and send a map link. Fixes older than one minute are rejected. The Sharing page shows time and accuracy. Opening the link shares coordinates with OpenStreetMap. This needs a live connection.
- **Contacts and recent activity** — After a chunked sync, the phone observes contact changes for that connection. Search a selected phone by name, email or number, or run “handoverctl contacts find DEVICE QUERY”. The Calls page shows up to 20 observed phase changes per connection. These contain no call log, caller numbers or inferred outcomes.
- **Desktop call audio:** pair your phone over Linux Bluetooth, then select its Bluetooth endpoint, a microphone, and speakers in **Calls** and enable **Use laptop for calls** (requires PipeWire, `pactl`, `pw-loopback`, `pw-dump`, and BlueZ).

## Join a saved internet hotspot

Enable tethering on the phone. If it is already connected to Handover, the tethering action can open Android settings. Otherwise enable it directly on the phone. Join once using Linux Wi-Fi settings to save the credentials. Find the profile UUID with `nmcli connection show`. For later connections run `handoverctl join-hotspot UUID` even when the daemon is offline. This can disconnect the current Wi-Fi. The command checks the selected IPv4 route locally. Carrier service, DNS and internet reachability remain unverified.

## Guest transfers

Run `handover-guest receive LOCAL_IPV4 DIRECTORY` on Linux with an existing folder and a private LAN address. Requires Python 3 and OpenSSL. Install `qrencode` for Android. Keep the displayed invitation private. It pins a temporary TLS certificate and expires in two minutes.

On Android choose **Send to guest**, scan the QR, select one file up to 256 MiB and confirm. On another Linux computer use `handover-guest send FILE` and paste the invitation privately at the prompt. Verify the sender address, filename and size before typing **y**. One connection consumes the invitation, including failed attempts. Existing files are never replaced. No pairing or access to other features is granted. The Linux receiver allows five minutes to finish the approved transfer.

### Without a router

In **Send to guest** on Android 13 or newer, tap **Start local network**. Allow Nearby devices and tap again. Join the displayed network using Linux Wi-Fi settings. This network supplies no internet and can disconnect your current Wi-Fi. Use `ip -4 address` to find the new Linux address, then follow the guest steps above. The network expires after ten minutes. Tap **Stop local network** when finished and reconnect to your previous Wi-Fi if needed. Android or the Wi-Fi hardware may refuse to start a hotspot.

## Play shared media on Linux

Share an audio or video file from Android to Handover. In the desktop Sharing history, choose **Play on this computer** after the transfer finishes. Playback uses local GTK codecs. The file stays in Downloads. This supports shared files only, without capturing protected streams or other apps’ live audio.

For live full-screen mirroring, set `HANDOVER_CAST_AUDIO=1` for `handoverd` and install `pw-cat`. Reconnect and request phone viewing. On Android 10 or later, grant recording permission, check **Include eligible media and game audio**, then choose **Share entire screen**. Selecting an individual app keeps audio off. This captures eligible playback across apps, never the microphone. Android may supply silence for protected content or apps that opt out. Stop sharing from the notification. Playback and video use separate paths and may drift.

## Phone webcam (experimental)

Start `handoverd` with `HANDOVER_WEBCAM=1` and GStreamer’s `gst-launch-1.0`, rawvideoparse, videoconvert and PipeWire plugin installed. This allows paired phones to publish video. Reconnect, open **Phone webcam**, grant camera access and tap **Start webcam**. Select **Handover-Webcam** in a PipeWire camera client. Stop or leave the preview to end capture.

The preview uses 1280×720 NV21 at a target of 30 frames per second when both devices support HD. It falls back to 320×240 at up to 10 frames per second on older peers or cameras without 720p. HD compresses each frame independently and drops frames under load. This creates a PipeWire source. V4L2-only clients cannot see it.

To send sound alongside the camera, also enable the phone microphone on Linux and choose **Start microphone** on the webcam screen. Grant both permissions before starting the two streams because permission dialogs may pause capture. Each stream has its own stop button. Leaving the screen ends both.

## Phone microphone (experimental)

On Linux, start `handoverd` with `HANDOVER_PHONE_MIC=1` in its environment and `pw-cat` on its path. This allows paired devices to publish audio to PipeWire. Reconnect the phone after restarting the daemon.

On Android, open **Phone microphone** and tap **Start microphone**. Grant recording permission and tap Start again. Keep this screen open and select **Handover Phone Microphone** in the Linux application. Confirm input with its level meter. Android can silence capture when another app uses the microphone.

**Mute** sends silence while keeping the input available. **Stop**, leaving the screen, losing the connection or entering call audio mode ends capture. Start again manually to resume. Audio travels over the paired connection as 48 kHz mono PCM. Heavy transfers can cause gaps.

## Laptop audio

Stream laptop sound to your paired phone over encrypted WebRTC (requires `parec` from `libpulse` / `pulseaudio-utils` and a reachable LAN or Tailscale UDP path).

- Start/stop from **Media** or `handoverctl audio start|stop|status "Phone"`.
- Choose **All apps** or specific running apps, and route audio to **Phone**, **Laptop**, or **Both**.
- Presets: `balanced` (default, 96 kbit/s, 10 ms), `music` (160 kbit/s, 20 ms), and `low-delay` (64 kbit/s, 5 ms). Choose **Low delay** for video or games. These times describe packet duration. Network jitter, phone playback buffering and Bluetooth add to the delay you hear.
- Silence standby pauses encoding after 30 seconds of silence and wakes automatically on audio.
- During a phone call, Android offers **Try listening during this call** to opt in to local playback despite lost audio focus.

## Files, folders, and clipboard

- **Take a photo or scan** — In **Phone** or **Files**, choose **Take photo…** or **Scan document…** and select a local folder. On Android, tap the notification or home button, open the camera and review before sending. Add up to 12 pages for a single PDF. The camera fallback uses photographed pages without OCR. A new request replaces the previous one. Reconnect and retry an unconfirmed save within 15 minutes, before restarting the daemon. The CLI equivalent is `handoverctl capture DEVICE FOLDER [--scan]`.
- **PDF, directions and email** — Use `handoverctl resume-pdf DEVICE HTTPS_URL PAGE` for an online PDF. The phone needs access to the URL. Choose **Open at requested page** for a reader that honors `#page=`. The card remains available until dismissal or expiry so you can try **Open without page number** if the reader ignores the position. Use `handoverctl directions DEVICE DESTINATION [--origin PLACE]` to offer a Google Maps link. Opening it shares the stops with Google. Pipe up to 8 KiB of UTF-8 text to `handoverctl compose-mail DEVICE --subject SUBJECT`. Tap **Compose email** and review the draft in a compatible app. Recipients stay empty and some apps ignore draft fields. This shares the temporary Continue card with web links.
- **Mark up a PNG** — Run `handoverctl markup DEVICE FILE.png` for an image up to 16 MiB and 8 megapixels. Tap the request on Android, draw in red, or select **Crop** and drag a rectangle. **Full** restores the full frame. **Send PNG copy** returns a flattened `Markup-*.png` beside the original. The filename includes `original-changed` if the original changed or became unreadable. Markup shares the 15-minute request slot with photo and scan.
- **Photo import** — On Android, open **Photo import** and choose a camera folder for the connected computer. Handover checks its direct children on reconnect, on observed changes and with **Check now**. JPEG, PNG, WebP and HEIC/HEIF copies go to the Photos subfolder of the Linux download location under content hashes. Automatic checks use size and modification time. Choose **Check now** to compare content hashes when an edit preserves both. The first manual check after upgrading may send older files again to establish hashes. The desktop deduplicates identical content. Stopping import or deleting a source leaves existing copies intact.
- **Continue a page** — Share a single web address to **Send to PC** on Android. Choose the site in the Linux tray or open **Sharing** in Handover to review the title, origin and source phone. In the other direction use the [browser extension](../browser/README.md) or `handoverctl continue-page DEVICE https://example.org/ --title Example`. Tap the phone notification or use the home card. Each device offers its latest page for 15 minutes, until dismissed, opened, unpaired or the receiving process exits. Older peers receive a normal link. The full address includes query parameters and fragments, so avoid sharing private links.
- **Resume a video or article** — Open the desktop extension and check the suggested **Start at** time or section before choosing a phone. Clear the checkbox to share the original address. On Android, share a timestamped link or heading link if the source app provides one. See [supported pages and limitations](../browser/README.md#resume-a-video-or-article).
- **Send files/links:** tap **Send files to desktop** on Android or share to **Send to PC** (up to 32 files, 100 MiB each; saved under `~/Downloads/Handover/`). From Linux, drag and drop into **Handover** or use `handoverctl send-file` / `send-url`.
- **Browse phone folders:** enable **Share all phone storage** (Android 11+) or **Share one folder** on Android's **Files, power & commands** page, then browse under **Files → On phone** (read-only; downloads up to 8 GiB per file and 10,000 folder entries with pause/resume).
- **Share a desktop folder:** off by default. Opt in per paired phone by writing the root path to `${XDG_CONFIG_HOME:-$HOME/.config}/handover/desktop-browse/<PEER_FINGERPRINT>.root` (get the fingerprint from `handoverctl native peers`). Delete the file to disable.
- **Clipboard** — Select a phone in Handover Control and choose **Clipboard → Send current clipboard**, or run `handoverctl clipboard "Phone"`. Copy one file or image up to 10 MiB. For multiple files, drag them into **Handover** together. To review or edit plain text first, use **Send text…**. On Android, open Handover and tap **Send current clipboard to Linux**.
- **Formatting** — On supported Wayland compositors, an app can paste HTML, plain text or a web link from the same selection. Handover falls back to plain text if it cannot publish multiple formats. Text and HTML each have a 32 KiB limit, with 48 KiB total including the link. Linux prefers PNG when multiple image types are available. Android needs a readable file provider for file clips and Android 10 or later to receive files on the clipboard.
- **Automatic mirroring** — Images and files require an explicit send. Android skips clips marked sensitive, and Linux skips selections with a KDE password manager hint. Some applications omit these markers. Android may deny background clipboard reads.

## Daemon configuration and storage

State lives under `${XDG_STATE_HOME:-$HOME/.local/state}/handover/` (mode `0700` dirs / `0600` files, not encrypted at rest): pairing records, clipboard history (25 recent + 25 pinned), message cache (`messaging-cache.json`), drafts (`messaging-workspace.sqlite`), and history archive (`messaging-history.sqlite`, default 1 GiB limit).

Environment variables for `handoverd` (set via `systemctl --user edit handoverd.service`):

- `HANDOVER_DISABLE_DESKTOP=1` — disable the desktop notification and MPRIS bridge (headless setups).
- `HANDOVER_INHIBIT_ON_CONNECT=0` — allow desktop idle/sleep while a phone is connected.
- `HANDOVER_CLIPBOARD_MIRROR=1` — enable Linux-to-phone background clipboard mirroring at startup.
- `HANDOVER_MESSAGING_CACHE=0` — disable on-disk message cache and history archive (drafts stay session-only).
- `HANDOVER_GMESSAGES_STAGING_DIR` — optional private absolute path for Google Messages attachment staging.

## Known limitations

- Handover is pre-1.0; public interfaces may change.
- **Google Messages:** requires Google Messages on your phone (not direct carrier RCS). Incoming typing indicators work only in direct RCS chats with one configured RCS SIM.
- **Discovery & VPN:** automatic discovery requires multicast; enter an IP or Tailscale name otherwise. VPN-loss alerts watch `100.64.0.0/10` VPN interfaces and cannot verify Tailscale login state.
- **MPRIS:** seeking is unavailable, and playback position reflects the latest phone report.
- **Android:** background clipboard reads are restricted by Android; private app data and protected system files cannot be browsed; lock-screen notification actions and auth-required actions are blocked.

## Troubleshooting and removal

```sh
systemctl --user status handoverd
journalctl --user -u handoverd --since today
systemctl --user restart handoverd
```

To uninstall a user install (`make install-user` or `./install.sh`):

```sh
make uninstall-user
# Optional: remove all local state (pairing, clipboard history, cached messages)
rm -rf "${XDG_STATE_HOME:-$HOME/.local/state}/handover"
```

Files in `~/Downloads/Handover` are kept. Uninstall the Android app separately.
