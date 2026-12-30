#!/system/bin/sh
# As root on an emulator: texts and picture messages, written into the phone's own list of them
# while Android itself is stopped.
content insert --uri content://sms --bind address:s:+15550001 --bind body:s:probe --bind type:i:1 --bind date:l:1000 2>&1
echo "probe: $(content query --uri content://sms 2>&1 | tail -1)"
stop; sleep 3
T=""
for d in /data/user_de/0/com.android.providers.telephony /data/data/com.android.providers.telephony; do
  [ -f $d/databases/mmssms.db ] || continue
  n=$(sqlite3 $d/databases/mmssms.db "SELECT count(*) FROM sms")
  echo "$d holds $n texts"
  [ "$n" = 1 ] && T=$d
done
[ -n "$T" ] || { ls -d /data/user_de/0/com.android.prov* /data/data/com.android.prov*; echo "no list of texts found"; start; exit 1; }
DB=$T/databases/mmssms.db
sqlite3 -line $DB "SELECT * FROM sms"
S=$(sqlite3 $DB "SELECT sub_id FROM sms LIMIT 1"); echo "sub_id $S"
for t in $(sqlite3 $DB "SELECT name FROM sqlite_master WHERE type='trigger'"); do sqlite3 $DB "DROP TRIGGER $t"; done
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<60000) INSERT INTO sms(address,date,read,type,body,thread_id,sub_id) SELECT '+1555'||(1000+i%500), 1500000000000+i*3600000, 1, 1+(i%2), 'Text number '||i||' '||hex(randomblob(40)), 1+(i%500), $S FROM n;"
mkdir -p $T/app_parts
i=1; while [ $i -le 150 ]; do dd if=/dev/urandom of=$T/app_parts/PART_hunt$i bs=1024 count=100 2>/dev/null; i=$((i+1)); done
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<150) INSERT INTO pdu(_id,date,msg_box,read,sub,m_type,thread_id,ct_t,sub_id) SELECT 9000+i,1600000000+i,1,1,'Picture '||i,132,1,'application/vnd.wap.multipart.related',$S FROM n;"
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<150) INSERT INTO part(mid,seq,ct,cl,_data) SELECT 9000+i,0,'image/jpeg','pic'||i||'.jpg','$T/app_parts/PART_hunt'||i FROM n;"
echo "Seeded: $(sqlite3 $DB 'SELECT count(*) FROM sms') texts, $(sqlite3 $DB 'SELECT count(*) FROM part') parts"
sqlite3 $DB "PRAGMA wal_checkpoint(TRUNCATE);"
rm -f $DB-wal $DB-shm $DB-journal
chown radio:radio $DB $T/app_parts $T/app_parts/*; chmod 771 $T/app_parts; chmod 660 $DB $T/app_parts/*; restorecon -R $T
start
w=0; while [ $w -lt 60 ]; do sleep 3; w=$((w+1)); case "$(content query --uri content://sms --projection _id --where _id=1 2>&1)" in *Row*) break;; esac; done
echo "Android back after $w looks"
sleep 20
