#!/bin/bash
# Makes 60 tiny installable apps with no code.
set -e
tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1); jar=$(ls "$ANDROID_HOME"/platforms/*/android.jar | sort -V | tail -1)
keytool -genkeypair -keystore k.jks -storepass hunthunt -keypass hunthunt -alias a -keyalg RSA -keysize 2048 -validity 1000 -dname CN=hunt
mkdir -p apks m
for i in $(seq 60); do
  echo "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\" package=\"org.hunt.app$i\" android:versionCode=\"1\"><uses-sdk android:minSdkVersion=\"23\" android:targetSdkVersion=\"30\"/><application android:hasCode=\"false\" android:label=\"h$i\"/></manifest>" > m/AndroidManifest.xml
  "$tools/aapt2" link -o apks/$i.apk --manifest m/AndroidManifest.xml -I "$jar"
  "$tools/apksigner" sign --ks k.jks --ks-pass pass:hunthunt --min-sdk-version 23 apks/$i.apk
done
rm -f apks/*.idsig; ls apks | wc -l
