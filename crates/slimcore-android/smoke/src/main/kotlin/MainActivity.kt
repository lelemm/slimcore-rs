package org.slimcore.smoke

import android.app.Activity
import android.util.Log
import org.slimcore.media.MediaHost

class MainActivity : Activity() {
    private var started = false
    private external fun probe(host: MediaHost): String

    override fun onResume() {
        super.onResume()
        if (started) return
        started = true
        System.loadLibrary("slimcore_android")
        val host = MediaHost(this)
        Thread {
            Log.i("SlimProbe", probe(host))
            runOnUiThread { finish() }
        }.start()
    }
}
