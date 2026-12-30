#!/system/bin/sh
# As root on an emulator: texts and picture messages, written into the phone's own list of them.
T=/data/user_de/0/com.android.providers.telephony
[ -d $T/databases ] || T=/data/data/com.android.providers.telephony
DB=$T/databases/mmssms.db
stop_provider() { for p in $(ps -A 2>/dev/null | grep com.android.phone | sed 's/  */ /g' | cut -d' ' -f2) $(ps | grep com.android.phone | sed 's/  */ /g' | cut -d' ' -f2); do kill -9 $p 2>/dev/null; done; }
stop_provider
echo "sqlite $(sqlite3 -version)"
for t in $(sqlite3 $DB "SELECT name FROM sqlite_master WHERE type='trigger'"); do sqlite3 $DB "DROP TRIGGER $t"; done
echo "triggers gone"
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<${TEXTS:-60000}) INSERT INTO sms(address,date,read,type,body,thread_id) SELECT '+1555'||(1000+i%500), 1500000000000+i*3600000, 1, 1+(i%2), 'Text number '||i||' '||hex(randomblob(40)), 1+(i%500) FROM n;"
echo "texts in"
mkdir -p $T/app_parts
i=1; while [ $i -le 150 ]; do dd if=/dev/urandom of=$T/app_parts/PART_hunt$i bs=1024 count=100 2>/dev/null; i=$((i+1)); done
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<150) INSERT INTO pdu(_id,date,msg_box,read,sub,m_type,thread_id,ct_t) SELECT 9000+i,1600000000+i,1,1,'Picture '||i,132,1,'application/vnd.wap.multipart.related' FROM n;"
sqlite3 $DB "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<150) INSERT INTO part(mid,seq,ct,cl,_data) SELECT 9000+i,0,'image/jpeg','pic'||i||'.jpg','$T/app_parts/PART_hunt'||i FROM n;"
echo "Seeded: $(sqlite3 $DB 'SELECT count(*) FROM sms') texts, $(sqlite3 $DB 'SELECT count(*) FROM part') parts"
sqlite3 $DB "PRAGMA wal_checkpoint(TRUNCATE);"
stop_provider
rm -f $DB-wal $DB-shm $DB-journal
chown radio:radio $DB $T/app_parts $T/app_parts/*; chmod 771 $T/app_parts; chmod 660 $DB $T/app_parts/*; restorecon -R $T
ls -lZ $T/databases 2>/dev/null || ls -l $T/databases
sleep 10
