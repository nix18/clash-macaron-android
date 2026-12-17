package io.github.nix18.clashmacaron

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import java.io.File

/**
 * Debug-only, strictly read-only UI geometry probe for automated walkthrough verification.
 * Lives exclusively in src/debug/ and is never compiled into release APKs.
 */
class WalkthroughProbeReceiver : BroadcastReceiver() {
    companion object {
        private const val TAG = "WalkthroughProbe"
        const val ACTION_DUMP_GEOMETRY = "io.github.nix18.clashmacaron.DEBUG_DUMP_GEOMETRY"
        private const val OUTPUT_FILE_NAME = "walkthrough_geometry.json"
    }

    override fun onReceive(context: Context?, intent: Intent?) {
        if (context == null || intent?.action != ACTION_DUMP_GEOMETRY) return

        val snapshotJson = try {
            NativeBridge.nativeQueryGeometryJson()
        } catch (t: Throwable) {
            Log.w(TAG, "nativeQueryGeometryJson failed", t)
            "{\"error\":\"native_not_ready\"}"
        }

        val targetDirs = listOfNotNull(context.externalCacheDir, context.cacheDir)
            .distinctBy { it.absolutePath }
        for (outDir in targetDirs) {
            writeAtomicSnapshot(outDir, snapshotJson)
        }
    }

    private fun writeAtomicSnapshot(outDir: File, snapshotJson: String) {
        if (!outDir.exists()) {
            outDir.mkdirs()
        }
        val target = File(outDir, OUTPUT_FILE_NAME)
        val tmp = File(outDir, "$OUTPUT_FILE_NAME.tmp")
        try {
            tmp.writeText(snapshotJson, Charsets.UTF_8)
            if (!tmp.renameTo(target)) {
                target.writeText(snapshotJson, Charsets.UTF_8)
                tmp.delete()
            }
            Log.i(TAG, "Wrote geometry snapshot to ${target.absolutePath}")
        } catch (t: Throwable) {
            tmp.delete()
            Log.e(TAG, "Failed to write geometry snapshot to ${outDir.absolutePath}", t)
        }
    }
}
