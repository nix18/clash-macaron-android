package io.github.nix18.clashmacaron.vpn

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.util.Log
import androidx.core.content.ContextCompat
import java.io.File

/**
 * Rate-limited self-healing receiver invoked after task swipe or unexpected service teardown
 * when the VPN was actively running (`desiredRunning == true`) and NOT stopped by the user.
 */
class VpnKeepAliveReceiver : BroadcastReceiver() {
    companion object {
        private const val TAG = "VpnKeepAliveReceiver"
        private const val RECOVERY_WINDOW_MS = 5 * 60 * 1000L // 5 minutes
        private const val MAX_RECOVERIES_PER_WINDOW = 3
    }

    override fun onReceive(context: Context?, intent: Intent?) {
        if (context == null || intent?.action != VpnIpc.ACTION_KEEP_ALIVE_RECOVER) return

        val state = VpnIpc.readState(context)
        if (!state.desiredRunning) {
            return
        }
        if (VpnIpc.queryLiveRunning(context) || VpnIpc.isUnixSocketAccepting(state.socketPath)) {
            return
        }
        val hasConsent = try {
            VpnService.prepare(context) == null
        } catch (_: Throwable) {
            false
        }
        if (!hasConsent) {
            VpnIpc.writeState(context, state.copy(running = false, desiredRunning = false, pid = 0))
            return
        }
        if (state.configPath.isBlank() || !File(state.configPath).isFile) {
            return
        }

        val now = System.currentTimeMillis()
        val inSameWindow = state.recoveryWindowStartMs > 0L &&
            (now - state.recoveryWindowStartMs) < RECOVERY_WINDOW_MS
        val nextCount = if (inSameWindow) state.recoveryCount + 1 else 1
        val nextWindowStart = if (inSameWindow) state.recoveryWindowStartMs else now

        if (nextCount > MAX_RECOVERIES_PER_WINDOW) {
            Log.w(TAG, "Keep-alive recovery rate limit reached ($MAX_RECOVERIES_PER_WINDOW / 5m); skipping")
            return
        }

        VpnIpc.writeState(
            context,
            state.copy(
                recoveryCount = nextCount,
                recoveryWindowStartMs = nextWindowStart,
            ),
        )

        try {
            Log.i(TAG, "Recovering ClashVpnService after unexpected termination (attempt $nextCount)")
            ContextCompat.startForegroundService(context, VpnIpc.buildStartIntent(context, state))
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to recover ClashVpnService from background", t)
        }
    }
}
