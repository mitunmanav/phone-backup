#!/bin/sh
# Puts awkward files, junk, a contact, a call, a calendar event, a text message and a picture message on a test phone or emulator for the e2e tests:
#   adb push docs/e2e-seed.sh /data/local/tmp/ && adb shell sh /data/local/tmp/e2e-seed.sh
#   (Run as a file: an Android 6 shell reading the script from adb's input never ends.)
#   adb connect 127.0.0.1:5555   (emulator only; tap Allow on its screen)
#   adb emu sms send 5550199 "E2E incoming"   (emulator only; wait a few seconds for it to arrive)
#   companion\gradlew.bat -p companion assembleRelease   (the helper test needs the helper built)
#   PB_E2E_SERIAL=emulator-5554 cargo test -- --include-ignored --test-threads=1
# Right after boot neither shared storage nor the system's contacts are ready: files written
# then land in a stand-in folder that the real storage later covers. Wait for both.
ready() {
  grep ' /storage/emulated ' /proc/mounts | grep -qv tmpfs || return 1
  touch /sdcard/.e2e-ready 2>/dev/null || return 1
  # Early on the content tool itself can abort, or find no contacts provider.
  { out=$(content query --uri content://com.android.contacts/raw_contacts --projection _id 2>&1); } 2>/dev/null || return 1
  case $out in *"Could not find provider"*) return 1 ;; esac
}
n=0
until ready; do
  n=$((n + 1))
  if [ $n -gt 180 ]; then
    echo "The phone was not ready after three minutes. Its storage:"
    grep /storage /proc/mounts
    exit 1
  fi
  sleep 1
done
rm -f /sdcard/.e2e-ready
echo "Phone ready after $n seconds."
# The number after the last "_id=" a content query prints, read by the shell itself, as old
# phones' tools differ.
last_id() {
  content query "$@" | {
    id=
    while read -r line; do
      case $line in *_id=*) id=${line##*_id=}; id=${id%%[!0-9]*} ;; esac
    done
    echo "$id"
  }
}
# Shared storage refuses : ? * < > | and \ in names, and ignores letter case.
B=/sdcard/E2E
rm -rf $B
mkdir -p $B/Camera $B/Docs "$B/sp ace dir" $B/.thumbnails $B/many
echo one > $B/Camera/IMG.jpg
echo two2 > $B/Camera/img.jpg
echo three > "$B/Camera/img (2).jpg"
dd if=/dev/urandom of=$B/Camera/big.bin bs=1048576 count=20 2>/dev/null
echo q > "$B/Docs/it's \$x.txt"
echo c2 > $B/Docs/a_b.txt
echo d > "$B/Docs/trailing dot."
echo e > $B/Docs/CON.txt
echo u > "$B/Docs/ünïcødé 日本.txt"
: > $B/Docs/empty.bin
echo lead > "$B/Docs/ leading space.txt"
echo dash > $B/Docs/-dash.txt
echo s > "$B/sp ace dir/x y.txt"
echo t > $B/.thumbnails/t.jpg
for i in $(seq 1 450); do echo $i > $B/many/f$i.txt; done
D=$B/deep
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do D="$D/folder_with_a_fairly_long_name_$i"; done
mkdir -p "$D" && echo deep > "$D/deepfile.txt"
echo "Files: $(find $B -type f | wc -l) in $B."
# No account given, so a local contact; Android 6's content tool has no null binding.
content insert --uri content://com.android.contacts/raw_contacts --bind starred:i:0
ID=$(last_id --uri content://com.android.contacts/raw_contacts --projection _id)
content insert --uri content://com.android.contacts/data --bind raw_contact_id:i:$ID --bind mimetype:s:vnd.android.cursor.item/name --bind data1:s:'Ann, Lee; Jr'
content insert --uri content://com.android.contacts/data --bind raw_contact_id:i:$ID --bind mimetype:s:vnd.android.cursor.item/phone_v2 --bind data1:s:'+1 555 0100'
content insert --uri content://com.android.contacts/data --bind raw_contact_id:i:$ID --bind mimetype:s:vnd.android.cursor.item/email_v2 --bind data1:s:'ann@x.com'
content delete --uri content://call_log/calls --where "name like 'E2E%'"
content insert --uri content://call_log/calls --bind number:s:+15550100 --bind name:s:'E2E, caller' --bind date:l:1767225600000 --bind duration:i:61 --bind type:i:1
# Junk the backup skips: a hidden cache and WhatsApp stickers. WhatsApp's copies of sent media
# are backed up.
mkdir -p $B/.cache "$B/WhatsApp/Media/WhatsApp Stickers" "$B/WhatsApp/Media/WhatsApp Images/Sent"
echo c > $B/.cache/c.bin
echo k > "$B/WhatsApp/Media/WhatsApp Stickers/s.webp"
echo w > "$B/WhatsApp/Media/WhatsApp Images/Sent/IMG-sent.jpg"
echo r > "$B/WhatsApp/Media/WhatsApp Images/IMG-received.jpg"
# One calendar event, in a local calendar made for it if the phone has none.
content delete --uri content://com.android.calendar/events --where "title='E2E dentist'"
CAL=$(last_id --uri content://com.android.calendar/calendars --projection _id)
if [ -z "$CAL" ]; then
  content insert --uri "content://com.android.calendar/calendars?caller_is_syncadapter=true&account_name=e2e&account_type=LOCAL" --bind account_name:s:e2e --bind account_type:s:LOCAL --bind name:s:E2E --bind calendar_displayName:s:E2E --bind calendar_access_level:i:700 --bind ownerAccount:s:e2e
  CAL=$(last_id --uri content://com.android.calendar/calendars --projection _id)
fi
content insert --uri content://com.android.calendar/events --bind calendar_id:i:$CAL --bind title:s:'E2E dentist' --bind dtstart:l:1767225600000 --bind dtend:l:1767229200000 --bind eventTimezone:s:UTC
# One text message, and one picture message with text, a sender and a picture. Only the default
# SMS app may write messages, so the shell is allowed to first.
appops set com.android.shell WRITE_SMS allow
content delete --uri content://sms --where "body like 'E2E %'"
content insert --uri content://sms --bind address:s:+15550100 --bind date:l:1767225600000 --bind type:i:1 --bind body:s:'E2E hello, 日本'
content delete --uri content://mms --where "sub='E2E'"
content insert --uri content://mms --bind msg_box:i:1 --bind date:l:1767225600 --bind sub:s:E2E --bind m_type:i:132
M=$(last_id --uri content://mms --projection _id --where "sub='E2E'")
content insert --uri content://mms/$M/part --bind ct:s:text/plain --bind text:s:'Hello from MMS'
content insert --uri content://mms/$M/part --bind ct:s:image/jpeg --bind cl:s:e2e.jpg
content insert --uri content://mms/$M/addr --bind address:s:+15550100 --bind type:i:137 --bind charset:i:106
P=$(last_id --uri content://mms/part --projection _id --where "cl='e2e.jpg'")
# Android 6's content tool cannot write, so there the picture stays empty.
echo JPEGDATA | content write --uri content://mms/part/$P
# The shell gets back the rights it had: a test phone is still someone's phone.
appops set com.android.shell WRITE_SMS default
# The tests check for "Seeded:", so it is said only when every item went in. Android 6 does not
# let the shell add a picture message at all, so there one is not asked for.
SDK=$(getprop ro.build.version.sdk)
# Without it the picture message would be skipped as if on Android 6, and its tests with it.
[ -n "$SDK" ] || { echo "Not seeded: the phone did not say its Android version."; exit 1; }
for item in "contact:$ID" "calendar:$CAL" "picture message:$M" "picture part:$P"; do
  case $item in picture*) [ "$SDK" -lt 24 ] && continue ;; esac
  if [ -z "${item#*:}" ]; then
    echo "Not seeded: the phone did not take the ${item%%:*}."
    exit 1
  fi
done
echo "Seeded: contact $ID, calendar $CAL, picture message $M, picture part $P."
