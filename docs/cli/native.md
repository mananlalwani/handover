# Native pairing and phone commands

Commands under `handoverctl native` manage paired Android phones. Peer selectors accept a peer ID or a unique device name.

```sh
handoverctl native peers
handoverctl native pending
handoverctl native pair ID CODE
handoverctl native unpair ID
handoverctl native ping DEVICE
handoverctl native ring DEVICE
handoverctl native lock DEVICE
handoverctl native keep-awake DEVICE [--release]
handoverctl native tethering DEVICE
handoverctl native call DEVICE ACTION [ADDRESS] [--confirm]
```

## Pairing

- **`peers`**: lists trusted peers (ID, name, certificate fingerprint).
- **`pending`**: lists pending pairing requests with their 8-digit verification codes.
- **`pair ID CODE`**: approves a pending request after you verify the 8-digit code matches the phone. The phone must also confirm to complete pairing.
- **`unpair ID`**: revokes trust on Linux (also remove the computer on the phone to prevent reconnect attempts).

## Phone actions

All phone actions queue a request; watch `handoverctl monitor` for Android's result.

- **`ping`**: sends a visible liveness ping.
- **`ring`**: rings and vibrates the phone.
- **`lock`**: locks the phone (requires device-admin permission on Android).
- **`keep-awake [--release]`**: requests or releases the phone's wake lock.
- **`tethering`**: opens tethering settings on the phone.
- **`call DEVICE ACTION [ADDRESS] [--confirm]`**: sends a call action (`answer`, `decline`, `hangup`, `place`). `place` dials a real number and requires `--confirm` (exits `1` without it).

To inspect current call state, use `handoverctl calls DEVICE` (see [CLI reference](handoverctl.md#devices-notifications-calls)).
