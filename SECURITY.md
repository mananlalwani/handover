# Security policy

## Reporting a vulnerability

Do not report security issues in a public GitHub issue. Use GitHub's private
vulnerability reporting for this repository. Include a short description, the
affected revision, reproduction steps that do not contain secrets, and the
impact. If private reporting is unavailable, contact the maintainers privately
before sharing details.

Never include pairing codes, private keys, tokens, cookies, credential bundles,
message contents, notification text, file contents, phone numbers, or sensitive
logs in a public issue, pull request, or discussion.

## Scope

Reports about native TLS and pairing, Android identity and storage, daemon IPC,
backend isolation, secret handling, or sensitive logging are in scope. Reports
about the optional Google Messages integration should include only sanitized
details. Google authentication, pairing keys, and relay credentials stay with
the native helper and desktop credential store and must not be pasted into
this repository.

The daemon and native Google Messages helper communicate through the
[normalized helper contract](docs/gmessages-helper.md). Credentials remain inside
the provider; the daemon validates normalized records and staged attachment paths.

## Security model

Native peers are authenticated with TLS 1.3 and an independently compared
pairing code. A trust record is scoped to one peer certificate. Pairing and
pre-authentication work have elapsed-time limits and a separate capacity bound
from trusted reconnects.

Android remote notification actions use the same privacy policy when advertised
and executed. Actions that require device authentication do not cross the
transport. Content URIs from an exporting app are opened only while the current
or initial activity caller still has read access. MediaStore and legacy download
storage use a bounded aggregate quota with free-space reserve.

Linux file browsing toward a phone is opt-in per peer. Notifications, media,
audio, files, clipboard, and device commands are accepted only on an authenticated
session. Release assets have a published checksum and build provenance
attestation. Android production signing values must exist only in the protected
`android-release` environment. Repository copies bypass its review gate and must
be removed after migration. Dev CI uses a separate key and package.
