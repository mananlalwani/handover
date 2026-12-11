plugins {
    id("com.android.application")
}

android {
    namespace = "org.handover.android"
    testBuildType = providers.gradleProperty("handoverTestBuildType").getOrElse("debug")
    compileSdk = 37

    defaultConfig {
        applicationId = "org.handover.android"
        minSdk = 26
        targetSdk = 37
        versionCode = 69
        versionName = "0.5.3"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildFeatures { buildConfig = true; resValues = true }
    defaultConfig { resValue("string", "app_name", "Handover"); buildConfigField("String", "BUILD_TIME", "\"\"") }
    signingConfigs {
        create("handoverDev") {
            storeFile = file(providers.environmentVariable("HANDOVER_DEV_KEYSTORE").getOrElse("${System.getProperty("user.home")}/.config/handover/dev/android.keystore"))
            storePassword = "android"
            keyAlias = "handover-dev"
            keyPassword = "android"
        }
        val path = providers.environmentVariable("HANDOVER_ANDROID_SIGNING_FILE").orNull
        if (!path.isNullOrBlank()) {
            create("handoverRelease") {
                storeFile = file(path)
                storePassword = providers.environmentVariable("HANDOVER_ANDROID_STORE_PASSWORD").get()
                keyAlias = providers.environmentVariable("HANDOVER_ANDROID_KEY_ALIAS").get()
                keyPassword = providers.environmentVariable("HANDOVER_ANDROID_KEY_PASSWORD").get()
            }
        }
    }

    buildTypes {
        create("dev") {
            initWith(getByName("debug"))
            applicationIdSuffix = ".dev"
            versionNameSuffix = ".dev." + providers.environmentVariable("HANDOVER_DEV_COMMIT").getOrElse("local")
            signingConfig = signingConfigs.getByName("handoverDev")
            resValue("string", "app_name", "Handover Dev")
            buildConfigField("String", "BUILD_TIME", "\"" + providers.environmentVariable("HANDOVER_DEV_BUILT_AT").getOrElse("local") + "\"")
            matchingFallbacks += listOf("debug")
        }
        release {
            signingConfig = signingConfigs.findByName("handoverRelease")
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    sourceSets.getByName("dev") {
        kotlin.directories.add("src/debug/kotlin")
        manifest.srcFile("src/debug/AndroidManifest.xml")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
    implementation("org.jetbrains.kotlin:kotlin-stdlib")
    implementation("androidx.core:core:1.9.0")
    implementation("io.github.webrtc-sdk:android:150.7871.01")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20260814")
    androidTestImplementation("androidx.test:core:1.5.0")
    androidTestImplementation("androidx.test.ext:junit:1.1.5")
    androidTestImplementation("androidx.test:runner:1.5.2")
}

androidComponents {
    onVariants(selector().withBuildType("dev")) { variant ->
        variant.outputs.forEach { output ->
            output.versionCode.set(providers.environmentVariable("HANDOVER_DEV_VERSION_CODE").map { it.toInt() }.orElse(1))
        }
    }
}

tasks.register("writeReleaseDependencies") {
    val modules = configurations.named("releaseRuntimeClasspath").get()
        .incoming.artifacts.resolvedArtifacts.map { artifacts ->
            artifacts.mapNotNull { artifact ->
                val id = artifact.id.componentIdentifier as? org.gradle.api.artifacts.component.ModuleComponentIdentifier
                id?.let { "${it.group}:${it.module}:${it.version}" }
            }.distinct().sorted()
        }
    val report = layout.buildDirectory.file("reports/release-dependencies.txt")
    inputs.property("modules", modules)
    outputs.file(report)
    doLast {
        report.get().asFile.writeText(modules.get().joinToString("\n"))
    }
}
