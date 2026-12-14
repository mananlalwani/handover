# Profiling Handover

## Desktop

Run `./scripts/trace-handover.py /tmp/handover-profile` from the repository root.
The script uses the same dependencies as the Control Center and Messages GTK tests
and runs each fixture in its own temporary profile, Xvfb display and D-Bus session.
It uses synthetic data and does not connect to a running Handover service.

Open `desktop.json` in Perfetto and compare the samples in `summary.csv`.
Each fixture starts at time zero in its own process lane. The second lane shows
test waits and outer measurements. They overlap UI work. Do not sum them.
A wait includes GTK event processing, test polling, timers and fake IPC delays.
Use the emoji first paint span for the first GTK paint cycle after opening the picker.
It does not measure display scanout.

The large fixture warms each screen once and records seven synchronous refreshes.
It includes 100 notifications, 5,000 contacts, 100 clipboard entries and phone
folders of 50, 500 and 1,000 files. Offscreen work that happens during scrolling
is outside those refresh spans. The fixture also checks that the final file
becomes accessible and the first rows return when scrolling back.
The Messages fixture adds 426 chats, updates 100 and scrolls to a distant chat.
The sidebar renders immediately after the cached switching wait and inside the
coalesced update wait correspond to those workloads.

Compare the same build profile and display settings with other heavy work stopped.
The default uses unoptimized test binaries. Repeat runs before drawing conclusions
about small differences. Keep span names free of device identifiers and content.

## Android

Use a fresh, unpaired Android emulator with the debug APK. For the same workload,
use API 35 x86_64, software rendering, 1080 × 2160 and density 420.
Set `SERIAL` to the disposable emulator serial. Start recording in one terminal.

```sh
adb -s "$SERIAL" shell perfetto -o /data/misc/perfetto-traces/handover.trace \
  -t 30s -b 32mb -a org.handover.android sched freq am wm gfx view input binder_driver dalvik
adb -s "$SERIAL" pull /data/misc/perfetto-traces/handover.trace android.perfetto-trace
```

In another terminal, run five cold launches and inspect the median of the
`TotalTime` values. Compare process-cold launches separately from first install.

```sh
for i in 1 2 3 4 5; do
  adb -s "$SERIAL" shell am start -S -W -n org.handover.android/.MainActivity
  sleep 0.5
done
adb -s "$SERIAL" shell dumpsys gfxinfo org.handover.android reset
```

Open Notifications, go back, open Contacts and go back. Repeat three times.
Run `adb -s "$SERIAL" shell dumpsys gfxinfo org.handover.android framestats`.
Inspect the app thread and the `Handover.home` and `Handover.notificationRows`
sections in Perfetto. The emulator is useful for catching regressions, but its
frame times and memory use should not be extrapolated to physical phones.

### Notification picker

On an unpaired emulator, open Notifications, wait for the app rows, go back and
repeat five times without restarting the process. In the Android trace compare
`Handover.notificationApps` on the worker thread for the first and later visits.
It measures package discovery, label lookup, sorting and any required icon loads.
It excludes page layout and painting. The first visit loads icons while later
visits can reuse them.

For a cold comparison, restart the app for each visit and alternate builds.
Measure from the first touch event on Notifications to the end of the first
`Handover.notificationRows` span, then to the end of the last span. These measure
row construction. Inspect the corresponding frame timeline separately to see
when the results reached the display. Keep the launcher apps, notification
senders and search text the same across runs.
