#!/bin/bash
# Seeds the emulator, then times the app before and after, twice, in turns.
A="adb -s emulator-5554"
chmod +x test-programs/*
$A wait-for-device; $A root; sleep 5; $A wait-for-device
$A push hunt/seed.sh /data/local/tmp/seed.sh; time $A shell sh /data/local/tmp/seed.sh
$A shell pm disable-user --user 0 com.google.android.googlequicksearchbox
# As a user's phone: adb is not root.
$A unroot; sleep 5; $A wait-for-device; $A shell id
echo "One small program on the phone, 50 times:"; time (for i in $(seq 50); do $A shell stat -c %s /sdcard/HUNTONE/n1.txt > /dev/null; done)
for u in sms mms mms/part; do echo "$u as adb: $($A shell content query --uri content://$u --projection _id 2>&1 | tail -1)"; done
P=$($A shell content query --uri content://mms/part --projection _id | tail -1 | tr -d '\r' | sed 's/.*=//')
echo "One picture read by content, part $P:"; time $A exec-out content read --uri content://mms/part/$P | wc -c
for round in 1 2; do for v in before after; do
  HUNT=$v ./test-programs/$v --ignored --nocapture --test-threads=1 hunt_on_phone 2>&1 | grep -E "HUNT|panicked|assert|test result"
done; done
exit 0
