# What R8 must keep when it shrinks the helper's release build.
#
# Android's build already keeps every part listed in AndroidManifest.xml. These say it again, by
# name, because the PC starts .BridgeService and .NoticeActivity by name (src/phone/helper.rs) and
# Android starts the others when the helper is the messages app. A rule here keeps them even if the
# build's own rules change.
-keep class org.phonebackup.companion.MainActivity { <init>(); }
-keep class org.phonebackup.companion.NoticeActivity { <init>(); }
-keep class org.phonebackup.companion.BridgeService { <init>(); }
-keep class org.phonebackup.companion.SmsReceiver { <init>(); }
-keep class org.phonebackup.companion.MmsReceiver { <init>(); }
-keep class org.phonebackup.companion.RespondService { <init>(); }

# Unused code is still left out, but no name is scrambled, so an error from a phone or the
# emulator tests names the helper's real classes and lines.
-dontobfuscate
-keepattributes SourceFile,LineNumberTable
