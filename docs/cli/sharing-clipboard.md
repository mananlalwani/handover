# Sharing, clipboard, and desktop commands

## Sharing and notifications

```sh
handoverctl send-url DEVICE URL
handoverctl send-file DEVICE PATH
handoverctl cancel-share DEVICE TRANSFER_ID
handoverctl notify DEVICE APP TITLE BODY
```

- **`send-url` / `send-file`**: queues a URL or local file transfer and prints its transfer ID. Watch `handoverctl monitor` for the receiver's result.
- **`cancel-share`**: cancels a queued transfer before streaming starts.
- **`notify`**: sends a notification to a paired phone.

## Clipboard

```sh
handoverctl clipboard DEVICE [TEXT]
handoverctl clipboard-mirror on|off|status
handoverctl clipboard-history list|save|pin|unpin|copy|clear
```

- **`clipboard`**: sends `TEXT` (or the current Wayland clipboard if omitted) to the phone (max 32 KiB).
- **`clipboard-mirror`**: toggles Linux-to-phone background text mirroring (off by default).
- **`clipboard-history`**: manages phone-to-Linux clipboard history (`list`, `save TEXT`, `pin ID`, `unpin ID`, `copy ID`, `clear [--all]`). `clear` keeps pinned entries unless `--all` is passed.

## Desktop idle and custom commands

```sh
handoverctl screensaver inhibit|release|follow
handoverctl custom list
handoverctl custom run NAME
```

- **`screensaver`**: overrides desktop idle inhibition (`inhibit`, `release`, or `follow` for automatic policy).
- **`custom`**: lists or runs allowlisted desktop commands with fixed arguments and no shell, printing acceptance, exit code, and any error detail.
