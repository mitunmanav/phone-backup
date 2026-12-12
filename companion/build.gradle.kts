plugins {
    id("com.android.application") version "9.3.1"
}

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
        versionCode = 5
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

    buildTypes {
        release {
            signingConfig = signingConfigs.getByName(if (keystore != null) "release" else "debug")
        }
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
