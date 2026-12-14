buildscript { dependencies { classpath("org.jetbrains.kotlin:kotlin-gradle-plugin:2.3.10") } }
plugins { id("com.android.application") version "9.2.1" }

android {
    namespace = "org.slimcore.smoke"
    compileSdk = 36
    defaultConfig {
        minSdk = 28
        targetSdk = 36
    }
    sourceSets["main"].kotlin.srcDir("../kotlin")
    sourceSets["main"].jniLibs.srcDir("build/native")
}
