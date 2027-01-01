package io.github.kagarimimi2026.featherspot

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import dev.rune.RuneActivity

/**
 * Hosts [RuneActivity] and registers Android's [Context] with Rust's `ndk-context`
 * before the audio engine initializes AAudio (`cpal`).
 */
class FeatherspotActivity : RuneActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        System.loadLibrary("featherspot_android")
        FeatherspotMedia.init(applicationContext)
        nativeInitAndroidContext(applicationContext)
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1001)
        }
    }

    companion object {
        @JvmStatic
        private external fun nativeInitAndroidContext(context: Context)
    }
}
