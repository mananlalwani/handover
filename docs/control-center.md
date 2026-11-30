# Native control center

Launch **Handover**, `handover-control`, or `handover-gui`. Use
`handover-gui --qml` for the Quickshell client and `handover-gui --send` for
the send picker. Install matching binaries through `make install-user` or the
release installer. GTK 4.10 and libadwaita 1.4 or newer are required.

Controls follow daemon reports. Command acceptance does not confirm a phone
state change. A lost reply leaves the outcome unknown; check the phone before
retrying. The app never retries mutations automatically.

## Phone and task views

Select a phone with the phone-name menu, or choose All devices. One connected,
paired phone is selected automatically. Disconnection disables phone controls;
offline battery values are labeled last known.

Phone contains ring, lock, keep-awake, hotspot, and remote-input controls.
Device settings contains pairing and desktop settings. Messages opens the
separate Messages app. Files contains transfers and phone folders.

## Devices and pairing

In Device settings, press Refresh after connecting from Android. Compare the
eight-digit codes, check that they match, and approve. Reading a request does
not approve it. Forget device requires confirmation and removes trust, requiring
new pairing. Expand details for fingerprints and manual connection help.

## Notifications

Search current notifications by app; All devices also identifies the phone.
Dismiss appears only for clearable notifications. Actions and Reply appear only
when supported by the phone. Choose which apps forward notifications in
Android's Notifications page.

In Reply, Enter adds a newline and Send reply submits. Drafts survive notification
updates, disconnection, and closing the editor. Reply drafts recovers or discards
them; removed notifications cannot receive replies. Closing Handover asks before
discarding drafts. A lost reply keeps the text. Acceptance clears the draft
without confirming delivery or dismissing the notification.

The control center does not create desktop popups.

## Files, links, and clipboard

Choose Send file, Choose files, or drop files into the window. Review up to eight
files, choose a connected phone, then Send. Each file is tracked separately;
names and bytes are preserved. Duplicate selections are ignored. An oversized
selection is rejected without partially adding it.

Selections belong to the window. Closing with unsent, submitting, or unconfirmed
files asks before discarding them. Removing a row or closing the window does not
cancel a submitted transfer. Remove old rows to make room for more files.

Send link and Send clipboard text also require review before Send. File and link
controls require the phone's sharing capability; the daemon validates resources.

Transfer history survives window closure but clears on daemon restart. Completed
incoming files offer Open containing folder. Received files and URLs never open
automatically.

## Phone folders

In Files > On phone, choose a folder or enter a relative path to request a
listing. Opening the tab alone does not browse. Changing phones resets the path;
Load more requests the next page.

Enable sharing in Android's Files & commands page:

- Share all phone storage requires Android 11 or newer and all-files access.
  Linux then lists Internal storage and mounted removable volumes.
- Share one folder uses a persisted system folder-picker read grant and also
  supports older Android versions.
- Stop sharing immediately disables either mode. Revoking all-files permission
  stops broad access. Switching modes invalidates pending requests for the old root.

Access is read-only. Android still blocks private app data and protected system
files. See [Android's all-files access rules](https://developer.android.com/training/data-storage/manage-all-files).

Download a file or folder, or select up to 32 entries together. Matching builds
preserve folder structure, empty folders, names, and bytes. Limits are 8 GiB per
file, 10,000 folder entries, 16 GiB of reserved partial data, and two concurrent
downloads. Older phones support single files up to 100 MiB.

Progress covers preparation, transfer, and verification. Saved means the result
is ready in Downloads/Handover. Cancel removes partial data. Disconnects and
timeouts pause downloads; reconnect and press Resume. Closing the window leaves
downloads running. Requests never resume automatically.

## Calls

Answer, Decline, Hang up, and Call require reported phone support. Call accepts
ordinary phone numbers. Dial text survives updates. Commands carry the displayed
call generation, so a changed call rejects a stale request. Use matching client
and daemon builds. Acceptance does not confirm a connected call.

For laptop call audio, pair the phone through Linux Bluetooth, then select its
connected endpoint, a microphone, and speakers in Calls. Use laptop for calls
arms that selection. PipeWire routes start only during that phone's reported
active call; Waiting for call leaves the microphone off. Stop using laptop,
call end, disconnection, and daemon exit stop the routes. Global audio defaults
stay unchanged. The previous Bluetooth profile is restored when safe; a private
journal retries interrupted restoration. Daemon restart never arms a microphone.
Routing status confirms active links, not audible phone output.

Media and Calls show reported phone volume streams. Adjust a slider and press
Apply; the level changes only after a phone report. Refresh volume requests one.

## Clipboard history

Clipboard history covers this computer across all devices. Refresh loads it;
Search filters text, Copy copies the complete entry, and Pin keeps it. Pinning
and clearing reload daemon state. Clear history asks first and preserves pins
unless Include pinned entries is checked.

Disconnection disables history changes but leaves loaded text available to copy.
Turn on or Turn off changes mirroring; opening the page does not change it.

## Contacts and media

Contacts searches synced names, numbers, and email addresses. Select a connected
phone and Sync to request an update; Android Contacts permission is required.
Copy copies an address. Call opens its number in Calls for review without dialing.

Media provides supported phone playback controls and [laptop audio](laptop-audio.md).
For laptop audio, choose sources, Phone/Laptop/Both output, players, and quality.
Apply submits routing changes. Status and diagnostics follow sender and receiver
reports.

## Remote input and desktop tools

Phone's Remote input supports pointer movement, clicks, scrolling, and text up
to 512 UTF-8 bytes. A lost reply retains the text draft.

Device settings offers a connection test, Desktop behavior, and Configured
commands. Desktop behavior requests Automatic, Keep desktop awake, or Allow
desktop sleep; it does not observe actual inhibition. Commands runs only a
reported allowlist name and shows the returned result and exit code.

## Device names

Under a trusted device, edit Name in Handover and Save name. The local nickname
works offline and survives reconnects and daemon restarts. Use phone name
removes it. This changes desktop names and alerts, not the phone's identity.
