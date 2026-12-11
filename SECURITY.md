# Security policy

## Reporting a vulnerability

Do not report security issues in a public GitHub issue. Use GitHub's private vulnerability reporting for this repository with a short description, affected revision, sanitized reproduction steps, and impact.

Never post pairing codes, private keys, tokens, cookies, credential bundles, message contents, notification text, file contents, phone numbers, or sensitive logs in a public issue, PR, or discussion.

## Scope

In scope: native TLS and pairing, Android identity and storage, daemon IPC, backend isolation, secret handling, and sensitive logging. For Google Messages issues, include only sanitized details—authentication, pairing keys, and relay credentials stay in the built-in client and desktop credential store.

`handoverd` and the in-process Google Messages service communicate across the [normalized service contract](docs/gmessages-helper.md), where credentials stay below the boundary and the daemon validates normalized records and staged attachment paths.

## Security model

- **Transport & pairing:** Native peers authenticate with TLS 1.3 and an independently compared 8-digit pairing code. Trust records pin one peer certificate. Pre-auth and pairing work have separate time and capacity bounds from trusted reconnects.
- **Android protections:** Remote notification actions enforce the same lock-screen and authentication policy when advertised and executed. Exported content URIs are opened only while the caller retains read access. Received downloads enforce bounded quotas with a free-space reserve.
- **Desktop protections:** Linux desktop file browsing is opt-in per peer. Device commands require an authenticated session.
- **Release integrity:** Release assets publish `SHA256SUMS` and GitHub build provenance attestations. Production Android signing keys live only in the protected `android-release` environment; Dev CI uses a separate key and package.

## Release checks

The release workflow runs the native and daemon tests for pairing, permission revocation, file access and remote input consent. It also tests credentials in a private keyring, checks Rust dependencies with cargo-deny and runs Android unit tests before signing.

Gradle verifies downloaded artifacts against SHA-256 hashes in `android/gradle/verification-metadata.xml`. When changing dependencies, review new hashes against trusted upstream artifacts before committing them. Keep verification enabled in CI.

Run the Android advisory check locally with these commands.

```sh
./android/gradlew -p android :app:writeReleaseDependencies
python3 scripts/check-android-advisories.py
```

The check sends Maven coordinates and versions to OSV. Any match in the Gradle inventory blocks publication, including matches on build tools and test dependencies. The report counts release runtime matches separately. A failed query or missing runtime inventory blocks publication.

The Linux installer verifies the archive against the GitHub release workflow and tag before extraction. The initial installer script itself comes from the repository's main branch. Review it before running it if you need to verify the bootstrap step separately.

Run `sh scripts/test-native-security.sh` for the isolated TLS admission and paired Dev update tests. CI and release builds run both checks.

On a fresh, disposable Android 15 emulator, run `bash scripts/test-android-framework.sh granted --security` with `ANDROID_HOME` set. This changes the emulator's keyboard, accessibility and storage settings. The additional CI checks exercise approved remote input, reject an update for the wrong package or signer, and verify that an in-place Dev update preserves device identity. They generate temporary signing keys. Rebuild the Dev APK with your usual key before using it outside the emulator.
