# Handover roadmap

## Current direction

Bring Android capabilities into Linux launchers, file managers, browsers,
notifications, media controls, and shell panels. Activity handoff and draft
continuation can build on these services.

First-party Messages, Calls, or Contacts apps are useful where a shell panel is
insufficient. They remain replaceable clients of the same public IPC.

Current gaps are listed in [known limitations](docs/KNOWN_LIMITATIONS.md).
Google Messages operations need first-party [protocol evidence](google-messages/protocol-evidence.md)
before implementation.

## Versioning

Handover remains on `0.x` while public interfaces may change. Version `1.0` means
users and integrators can depend on the documented public behavior. Milestone
completion does not itself determine release numbers.
