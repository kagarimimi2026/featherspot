package io.github.kagarimimi2026.featherspot

import android.content.Context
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
    }

    companion object {
        @JvmStatic
        private external fun nativeInitAndroidContext(context: Context)
    }
}
