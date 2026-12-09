# Handover roadmap

## Direction

Integrate Android capabilities cleanly into Linux desktops—notifications, media controls, files, clipboard, audio, remote desktop, calls, contacts, and messaging—backed by a single daemon and a public local IPC contract.

Current gaps are tracked in [Known limitations](docs/KNOWN_LIMITATIONS.md). New Google Messages protocol operations require first-party [protocol evidence](google-messages/protocol-evidence.md) before implementation.

## Versioning

Handover stays on `0.x` while public interfaces may still change. `1.0` marks a stable public contract for users and external clients.
