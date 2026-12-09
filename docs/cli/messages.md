# Messaging commands

Commands under `handoverctl messages` inspect and control messaging accounts and conversations. Sends return a request ID; delivery and failure updates arrive in `handoverctl monitor`.

Available commands depend on provider capabilities; see [Known limitations](../KNOWN_LIMITATIONS.md).

**Selectors:**
- **Conversation:** `ACCOUNT:THREAD`, or a bare `THREAD` when unambiguous.
- **Message:** `ACCOUNT:THREAD:MESSAGE`, `THREAD:MESSAGE`, or a bare message ID when unambiguous.

```sh
handoverctl messages accounts
handoverctl messages conversations ACCOUNT
handoverctl messages history CONVERSATION [--limit N] [--cursor CURSOR]
handoverctl messages outgoing
handoverctl messages send CONVERSATION TEXT
handoverctl messages send-file CONVERSATION PATH [--caption TEXT]
handoverctl messages reply MESSAGE TEXT
handoverctl messages react MESSAGE EMOJI
handoverctl messages unreact MESSAGE EMOJI
handoverctl messages read CONVERSATION [--message MESSAGE]
handoverctl messages typing CONVERSATION
handoverctl messages delete MESSAGE
handoverctl messages open ACCOUNT ADDRESS...
handoverctl messages login ACCOUNT [--from-file PATH]
handoverctl messages logout ACCOUNT
handoverctl messages sync ACCOUNT
```

## Notes

- **`accounts`**: lists account ID, label, and state (`online`, `pairing`, or `offline`).
- **`history`**: reads saved pages or fetches from the connected service, printing `--cursor CURSOR` when another page is available. See [message storage](../message-storage.md) for limits.
- **`outgoing`**: lists durable send records (no message text or file paths). An `unknown` outcome means the send may have reached the provider and is never retried automatically.
- **`send` / `send-file` / `reply` / `react` / `unreact` / `delete` / `open`**: validate known targets/paths locally and print the accepted request ID. Only own messages can be deleted.
- **`read` / `typing`**: marks a conversation read (optionally up to `--message`) or sends a typing-start ping.
- **`login`**: reads a credential bundle (max 192 KiB raw / 256 KiB encoded) from `--from-file PATH` or stdin—never via argv or logs. For normal setup, use the [browser setup flow](../user-guide.md#browser-setup).
- **`logout`**: revokes access; Google Messages keeps local credentials unless the phone confirms unpairing.
- **`sync`**: asks the messaging service to re-emit authoritative state for the account.
