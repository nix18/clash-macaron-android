package io.github.nix18.clashmacaron

import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import java.io.File

class UpdateActionReceiver : BroadcastReceiver() {
    companion object {
        const val ACTION_IGNORE_UPDATE = "io.github.nix18.clashmacaron.ACTION_IGNORE_UPDATE"
        const val EXTRA_VERSION = "version"
        const val EXTRA_OPEN_UPDATE_SETTINGS = "open_update_settings"
        const val NOTIF_ID_UPDATE = 1002
        const val UPDATE_CHANNEL_ID = "clash_macaron_updates"
        private const val IGNORED_FILE_NAME = "ignored_update_version.txt"
    }

    override fun onReceive(context: Context?, intent: Intent?) {
        if (context == null || intent?.action != ACTION_IGNORE_UPDATE) return
        val version = intent.getStringExtra(EXTRA_VERSION)?.trim().orEmpty()
        if (version.isEmpty()) return

        // Persist directly to noBackupFilesDir so Ignore works even if the UI process is dead.
        try {
            val target = File(context.noBackupFilesDir, IGNORED_FILE_NAME)
            val tmp = File(context.noBackupFilesDir, ".$IGNORED_FILE_NAME.tmp")
            tmp.writeText(version, Charsets.UTF_8)
            if (!tmp.renameTo(target)) {
                target.writeText(version, Charsets.UTF_8)
                tmp.delete()
            }
        } catch (_: Throwable) {
        }

        try {
            val nm = context.getSystemService(NotificationManager::class.java)
            nm?.cancel(NOTIF_ID_UPDATE)
        } catch (_: Throwable) {
        }

        try {
            NativeBridge.nativeOnIgnoreUpdateVersion(version)
        } catch (_: Throwable) {
        }
    }
}
