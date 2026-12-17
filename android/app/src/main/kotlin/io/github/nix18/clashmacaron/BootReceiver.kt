package io.github.nix18.clashmacaron

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.util.Log
import androidx.core.content.ContextCompat
import io.github.nix18.clashmacaron.vpn.VpnIpc
import java.io.File

/**
 * Disabled by default in AndroidManifest.xml and enabled only when the user
 * opts into auto-start at boot via ClashActivity.setBootAutoStartEnabled(true).
 */
class BootReceiver : BroadcastReceiver() {
    companion object {
        private const val TAG = "BootReceiver"
    }

    override fun onReceive(context: Context?, intent: Intent?) {
        if (context == null || intent == null) return
        val action = intent.action
        if (action != Intent.ACTION_BOOT_COMPLETED && action != Intent.ACTION_MY_PACKAGE_REPLACED) {
            return
        }

        val hasVpnConsent = try {
            VpnService.prepare(context) == null
        } catch (t: Throwable) {
            Log.w(TAG, "Skipping auto-start: VpnService.prepare failed", t)
            false
        }
        if (!hasVpnConsent) {
            Log.i(TAG, "Skipping auto-start: VPN consent not granted")
            return
        }

        val state = VpnIpc.readState(context)
        if (state.configPath.isBlank() || !File(state.configPath).isFile) {
            Log.i(TAG, "Skipping auto-start: no runtime config at ${state.configPath}")
            return
        }

        try {
            ContextCompat.startForegroundService(context, VpnIpc.buildStartIntent(context, state))
        } catch (t: Throwable) {
            Log.w(TAG, "Auto-start ClashVpnService failed", t)
        }
    }
}
