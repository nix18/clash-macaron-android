package io.github.nix18.clashmacaron

import android.app.PendingIntent
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import androidx.core.content.ContextCompat
import io.github.nix18.clashmacaron.vpn.VpnIpc
import java.io.File

class ClashTileService : TileService() {
    override fun onStartListening() {
        super.onStartListening()
        refreshTile(VpnIpc.queryLiveRunning(this))
    }

    override fun onClick() {
        super.onClick()
        val running = VpnIpc.queryLiveRunning(this)
        if (running) {
            try {
                startService(VpnIpc.buildStopIntent(this))
            } catch (_: Throwable) {
            }
            refreshTile(false)
            return
        }

        val state = VpnIpc.readState(this)
        if (!File(state.configPath).isFile) {
            launchActivityFromTile(
                Intent(this, ClashActivity::class.java).apply {
                    flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
                }
            )
            return
        }

        val prepareIntent = VpnService.prepare(this)
        if (prepareIntent != null) {
            launchActivityFromTile(
                Intent(this, VpnConsentActivity::class.java).apply {
                    flags = Intent.FLAG_ACTIVITY_NEW_TASK
                }
            )
        } else {
            ContextCompat.startForegroundService(this, VpnIpc.buildStartIntent(this, state))
            refreshTile(true)
        }
    }

    private fun refreshTile(active: Boolean) {
        val tile = qsTile ?: return
        tile.state = if (active) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            tile.subtitle = getString(
                if (active) R.string.vpn_status_connected else R.string.vpn_status_stopped
            )
        }
        tile.updateTile()
    }

    private fun launchActivityFromTile(intent: Intent) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val pendingIntent = PendingIntent.getActivity(
                this,
                0,
                intent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            startActivityAndCollapse(pendingIntent)
        } else {
            @Suppress("DEPRECATION")
            startActivityAndCollapse(intent)
        }
    }
}
