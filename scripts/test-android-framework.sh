#!/usr/bin/env bash
set -euo pipefail

# The emulator action invokes each input line in a fresh shell. Keep the
# directory, retries, and report validation in this single process.
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../android"
permission="${1:?Expected denied or granted}"
appops_mode="$(python3 ../scripts/android-workflow-validation.py appops "$permission")"

adb shell settings put secure show_ime_with_hard_keyboard 1
adb shell input keyevent 82
./gradlew assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
for attempt in 1 2 3 4 5 6 7 8 9 10; do
    if adb shell cmd appops set --uid org.handover.android MANAGE_EXTERNAL_STORAGE "$appops_mode"; then
        break
    fi
    test "$attempt" -lt 10
    sleep 1
done
./gradlew connectedDebugAndroidTest
python3 ../scripts/android-workflow-validation.py instrumentation "$permission" \
    app/build/outputs/androidTest-results/connected/debug

if [[ "$permission" == granted && "${2:-}" == --security ]]; then
    bash ../scripts/test-android-security.sh
fi
