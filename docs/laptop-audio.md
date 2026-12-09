# Laptop audio on the phone

Stream your Linux laptop's audio to your paired Android phone over encrypted WebRTC (48 kHz stereo Opus).

## Requirements

- Linux needs `parec` and a running PulseAudio or `pipewire-pulse` server (`libpulse` on Arch, `pulseaudio-utils` on Ubuntu).
- Both devices need a reachable UDP path (LAN or Tailscale). No external STUN/TURN server is used.

## Start and stop

Connect headphones to your phone, then start streaming from Handover's desktop **Media** page or the CLI:

```sh
handoverctl audio start "Phone"
handoverctl audio status
handoverctl audio stop "Phone"
```

- **Start stream** / **Pause stream** (or the Android notification's **Stop audio**) starts and stops delivery without pausing laptop media players.
- **Pause / resume** controls an MPRIS laptop player via `playerctl` without ending the stream.
- Stream intent survives temporary disconnects and retries up to 5 times (1, 2, 4, 8, 16 s backoff). Manual stop, unpairing, or daemon exit cancels recovery.
- Temporary Android audio-focus loss pauses playback and resumes when focus returns.

## Apps and outputs

Routing settings are shared across devices (also visible via `handoverctl audio controls`) and persist across daemon restarts.

Choose **All apps** or pick specific running audio apps, then choose where selected audio plays:

- **Phone**: sends selected apps to the phone (with **All apps**, laptop outputs are muted until routing changes or the stream stops).
- **Laptop**: returns apps to their laptop outputs while keeping the phone stream connected (sending silence).
- **Both**: plays on both laptop and phone (outputs are not synchronized and may echo).

When the last stream stops or disconnects, Handover restores previous app outputs and mute states (backed by a crash-recovery journal).

## Silence standby

After 30 seconds of digital silence, the sender puts playback into `standby`: Opus encoding pauses and Android releases audio focus and its low-latency Wi-Fi lock while keeping the connection alive. Any nonzero audio wakes playback automatically.

## Quality presets

Switch presets from either app or the CLI (changing presets restarts an active stream):

```sh
handoverctl audio profile "Phone" balanced
handoverctl audio profile "Phone" music
handoverctl audio profile "Phone" low-delay
```

| Preset | Bitrate | Packet duration | Capture latency | Drop packets older than |
| --- | --- | --- | --- | --- |
| `balanced` (default) | 96 kbit/s | 20 ms | 10 ms | 60 ms |
| `music` | 160 kbit/s | 20 ms | 10 ms | 100 ms |
| `low-delay` | 64 kbit/s | 5 ms | 5 ms | 30 ms |

Bluetooth headphones add their own buffering; wired headphones or phone speakers give lower delay.

## Listening during a phone call

When a phone call is active, Android's **Laptop audio** page offers **Try listening during this call** to opt in to local playback despite lost audio focus (**Use normal call audio handling** reverts it; it also clears when the call ends or the stream restarts). This requires Android Phone permission and does not change call audio, Bluetooth routing, or the microphone. Android or your headset may still mute media during calls.

## Status and diagnostics

Stream states reported by `handoverd`: `idle`, `starting`, `streaming`, `standby`, `reconnecting`, `suspended` (waiting for audio focus), and `failed`.

Active sessions sample diagnostics at most every 2 seconds (no history retained): media path (`direct`, `vpn`, `relay`, `unknown`), RTT, RTP jitter, packet loss/counts, payload bitrate, receiver jitter-buffer delay, and sender capture drops. These do not include Bluetooth or DAC buffering.
