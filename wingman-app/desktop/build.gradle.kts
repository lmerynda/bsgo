import org.jetbrains.compose.desktop.application.dsl.TargetFormat

plugins {
    id("org.jetbrains.kotlin.jvm")
    id("org.jetbrains.kotlin.plugin.compose")
    id("org.jetbrains.compose")
}

kotlin {
    jvmToolchain(21)
    sourceSets["main"].kotlin.srcDir("../shared/src/main/kotlin")
    sourceSets["test"].kotlin.srcDir("../shared/src/test/kotlin")
}
sourceSets["test"].resources.srcDir("../shared/src/test/resources")

dependencies {
    implementation(compose.desktop.currentOs)
    implementation(compose.material3)
    implementation("org.jetbrains.compose.material:material-icons-core:1.7.3")
    implementation("org.jetbrains.androidx.lifecycle:lifecycle-runtime-compose:2.11.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-swing:1.11.0")
    implementation("com.squareup.okhttp3:okhttp:5.5.1")
    implementation("org.json:json:20260814")
    implementation("net.java.dev.jna:jna-platform:5.19.1")
    testImplementation("junit:junit:4.13.2")
}

compose.desktop {
    application {
        mainClass = "com.lmerynda.wingman.MainKt"
        // createDistributable writes build/compose/binaries/main/app/Wingman/Wingman.exe, the one path
        // the dashboard starts (dashboard/src/dock_window.rs).
        nativeDistributions {
            targetFormats(TargetFormat.Msi)
            packageName = "Wingman"
            packageVersion = "1.0.0"
        }
    }
}
