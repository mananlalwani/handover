# Security policy

## Reporting a vulnerability

Do not report security issues in a public GitHub issue. Use GitHub's private vulnerability reporting for this repository with a short description, affected revision, sanitized reproduction steps, and impact.

Never post pairing codes, private keys, tokens, cookies, credential bundles, message contents, notification text, file contents, phone numbers, or sensitive logs in a public issue, PR, or discussion.

## Scope

In scope: native TLS and pairing, Android identity and storage, daemon IPC, backend isolation, secret handling, and sensitive logging. For Google Messages issues, include only sanitized details—authentication, pairing keys, and relay credentials stay in the built-in client and desktop credential store.

`handoverd` and the in-process Google Messages service communicate across the [normalized service contract](docs/gmessages-helper.md), where credentials stay below the boundary and the daemon validates normalized records and staged attachment paths.

## Security model

- **Transport & pairing:** Native peers authenticate with TLS 1.3 and an independently compared 8-digit pairing code. Trust records pin one peer certificate. Pre-auth and pairing work have separate time and capacity bounds from trusted reconnects.
- **Android protections:** On Android 12 and later, Handover excludes notification actions marked as requiring authentication. Other actions may remain visible while the phone is locked. Handover checks the current lock state before sending an action or reply. Exported content URIs are opened only while the caller retains read access. Received downloads enforce bounded quotas with a free-space reserve.
- **Desktop protections:** Linux desktop file browsing is opt-in per peer. Device commands require an authenticated session.
- **Release integrity:** Release assets publish `SHA256SUMS` and GitHub build provenance attestations. Production Android signing keys live only in the protected `android-release` environment; Dev CI uses a separate key and package.

## Desktop trust boundary

Handover trusts the Linux user session. The daemon accepts IPC through a socket with mode `0600` inside a directory with mode `0700`. These permissions separate users. Programs running as the same user can access the socket and private files, including locally saved messages and attachments. Treat programs with access to your unlocked desktop keyring as trusted. Use separate Linux accounts for users who need separate message histories.

Google Messages runs inside the daemon. A locked or unavailable Secret Service prevents loading stored credentials for a new session. Locking the keyring does not revoke an active session. Handover retains credentials if the phone cannot confirm unpairing. Retry logout when the phone is reachable and check that it completes.

## Release checks

The release workflow runs the native and daemon tests for pairing, permission revocation, file access and remote input consent. It also tests credentials in a private keyring, checks Rust dependencies with cargo-deny and runs Android unit tests before signing.

Signing and publication require the Android framework workflow to pass for the release commit with storage permission both denied and granted. Before upload, `scripts/verify-production-apk.py` checks the finished APK signature, package, version name and version code. Its SHA-256 certificate pin matches the attested v0.5.2 and v0.5.3 releases. Review any signer change separately and verify upgrade compatibility before changing that pin.

Gradle verifies downloaded artifacts against SHA-256 hashes in `android/gradle/verification-metadata.xml`. When changing dependencies, review new hashes against trusted upstream artifacts before committing them. CI and release builds re-download the artifacts from Google Maven and Maven Central. They check the hashes and compare the digest of the ordered URL and checksum report with `android/gradle/verified-origins.sha256`. The [upstream report](android/gradle/verified-origins.txt) records each verified URL and checksum. CI compares it with fresh downloads.

For dependency changes, run `python3 scripts/verify-gradle-origin.py --report > origins.txt`. Compare the report with the checked-in inventory. After reviewing changed coordinates and sources, copy it to `android/gradle/verified-origins.txt` and update the receipt with `sha256sum origins.txt | cut -d " " -f1 > android/gradle/verified-origins.sha256`. Record the independent reviewer and approval in the pull request. The initial inventory still needs that approval. The receipt detects changes to the reviewed inventory. It cannot authenticate an upstream publisher whose repository has been compromised.

Run the Android advisory check locally with these commands.

```sh
./android/gradlew -p android :app:writeReleaseDependencies
python3 scripts/check-android-advisories.py
```

The check sends Maven coordinates and versions to OSV. Any match in the Gradle inventory blocks publication, including matches on build tools and test dependencies. The report counts release runtime matches separately. A failed query or missing runtime inventory blocks publication.

The Linux installer verifies the archive against the GitHub release workflow and tag before extraction. The release workflow publishes a versioned installer with its own checksum and attestation. Follow the [verified installation instructions](README.md#linux) before running any downloaded code.

Run `sh scripts/test-native-security.sh` for the isolated TLS admission and paired Dev update tests. CI and release builds run both checks.

On a fresh, disposable Android 14 or 15 emulator, run `bash scripts/test-android-framework.sh granted --security` with `ANDROID_HOME` set. This changes the emulator's keyboard, accessibility and storage settings. The additional CI checks exercise approved remote input, reject an update for the wrong package or signer, and verify that an in-place Dev update preserves device identity. They generate temporary signing keys. Rebuild the Dev APK with your usual key before using it outside the emulator.
