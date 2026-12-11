#!/bin/sh
# Run the isolated TLS checks that require a live listener or a Dev build.
set -eu
cd "$(dirname "$0")/.."
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT
printf '%s' 'synthetic dev apk' >"$fixture/handover-dev.apk"
printf '%s\n' '{"version_code":123,"commit":"abc123","built_at":"2026-11-22T00:00:00Z"}' >"$fixture/build.json"

run_tls_test() {
    cargo test --locked -p handover-native --test tls_pairing "$1" -- --ignored --exact >"$fixture/result" || {
        cat "$fixture/result"
        exit 1
    }
    grep -Fx "test $1 ... ok" "$fixture/result"
}

HANDOVER_CHANNEL=stable run_tls_test hostile_pre_auth_connections_are_bounded
HANDOVER_CHANNEL=dev HANDOVER_DEV_BUILD_DIR="$fixture" run_tls_test dev_peer_pulls_the_latest_immutable_build_over_paired_tls
