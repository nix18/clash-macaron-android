package io.github.nix18.clashmacaron

import android.app.Activity
import android.content.Intent
import android.net.VpnService
import android.os.Bundle
import androidx.core.content.ContextCompat
import io.github.nix18.clashmacaron.vpn.VpnIpc

/**
 * Translucent trampoline Activity launched from Quick Settings Tile cold start
 * when Android VPN consent has not yet been granted.
 */
class VpnConsentActivity : Activity() {
    companion object {
        private const val REQ_VPN_CONSENT = 4101
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val prepareIntent = VpnService.prepare(this)
        if (prepareIntent == null) {
            startSavedVpn()
            finish()
        } else {
            @Suppress("DEPRECATION")
            startActivityForResult(prepareIntent, REQ_VPN_CONSENT)
        }
    }

    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_VPN_CONSENT && resultCode == RESULT_OK) {
            startSavedVpn()
        }
        finish()
    }

    private fun startSavedVpn() {
        val state = VpnIpc.readState(this)
        ContextCompat.startForegroundService(this, VpnIpc.buildStartIntent(this, state))
    }
}
