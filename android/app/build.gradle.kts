plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val propVersionName = providers.gradleProperty("versionName").orElse("0.1.10").get()
val propVersionCode = providers.gradleProperty("versionCode").map { it.toInt() }.orElse(110).get()
val propAbiFilter = providers.gradleProperty("abiFilter").orNull

android {
    namespace = "io.github.nix18.clashmacaron"
    compileSdk = 35

    defaultConfig {
        applicationId = "io.github.nix18.clashmacaron"
        minSdk = 26
        targetSdk = 35
        versionCode = propVersionCode
        versionName = propVersionName

        ndk {
            if (!propAbiFilter.isNullOrBlank()) {
                abiFilters.addAll(
                    propAbiFilter.split(",").map { it.trim() }.filter { it.isNotEmpty() }
                )
            }
        }
    }

    signingConfigs {
        val keystoreFile = System.getenv("KEYSTORE_FILE")
        val keystorePassword = System.getenv("KEYSTORE_PASSWORD")
        val keyAliasEnv = System.getenv("KEY_ALIAS")
        val keyPasswordEnv = System.getenv("KEY_PASSWORD")
        if (!keystoreFile.isNullOrBlank() &&
            !keystorePassword.isNullOrBlank() &&
            !keyAliasEnv.isNullOrBlank() &&
            !keyPasswordEnv.isNullOrBlank()
        ) {
            create("release") {
                storeFile = file(keystoreFile)
                storePassword = keystorePassword
                keyAlias = keyAliasEnv
                keyPassword = keyPasswordEnv
            }
        }
    }

    buildTypes {
        debug {
            isMinifyEnabled = false
            isShrinkResources = false
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            signingConfigs.findByName("release")?.let {
                signingConfig = it
            }
        }
    }

    packaging {
        jniLibs {
            // Required for 16KB ELF page-aligned direct mmap on Android 15+
            useLegacyPackaging = false
        }
    }

    buildFeatures {
        buildConfig = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    lint {
        abortOnError = false
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
}
