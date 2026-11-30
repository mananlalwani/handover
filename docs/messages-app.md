# Native Messages app

Launch `handover-messages` or Handover Messages from the application launcher.
Source builds can use `cargo run -p handover-messages`. Install matching binaries;
GTK 4.10 and libadwaita 1.4 or newer are required.

## Start and use

Choose an account and conversation. Offline accounts retain saved history and
drafts; sending requires reported connectivity and capabilities. New-conversation
creation is unavailable.

Quickshell offers Open Handover Messages when it finds the executable in
`~/.local/bin`, beside `handover-gui`, or in `PATH`. Use QML fallback remains
available. Install Handover Messages copies an executable selected from a release
or local build to `~/.local/bin` and adds a user launcher. It requires Python 3
and already-installed GTK/libadwaita dependencies; it does not restart the daemon
or change pairing. Failed launches leave the fallback available.

Accounts filters conversations; Details shows participants and account information.
Right-click a message or open its actions to copy, reply, or change supported
reactions. Hover for timestamps. Click a quote to open the original message's
saved context, requesting it if needed.

Scroll upward for older messages; your reading position stays in place. Failed
loads offer Retry. Latest messages returns to the newest messages. Saved
continuations let restored positions and search results load older history.
An indicator counts new messages while reading older history; select it to jump
to the newest. First unread and an unread divider require a saved read position.

Add attachments with the button, drag and drop, or paste. Each message supports
up to ten files of 50 MiB each, without a quoted reply. Removing files preserves
the caption. All uploads finish before one message is submitted; a failed upload
sends no partial group.

Drafts, attachment selections, and reading position persist through the daemon.
A revision conflict requires reloading the saved draft. Closing with unsaved
edits offers to keep the window open or discard them. See [message storage](message-storage.md)
for limits and disabling persistence.

Pending or uncertain sends never retry automatically. Check the conversation
before sending again. Retry a confirmed failure or choose Keep editing to recover
the draft. Edit and resend restores failed text for review without sending it.

Unread, typing, reactions, and delivery labels follow service reports. Acceptance
is not delivery; Sent, Delivered, and Read need later evidence. Missing unread
state may mean unknown. When supported, focusing the newest messages requests
mark-read; reading older history does not. The unread dot changes only on a
service report.

| Shortcut | Action |
| --- | --- |
| Ctrl+K | Search contacts, conversations, and saved messages |
| Enter / Down in global search | Open / focus the first result |
| Ctrl+Shift+M | Select messages |
| Ctrl+A in selection mode | Select up to 100 loaded messages |
| Escape in selection mode | Finish selection |
| Ctrl+F | Find within the current conversation |
| Enter / Shift+Enter in Find | Next / previous match |
| Enter or Ctrl+Enter | Send the current draft |
| Shift+Enter in the composer | Insert a new line |
| Alt+Up or Alt+Down | Move between conversations |
| Alt+Left | Return from message context |

## Organizing conversations

Details > Only on this computer controls pinning, archiving, desktop-alert muting,
and local unread reminders. These persist in the daemon workspace, or only for
the daemon session when persistence is disabled. They do not change phone state.

Pins sort first. Filters offer Chats, Unread, Archived, and All conversations;
search includes archived chats. A local unread reminder clears when you leave
and reopen the conversation. Muting affects only Handover desktop message alerts.

Select messages from the main menu or a message's actions. Copy up to 100 loaded
messages in conversation order, including senders, text, and attachment names.
Changing conversations ends selection. Save files exports up to 64 local
attachments to a chosen folder and reports saved, skipped, and failed files.
Missing files are skipped.

## Search, links, and saving files

Ctrl+F searches the conversation's saved history. Ctrl+K searches contacts,
conversations, participant addresses, and saved text. Results open saved context;
Alt+Left returns to your previous position. Contact results copy an address or
open an existing conversation. Search cannot find unfetched messages.

Click HTTP/HTTPS links to open the browser, or use Copy link. Save attachment as,
image-viewer Save as, and Photos and files save local copies. They never download
missing media.

## Images, audio, video, and contact pictures

Click a local image to open the viewer. Ctrl+scroll or pinch zooms; drag pans;
arrows move between images. F or Ctrl+0 fits, Ctrl+S saves, Ctrl+O opens externally,
and Escape closes. Unsupported local images can still be saved or opened externally.
Animations show still previews; the raster viewer does not support SVG.

Image formats depend on system loaders. HEIC/HEIF and AVIF need `libheif` on Arch,
or `heif-gdk-pixbuf`, `libheif-plugin-libde265`, and `libheif-plugin-aomdec` on
Ubuntu. WebP uses `webp-pixbuf-loader`; JPEG XL uses `libjxl-gdk-pixbuf` where
available. Restart after installing loaders.

Photos and files browses the local archive, not a complete provider media library.
Audio/video needs installed codecs and an explicit Play. Contact pictures come
from synced contacts, not fetched phone profile photos.

## Account setup

Use the account menu's optional setup dialog, installed with
`make install-user GOOGLE_MESSAGES_SETUP=1`. Follow the [browser setup guide](user-guide.md#browser-setup).
Existing accounts need no new setup for this app. Saved credentials alone do
not confirm connectivity.

After using Google Messages in a browser, close its tab and choose Reconnect
from the top-left menu. It syncs the selected conversation's account, the account
filter if no conversation is selected, or all known accounts for All accounts.
Connectivity updates from daemon reports. Reconnect neither unpairs nor retries
outgoing messages.

## Desktop alerts

Enable the optional bridge:

```sh
systemctl --user enable --now handover-desktop.service
```

New incoming messages can notify; startup and recovery snapshots remain silent.
Open conversation and Reply open the native app without sending; Reply focuses
the composer after loading its draft. Direct routing requires both scoped IDs:

```sh
handover-messages --account ACCOUNT_ID --conversation CONVERSATION_ID
# Add --reply to focus its composer without sending.
```

The window title and supported LauncherEntry badges count unread conversations,
including local reminders and muted conversations. Disconnection clears the badge;
reconnection rebuilds it. Repeated launches route to the running app. Reconnection
rebuilds views from daemon snapshots without replaying sends.
