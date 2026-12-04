# Laptop audio on the phone

Install the updated Android app and Linux binaries, then pair the devices.
Building the Linux sender requires Rust 1.91 or newer.
The laptop needs `parec` and a running PulseAudio server or `pipewire-pulse`.
On Arch, `parec` comes from `libpulse`; on Ubuntu, from `pulseaudio-utils`.

Connect your Bluetooth headphones to the phone. Start audio from Handover's
desktop Media page or use a device name from `handoverctl devices`:

```sh
handoverctl audio start "Phone"
handoverctl audio status
handoverctl audio stop "Phone"
```

The phone uses Android's current media output and volume. In Laptop audio,
Start stream starts delivery; Pause stream or the notification's Stop audio ends
it without pausing the laptop player. Outputs restore after the last stream
stops. Starting again creates a new stream; duplicate starts keep the active one.
These controls require matching desktop support and keep the control connection active.

Pause / resume controls an MPRIS laptop player through `playerctl` without
ending the stream. Select a player in either app. If it closes, the request
fails without switching players. Automatic uses `playerctld`'s most recently
active player, or the first local player; Handover phone-player proxies are
excluded. Queuing does not confirm playback. No Android media session or
notification playback buttons are added.

Stream intent survives temporary control disconnection, resuming after the phone
reconnects and advertises readiness. Failed sessions retry at most five times,
after 1, 2, 4, 8, and 16 seconds. Thirty seconds of uninterrupted confirmed output
resets the budget. After exhaustion, use Start stream or Retry stream. Manual
stop, unpairing, and daemon shutdown cancel recovery. Restart loses stream intent.

Temporary Android audio-focus loss pauses playback but keeps the receiver;
regaining focus resumes it. With call-state permission, call end also retries
pending focus. Permanent loss may need Start stream. Manual pause removes the
receiver, preventing late callbacks from resuming it. Pauses requested offline
reconcile before resumption; correlated acknowledgements prevent old status
from clearing a newer pause. Stream recovery never issues Play to laptop players,
even when call policy paused them.

## Apps and outputs

Both apps share routing settings, also shown by `handoverctl audio controls`.
Settings apply to every receiving phone, persist across daemon restarts, and do
not start stopped streams.

Choose All apps or select observed audio apps. Start playback and Refresh if an
app is missing. Selections persist when apps stop and return. An empty selection
sends silence; unselected apps keep their laptop outputs.

Choose where selected audio plays:

- Phone sends selected apps to the phone. With All apps selected, Handover also
  saves and mutes the laptop outputs until routing changes or the last stream ends.
- Laptop returns apps to their original laptop outputs. The phone transport
  stays connected and receives silence, so this choice does not pause players.
- Both copies the selected mix to the current laptop output and the phone.
  The two outputs are not synchronized and may echo when heard together.
  Existing laptop mute settings still apply.

A silent virtual output holds the shared mix. Laptop mute and volume do not
affect it; use phone media volume. New streams follow the current app selection.
After the last receiver stops, disconnects, or shuts down, Handover restores
previous app outputs and changed mutes. A private journal restores routing after
crashes. Invalid saved settings fall back to Laptop with no apps selected.

## Automatic silence standby

After 30 seconds of exact digital silence, the sender requests standby from
supporting phones. Status becomes `standby` on acknowledgement. The sender stops
encoding and sending Opus; Android stops playout,
releases audio focus, and releases its low-latency Wi-Fi lock. Capture, WebRTC,
and the paired control connection stay active.

Any nonzero sample wakes playback. Up to 64 recent frames wait for receiver
confirmation; longer interruptions discard older frames. Wake can delay playback
and uses bounded recovery on failure. Pause stream cancels automatic wake.
Older phones and legacy PCM stream continuously.

## Latency and status

Current apps use encrypted WebRTC with 48 kHz stereo Opus. Choose a preset in
the phone app, desktop Media page, or CLI:

```sh
handoverctl audio profile "Phone" balanced
handoverctl audio profile "Phone" music
handoverctl audio profile "Phone" low-delay
```

| Preset | Encoder target | Packet duration | Capture latency request | Discard capture packets older than |
| --- | --- | --- | --- | --- |
| Balanced, the default | 96 kbit/s | 20 ms | 10 ms | 60 ms |
| Music | 160 kbit/s | 20 ms | 10 ms | 100 ms |
| Low delay | 64 kbit/s | 5 ms | 5 ms | 30 ms |

Low delay requests Opus restricted low-delay mode and faster Android jitter-buffer
acceleration. All presets cap capture at three packets. Changing profile restarts
an active stream; rejection preserves the old profile. Legacy PCM supports only
the default. WebRTC handles loss and adaptive buffering.

Android controls whether the requested low-latency Wi-Fi lock takes effect; the
session releases it on exit. Presets do not guarantee audible latency. Bluetooth
adds buffering; use phone speakers or wired headphones for less delay. Wi-Fi
congestion can cause gaps.

`audio start` reports command acceptance. Status and profile selection in both
apps follow daemon reports rather than queue success. `starting` waits for the
phone to confirm its output started and its WebRTC connection is connected.
`streaming` confirms the receiver output is running, not that sound reached the
listener. `reconnecting` means recovery is pending, `suspended` means the receiver
is waiting for audio focus, `failed` means recovery stopped, and `idle` means the
stream was stopped or has not started. Status includes intent, retry count,
profile, failure cause, and a monotonically increasing session-status revision.
Older daemon snapshots leave unknown intent and profile fields absent.

Diagnostics are sampled at most once every two seconds per active session and
sent as current observations, not retained history. Missing values stay
unavailable. They include:

- The selected media path, classified as direct, VPN, relay, or unknown. VPN
  classification requires the selected candidate address to match an observed
  Android VPN interface; IP addresses are not included in diagnostics.
- Network round-trip time, RTP jitter, received/lost packet counters, and recent
  received payload bitrate. The first sample has no bitrate estimate.
- Lifetime-average receiver jitter-buffer delay, calculated from accumulated
  delay and emitted samples. This is receiver buffering, not network latency.
- Configured encoder bitrate target, packet duration, capture drops, and sample
  timestamps. Captured packets dropped by the sender are distinct from network
  packet loss.

Samples are cleared at stream replacement and receiver observations are cleared
on interruption. A recovered local WebRTC path restores Streaming only when the
phone still reports playback. Phone standby, focus loss, and output suspension
remain in effect across local transport recovery. Slow control clients are disconnected when critical state
cannot fit the bounded queue; reconnecting rebuilds their view from current
state. Neither network RTT nor jitter-buffer measurements include Bluetooth,
DAC, headphone buffering, or total audible delay. Those remain unmeasured.

## Listening during a phone call

The Android Laptop audio page offers **Try listening during this call** for an
active stream and a detected phone call. This explicit action allows local
playout while audio focus is unavailable. **Use normal call audio handling**
removes the exception. The exception also clears when the call ends or the stream
is replaced. Call detection requires Phone permission and covers calls reported
by Android telephony, not every third-party calling app.

This does not change call volume, Bluetooth routing, or the microphone. Android
and the headset may still mute media during calls. Starting playout is not proof
that audio is audible. See [Android audio focus](https://developer.android.com/media/optimize/audio-focus).

## Transport and compatibility

Public IPC uses `audio.controls` and `audio.configure` for shared routing, plus
`audio.start`, `audio.stop`, `audio.profile`, and `audio.list` with normalized
device IDs. Clients opt in with `audio.subscribe` and receive `audio_stream_updated` events and a separate
`audio_streams` snapshot when subscribing and after lag recovery. Routing snapshots
include opaque app/player IDs, settings, observation timestamps, availability
flags, and revisions. Clients receive `audio_controls_updated` events and use
`audio.controls` to refresh the observed app/player lists. Configuration changes
patch only the provided fields. A reply confirms routing settings were applied,
not that a player changed or sound reached a listener.

The phone advertises support with `audio_ready` on each authenticated control
session. Current apps include `realtime: true` and `managed: true`, plus a pending
stop request ID when necessary. Managed clients receive normalized `audio_status`
updates and correlated `audio_stream_result` acknowledgments, and send receiver
state and diagnostic reports tied to the current stream ID. Current daemons
include `controls: true` in `audio_status` to advertise the shared routing API.
Phones request routing controls only after observing that flag, preserving
connections to daemons that predate routing controls. Legacy clients do
not receive these additional status frames. Focus recovery, stop acknowledgments,
and receiver diagnostics require the updated Android app. A legacy client's
unreasoned stop frame is treated as a manual stop, so it cannot trigger an
unwanted retry. The desktop sends an
`audio_rtc_offer` containing a fresh stream ID and WebRTC SDP; the phone returns
`audio_rtc_answer` on that same paired TLS connection. The SDP binds WebRTC's
DTLS certificate fingerprints to the existing authenticated peer. SDP, ICE
credentials and audio payloads are never logged. Stale stream IDs are ignored.

WebRTC gathers host ICE candidates for reachable local and VPN interfaces. No
external STUN or TURN service is configured. The devices must have a reachable
UDP path, for example on their LAN or Tailscale network. Audio uses DTLS-SRTP;
control and file traffic keep using the original TLS connection. The Android
peer receives audio only and creates no microphone source.

Apps advertising audio without `realtime` retain the separate TLS 1.3 PCM path.
The desktop requires the active paired certificate and current offered stream
ID on that connection. After `audio_format`, records contain an eight-byte
big-endian monotonic timestamp followed by 1,920 bytes of stereo signed 16-bit
PCM at 48 kHz. This legacy TCP path can stall behind lost packets. Apps predating
audio support do not advertise the capability.

Automated checks cover certificate rejection, stale stream commands, intent
recovery and stop cancellation, suspended negotiation, bounded retries, rejected
profile changes, actual Opus encode/decode for all presets, missing statistics,
route selection, and counter resets.

Platform references: [WebRTC statistics](https://www.w3.org/TR/webrtc-stats/),
[PulseAudio latency control](https://www.freedesktop.org/wiki/Software/PulseAudio/Documentation/Developer/Clients/LatencyControl/),
[PulseAudio null sink](https://www.freedesktop.org/wiki/Software/PulseAudio/Documentation/User/Modules/),
[Android AudioTrack](https://developer.android.com/reference/android/media/AudioTrack),
[Android audio focus](https://developer.android.com/media/optimize/audio-focus),
and [Android Wi-Fi locks](https://developer.android.com/reference/android/net/wifi/WifiManager#WIFI_MODE_FULL_LOW_LATENCY).
