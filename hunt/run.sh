#!/bin/bash
# Seeds the emulator, then times the app before and after, twice, in turns.
A="adb -s emulator-5554"
chmod +x test-programs/*
$A wait-for-device; $A root; sleep 5; $A wait-for-device
$A push hunt/seed.sh /data/local/tmp/seed.sh; $A shell 'sh /data/local/tmp/seed.sh > /data/local/tmp/seed.log 2>&1 < /dev/null'; $A shell cat /data/local/tmp/seed.log; echo "seed ended $?"
$A shell pm disable-user --user 0 com.google.android.googlequicksearchbox
# As a user's phone: adb is not root.
$A unroot; sleep 5; $A wait-for-device; sleep 5; until $A shell pm path android 2>/dev/null | grep -q package && $A shell 'touch /sdcard/.r && rm /sdcard/.r'; do sleep 3; done; $A shell id
S=$(mktemp -d)
for i in $(seq 400); do mkdir -p $S/HUNT5/f$i $S/HUNT2/f$i; for n in 1 2 3 4 5; do echo "file $n of $i, some words to fill it a little" > $S/HUNT5/f$i/note$n.txt; done; for n in cover song; do echo "$n of $i, some words to fill it a little" > $S/HUNT2/f$i/$n.txt; done; done
mkdir $S/HUNTONE; for i in $(seq 1000); do echo "file $i, some words to fill it a little" > $S/HUNTONE/n$i.txt; done
for d in HUNT5 HUNT2 HUNTONE; do $A push $S/$d /sdcard/ | tail -1; done
echo "folders on the phone: $($A shell ls /sdcard/HUNT5 | wc -l)"
echo "One small program on the phone, 50 times:"; time (for i in $(seq 50); do $A shell stat -c %s /sdcard/HUNTONE/n1.txt > /dev/null; done)
for u in sms mms mms/part; do echo "$u as adb: $($A shell content query --uri content://$u --projection _id 2>&1 | wc -l) rows, $($A shell content query --uri content://$u --projection _id 2>&1 | tail -1)"; done
P=$($A shell content query --uri content://mms/part --projection _id 2>&1 | tail -1 | tr -d '\r' | sed 's/.*=//')
echo "One picture read by content, part $P:"; time $A exec-out content read --uri content://mms/part/$P | wc -c
echo "files in HUNT2: $($A shell 'for d in /sdcard/HUNT2/*; do ls $d; done' | wc -l)"
cat > $S/list.sh <<'X'
R=/storage/emulated/0
find $R/ -type f -print0 > /data/local/tmp/names
echo "names by find: $(tr '\0' '\n' < /data/local/tmp/names | wc -l), bytes $(wc -c < /data/local/tmp/names)"
for s in 65536 30000 8000; do
  xargs -0 -s $s sh -c 'echo "batch $#" >&2; for f in "$@"; do echo "$f"; done' sh < /data/local/tmp/names > /data/local/tmp/got 2> /data/local/tmp/batches
  echo "xargs -s $s: $(wc -l < /data/local/tmp/got) names, $(tr '\n' ' ' < /data/local/tmp/batches | cut -c1-200)"
  tr '\0' '\n' < /data/local/tmp/names > /data/local/tmp/all
  grep -vxF -f /data/local/tmp/got /data/local/tmp/all | head -5
done
xargs -0 -n 500 sh -c 'for f in "$@"; do echo "$f"; done' sh < /data/local/tmp/names | wc -l
X
$A push $S/list.sh /data/local/tmp/list.sh; $A shell 'sh /data/local/tmp/list.sh > /data/local/tmp/list.log 2>&1 < /dev/null'; $A shell cat /data/local/tmp/list.log
for round in 1 2; do for v in before after ahead; do
  HUNT=$v ./test-programs/$v --ignored --nocapture --test-threads=1 hunt_on_phone 2>&1 | grep -E "HUNT|panicked|assert|test result"
done; done
exit 0
