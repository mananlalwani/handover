pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "handover-android"
include(":app")

// AGP also resolves separate tool configurations for lint and device tests.
gradle.beforeProject {
    val patches = mapOf(
        "com.google.guava:guava" to "33.8.0-jre",
        "org.apache.commons:commons-lang3" to "3.22.0",
        "org.apache.httpcomponents:httpclient" to "4.5.14",
        "org.bitbucket.b_c:jose4j" to "0.9.7",
        "org.jdom:jdom2" to "2.0.6.1",
        "org.jetbrains.kotlin:kotlin-gradle-plugin" to "2.4.21",
    )
    fun ConfigurationContainer.patchTools() = configureEach {
        resolutionStrategy.eachDependency {
            val version = when (requested.group) {
                "io.netty" -> if (requested.version?.startsWith("4.1.") == true) "4.1.142.Final" else null
                "org.bouncycastle" -> if (requested.name.endsWith("-jdk18on")) "1.87" else null
                else -> patches["${requested.group}:${requested.name}"]
            }
            if (version != null) useVersion(version)
        }
    }
    buildscript.configurations.patchTools()
    configurations.patchTools()
}
