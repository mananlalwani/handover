# Native control center

Launch **Handover**, `handover-control`, or `handover-gui` (use `handover-gui --send` to share a file or URL). Requires GTK 4.10+ and libadwaita 1.4+.

UI state reflects what `handoverd` reports. Command acceptance does not confirm the phone completed an action, and the app never retries mutations automatically.

## Navigation

Pick a phone from the top device menu, or choose **All devices**. Disconnected phones disable live controls and label battery levels as last known.

- **Phone**: ring, lock, keep-awake, hotspot, and remote input.
- **Files**: outgoing/incoming transfers and phone folders.
- **Messages**: opens the Messages window in-process.
- **Device settings**: pairing, connection test, desktop idle behavior, configured commands, and local device nicknames.

## Devices and pairing

In **Device settings**, press **Refresh** after connecting from Android (or scan the QR code from the phone). Confirm the 8-digit verification code matches on both devices before approving. **Forget device** removes trust and requires pairing again.

Under a trusted device, you can set a local **Name in Handover** that persists across reconnects and restarts without changing the phone's identity.

## Notifications

Search active notifications by app. **Dismiss**, **Actions**, and **Reply** appear only when supported by the notification.

In **Reply**, `Enter` adds a newline and **Send reply** submits. Drafts survive updates, disconnects, and closing the editor (recoverable via **Reply drafts**); closing Handover prompts before discarding unsaved drafts. The control center itself does not spawn desktop popups.

## Files, links, and clipboard

Use **Send file**, **Choose files**, or drag and drop up to 8 files into the window, then choose a connected phone and press **Send**. **Send link** and **Send clipboard text** also let you review before sending.

- Transfer history survives closing the window but clears on daemon restart.
- Completed incoming files offer **Open containing folder**; received files and links never open automatically.

## Phone folders

In **Files → On phone**, select a folder or enter a relative path to list files, and use **Load more** for additional pages. Enable sharing on Android's **Files, power & commands** page (**Share all phone storage** on Android 11+, or **Share one folder**). Access is read-only, and Android blocks private app data and protected system files.

Download a single file/folder or select up to 32 entries at once:

- Limits: 8 GiB per file, 10,000 folder entries, 16 GiB reserved partial data, and 2 concurrent downloads.
- **Saved** means the verified file is in `Downloads/Handover`.
- **Cancel** deletes partial data. Disconnects pause downloads; reconnect and press **Resume**. Closing the window leaves active downloads running.

## Calls

**Answer**, **Decline**, **Hang up**, and **Call** appear when supported by the phone. Commands are tied to the displayed call generation so stale actions are rejected.

For laptop call audio, pair your phone over Linux Bluetooth, then select its Bluetooth endpoint, a microphone, and speakers in **Calls** and toggle **Use laptop for calls**. PipeWire routes activate only during an active call and tear down automatically when the call ends, the phone disconnects, or the daemon exits.

**Media** and **Calls** also show phone volume streams—adjust a slider and press **Apply** (or **Refresh volume**).

## Clipboard history

Covers this computer across all devices. **Refresh** loads entries, **Search** filters text, **Copy** copies the full text, and **Pin** keeps entries across clears (**Clear history** preserves pinned entries unless **Include pinned entries** is checked).

## Contacts, media, and remote controls

- **Contacts**: search synced names, numbers, and email addresses. Press **Sync** to refresh (requires Android Contacts permission). **Call** pre-fills the number in **Calls** without dialing.
- **Media**: control phone playback and configure [laptop audio](laptop-audio.md) (apps, Phone/Laptop/Both output, player, and quality preset).
- **Remote input**: pointer movement, clicks, scrolling, and text input (up to 512 UTF-8 bytes).
- **Device settings**: run a connection test, set desktop idle behavior (Automatic / Keep awake / Allow sleep), or run allowlisted desktop commands.
