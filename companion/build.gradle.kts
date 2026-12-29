plugins {
    id("com.android.application") version "9.3.1"
}

// The helper's protocol transcripts, which the PC's tests replay too (tests/it/phone.rs).
val transcripts = file("../tests/it/data/helper-protocol")

// Set only by the Release workflow. Every other build signs with the debug key.
val keystore: String? = System.getenv("COMPANION_KEYSTORE")

android {
    namespace = "org.phonebackup.companion"
    compileSdk = 36

    defaultConfig {
        applicationId = "org.phonebackup.companion"
        minSdk = 23
        targetSdk = 36
        // Raise with each change, so a newer helper always installs over an older one.
        versionCode = 12
        versionName = "0.1"
    }

    signingConfigs {
        if (keystore != null) {
            create("release") {
                storeFile = file(keystore)
                storePassword = System.getenv("COMPANION_KEY_PASSWORD")
                keyAlias = "companion"
                keyPassword = System.getenv("COMPANION_KEY_PASSWORD")
            }
        }
    }

    // A call newer than minSdk with no version check ends the helper on older phones (it did once,
    // on Android 6 and 7). Every release build runs this check and stops on such a call.
    lint {
        fatal += "NewApi"
        checkReleaseBuilds = true
    }

    // The JVM tests replay the same transcripts as the PC's stand-in for this app, so a change to
    // the protocol on one side alone fails a build. Declared as inputs, so editing one reruns them.
    testOptions {
        unitTests.all {
            it.systemProperty("transcripts", transcripts.path)
            it.inputs.dir(transcripts).withPropertyName("transcripts")
        }
    }

    buildTypes {
        release {
            signingConfig = signingConfigs.getByName(if (keystore != null) "release" else "debug")
            // R8 leaves out the code and resources the helper never uses, so the APK the PC
            // installs is smaller. proguard-rules.pro keeps, by name, every part the PC or Android
            // starts by name, and scrambles no name. No other code is reached by name. The phone
            // workflow tests this release build on Android 6 and 14.
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
    // Android's own org.json is only a stub in JVM tests; this library stands in for it there.
    testImplementation("org.json:json:20260814")
}
