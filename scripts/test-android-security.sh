#!/usr/bin/env bash
# Only for disposable CI emulators. This changes the active IME and accessibility settings.
set -euo pipefail
cd "$(dirname "$0")/../android"
[[ "$(adb get-serialno)" == emulator-* && "$(adb shell getprop ro.kernel.qemu)" == 1 ]]
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
apk=app/build/outputs/apk
package=org.handover.android

run_case() {
    local target=$1 class=$2 method=$3
    adb shell am instrument -w -e class "$package.$class#$method" \
        "$target.test/androidx.test.runner.AndroidJUnitRunner" >"$tmp/result"
    # The runner reports OK even for failed assumptions. Require the pass marker too.
    if ! grep -Fx "$package.$class:." "$tmp/result"; then
        echo "Instrumentation failed or skipped $class.$method" >&2
        grep -E '^(Tests run:|[[:space:]]+at org.handover.android)' "$tmp/result" >&2 || true
        exit 1
    fi
    grep -Fx 'OK (1 test)' "$tmp/result"
}

./gradlew assembleDebug assembleDebugAndroidTest
adb install -r "$apk/debug/app-debug.apk"
adb install -r "$apk/androidTest/debug/app-debug-androidTest.apk"
adb shell ime enable "$package/.RemoteKeyboard"
adb shell ime set "$package/.RemoteKeyboard"
adb shell settings delete secure enabled_accessibility_services
adb shell settings put secure enabled_accessibility_services "$package/$package.RemotePhoneInputService"
# Wait for the initial bind before instrumentation restarts the application.
for attempt in {1..20}; do
    if adb shell dumpsys activity services "$package/.RemotePhoneInputService" | grep -F 'received=true hasBound=true'; then
        break
    fi
    test "$attempt" -lt 20
    sleep 0.5
done
run_case "$package" RemotePhoneControlInstrumentedTest approvedSessionTypesTextAndDispatchesTwoFingerGestures

# Use throwaway signing identities. No production or persistent Dev keys are required.
generate_key() {
    keytool -genkeypair -keystore "$1" -alias handover-dev -storepass android \
        -keypass android -keyalg RSA -dname CN=fixture -validity 1
}
export HANDOVER_DEV_KEYSTORE="$tmp/dev.jks"
generate_key "$HANDOVER_DEV_KEYSTORE"
generate_key "$tmp/other.jks"
dev=$package.dev
HANDOVER_DEV_VERSION_CODE=1 ./gradlew -PhandoverTestBuildType=dev assembleDev assembleDevAndroidTest
adb install "$apk/dev/app-dev.apk"
adb install "$apk/androidTest/dev/app-dev-androidTest.apk"
HANDOVER_DEV_VERSION_CODE=2 ./gradlew assembleDev
cp "$apk/dev/app-dev.apk" "$tmp/candidate.apk"
cp "$apk/debug/app-debug.apk" "$tmp/stable.apk"
signer=$(find "${ANDROID_HOME:?}/build-tools" -name apksigner | sort -V | tail -1)
"$signer" sign --ks "$tmp/other.jks" --ks-pass pass:android \
    --out "$tmp/wrong-key.apk" "$tmp/candidate.apk"
adb shell run-as "$dev" mkdir -p files/updates
for file in stable.apk wrong-key.apk candidate.apk; do
    adb shell -T "run-as $dev sh -c 'cat >files/updates/$file'" <"$tmp/$file"
done
run_case "$dev" DevUpdateInstrumentedTest verifiesDevUpdatesAndPreservesTheDeviceIdentity
adb install -r "$tmp/candidate.apk"
run_case "$dev" DevUpdateInstrumentedTest identitySurvivesAnInPlaceUpdate
