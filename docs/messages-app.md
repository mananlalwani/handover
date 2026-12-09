# Native Messages app

Launch **Handover Messages**, `handover-messages`, or `handover-control --messages` (from source: `cargo run -p handover-control -- --messages`). Requires GTK 4.10+ and libadwaita 1.4+.

## Using Messages

Pick an account and conversation. Offline accounts keep saved history and drafts; sending requires an online account. Creating brand-new conversations is not currently supported.

- Right-click a message (or open its menu) to copy, reply, or toggle supported reactions. Hover for timestamps; click a quoted message to jump to its context.
- Scroll up to load older messages; **Latest messages** jumps back to the newest.
- Attach up to 10 files (50 MiB each, without a quoted reply) via the attach button, drag and drop, or paste. All uploads finish before sending so a failed upload never sends a partial batch.
- Drafts, attachment selections, and reading position persist through the daemon (see [message storage](message-storage.md) for limits and disabling persistence).
- Uncertain sends never retry automatically—check the conversation before resending. Confirmed failures offer **Retry** or **Edit and resend**.
- Unread, typing, reaction, and delivery labels (`Sent`, `Delivered`, `Read`) reflect service reports rather than local guesses.

| Shortcut | Action |
| --- | --- |
| `Ctrl+K` | Search contacts, conversations, and saved messages |
| `Ctrl+F` | Find in current conversation (`Enter` / `Shift+Enter` for next/previous) |
| `Ctrl+Shift+M` | Enter message selection mode (`Ctrl+A` selects up to 100 loaded messages; `Escape` exits) |
| `Enter` / `Ctrl+Enter` | Send current draft (`Shift+Enter` for newline) |
| `Alt+Up` / `Alt+Down` | Switch conversations |
| `Alt+Left` | Return from message context |

## Organizing and exporting

**Details → Only on this computer** controls pinning, archiving, desktop-alert muting, and local unread reminders. These stay local to this computer and do not modify your phone.

In message selection mode, you can copy up to 100 loaded messages in order or export up to 64 local attachments to a folder.

## Search, links, and media

- `Ctrl+K` and `Ctrl+F` search saved history only (not unfetched messages).
- Click HTTP(S) links to open in your browser, or use **Copy link**.
- Click a local image to open the image viewer (`Ctrl+scroll`/pinch to zoom, drag to pan, arrows to step, `F`/`Ctrl+0` to fit, `Ctrl+S` to save, `Ctrl+O` to open externally, `Escape` to close).
- Extra image formats depend on system pixbuf loaders (`libheif` on Arch or `heif-gdk-pixbuf` on Ubuntu for HEIC/AVIF; `webp-pixbuf-loader` for WebP; `libjxl-gdk-pixbuf` for JPEG XL). Restart after installing loaders.
- Inline audio/video playback requires installed GTK media codecs. **Photos and files** browses the local archive only and does not fetch missing media.

## Account setup and reconnect

Use **Connect Google Messages** from the account menu (installed with `GOOGLE_MESSAGES_SETUP=1`) and follow the [browser setup guide](user-guide.md#browser-setup).

If you opened Google Messages in a web browser, close that tab and choose **Reconnect** from the top-left menu to resume syncing without unpairing or retrying outgoing messages.

## Desktop alerts

`handoverd` posts desktop notifications for new incoming messages automatically when a D-Bus session bus is available (set `HANDOVER_DISABLE_DESKTOP=1` to disable). Startup and recovery snapshots stay silent.

Clicking **Open conversation** or **Reply** opens the conversation directly (without sending). You can also route directly from the CLI:

```sh
handover-messages --account ACCOUNT_ID --conversation CONVERSATION_ID
# Add --reply to focus the composer
```
