#!/bin/bash
# Installs many small apps, then times the app list and a restore, before and after, in turns.
A="adb -s emulator-5554"
chmod +x test-programs/*
$A wait-for-device; sleep 5
until $A shell pm path android 2>/dev/null | grep -q package && $A shell 'touch /sdcard/.r && rm /sdcard/.r'; do sleep 3; done
$A shell id
n=0; for apk in apks/*.apk; do $A install "$apk" >/dev/null 2>&1 && n=$((n+1)); done; echo "installed $n apps"
$A shell pm list packages -3 -f | head -3
echo "pm path, 10 times in one shell:"; time $A shell 'for i in 1 2 3 4 5 6 7 8 9 10; do pm path org.hunt.app1 >/dev/null; done'
echo "pm list -f, once:"; time $A shell 'pm list packages -3 -f --user 0 | wc -l'
for round in 1 2; do for v in before after; do
  HUNT=$v ./test-programs/$v --ignored --nocapture --test-threads=1 hunt_two_ 2>&1 | grep -E "HUNT|panicked|assert|test result"
done; done
exit 0
