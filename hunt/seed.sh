#!/system/bin/sh
# As root on an emulator: small folders, texts and picture messages.
until grep ' /storage/emulated ' /proc/mounts | grep -qv tmpfs && touch /sdcard/.r 2>/dev/null; do sleep 1; done
rm -f /sdcard/.r
i=1; while [ $i -le 400 ]; do d=/sdcard/HUNT5/f$i; mkdir -p $d; for n in 1 2 3 4 5; do echo "file $n of $i, some words to fill it a little" > $d/note$n.txt; done; i=$((i+1)); done
i=1; while [ $i -le 400 ]; do d=/sdcard/HUNT2/f$i; mkdir -p $d; for n in cover song; do echo "$n of $i, some words to fill it a little" > $d/$n.txt; done; i=$((i+1)); done
mkdir -p /sdcard/HUNTONE; i=1; while [ $i -le 1000 ]; do echo "file $i, some words to fill it a little" > /sdcard/HUNTONE/n$i.txt; i=$((i+1)); done
T=/data/user_de/0/com.android.providers.telephony
[ -d $T/databases ] || T=/data/data/com.android.providers.telephony
DB=$T/databases/mmssms.db
ls -l $DB
for t in $(sqlite3 $DB "SELECT name FROM sqlite_master WHERE type='trigger'"); do sqlite3 $DB "DROP TRIGGER $t"; done
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<${TEXTS:-60000}) INSERT INTO sms(address,date,read,type,body,thread_id) SELECT '+1555'||(1000+i%500), 1500000000000+i*3600000, 1, 1+(i%2), 'Text number '||i||' '||hex(randomblob(40)), 1+(i%500) FROM n;"
mkdir -p $T/app_parts
i=1; while [ $i -le 150 ]; do dd if=/dev/urandom of=$T/app_parts/PART_hunt$i bs=1024 count=100 2>/dev/null; i=$((i+1)); done
O=$(ls -ld $T/databases | sed 's/  */ /g' | cut -d' ' -f3)
case $O in [0-9]*|"") O=radio;; esac
chown -R $O:$O $T/app_parts; chmod 771 $T/app_parts; chmod 660 $T/app_parts/*; restorecon -R $T/app_parts
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<150) INSERT INTO pdu(_id,date,msg_box,read,sub,m_type,thread_id,ct_t) SELECT 9000+i,1600000000+i,1,1,'Picture '||i,132,1,'application/vnd.wap.multipart.related' FROM n;"
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<150) INSERT INTO part(mid,seq,ct,cl,_data) SELECT 9000+i,0,'image/jpeg','pic'||i||'.jpg','$T/app_parts/PART_hunt'||i FROM n;"
echo "Seeded: $(sqlite3 $DB 'SELECT count(*) FROM sms') texts, $(sqlite3 $DB 'SELECT count(*) FROM part') parts, $(ls /sdcard/HUNT5 | wc -l) folders"
