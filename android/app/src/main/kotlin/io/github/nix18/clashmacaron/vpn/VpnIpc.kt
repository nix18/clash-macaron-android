package io.github.nix18.clashmacaron.vpn

import android.content.Context
import android.content.Intent
import android.system.Os
import org.json.JSONObject
import java.io.File

internal data class VpnState(
    val running: Boolean = false,
    val pid: Int = 0,
    val statusMessage: String = "",
    val configPath: String = "",
    val socketPath: String = "",
    val secret: String = "",
    val perAppMode: String = "all",
    val perAppPackagesCsv: String = "",
    val ipv6: Boolean = false,
    val bypassLan: Boolean = true,
    val mixedPort: Int = 7890,
)

internal object VpnIpc {
    const val ACTION_START = "io.github.nix18.clashmacaron.vpn.ACTION_START"
    const val ACTION_STOP = "io.github.nix18.clashmacaron.vpn.ACTION_STOP"
    const val ACTION_VPN_STATE = "io.github.nix18.clashmacaron.vpn.ACTION_VPN_STATE"

    const val EXTRA_CONFIG_PATH = "config_path"
    const val EXTRA_SOCKET_PATH = "socket_path"
    const val EXTRA_SECRET = "secret"
    const val EXTRA_PER_APP_MODE = "per_app_mode"
    const val EXTRA_PER_APP_PACKAGES = "per_app_packages"
    const val EXTRA_IPV6 = "ipv6"
    const val EXTRA_BYPASS_LAN = "bypass_lan"
    const val EXTRA_MIXED_PORT = "mixed_port"

    const val EXTRA_RUNNING = "running"
    const val EXTRA_STATUS_MESSAGE = "status_message"

    private const val STATE_FILE_NAME = "vpn_state.json"

    fun defaultConfigPath(context: Context): String =
        File(context.noBackupFilesDir, "work/config.yaml").absolutePath

    fun defaultSocketPath(context: Context): String =
        File(context.noBackupFilesDir, "ipc/mihomo.sock").absolutePath

    private fun stateFile(context: Context): File {
        val ipcDir = File(context.noBackupFilesDir, "ipc")
        if (!ipcDir.exists()) {
            ipcDir.mkdirs()
        }
        try {
            Os.chmod(ipcDir.absolutePath, 448) // 0700
        } catch (_: Throwable) {
            // Best-effort permission tightening
        }
        return File(ipcDir, STATE_FILE_NAME)
    }

    fun readState(context: Context): VpnState {
        val file = stateFile(context)
        if (!file.isFile) {
            return VpnState(
                configPath = defaultConfigPath(context),
                socketPath = defaultSocketPath(context),
            )
        }
        return try {
            val json = JSONObject(file.readText(Charsets.UTF_8))
            VpnState(
                running = json.optBoolean("running", false),
                pid = json.optInt("pid", 0),
                statusMessage = json.optString("statusMessage", ""),
                configPath = json.optString("configPath", "").ifBlank { defaultConfigPath(context) },
                socketPath = json.optString("socketPath", "").ifBlank { defaultSocketPath(context) },
                secret = json.optString("secret", ""),
                perAppMode = json.optString("perAppMode", "all"),
                perAppPackagesCsv = json.optString("perAppPackagesCsv", ""),
                ipv6 = json.optBoolean("ipv6", false),
                bypassLan = json.optBoolean("bypassLan", true),
                mixedPort = json.optInt("mixedPort", 7890),
            )
        } catch (_: Throwable) {
            VpnState(
                configPath = defaultConfigPath(context),
                socketPath = defaultSocketPath(context),
            )
        }
    }

    fun writeState(context: Context, state: VpnState) {
        val target = stateFile(context)
        val tmp = File(target.parentFile, "$STATE_FILE_NAME.tmp.${android.os.Process.myPid()}")
        val json = JSONObject().apply {
            put("running", state.running)
            put("pid", state.pid)
            put("statusMessage", state.statusMessage)
            put("configPath", state.configPath)
            put("socketPath", state.socketPath)
            put("secret", state.secret)
            put("perAppMode", state.perAppMode)
            put("perAppPackagesCsv", state.perAppPackagesCsv)
            put("ipv6", state.ipv6)
            put("bypassLan", state.bypassLan)
            put("mixedPort", state.mixedPort)
        }
        try {
            tmp.writeText(json.toString(), Charsets.UTF_8)
            try {
                Os.chmod(tmp.absolutePath, 384) // 0600
            } catch (_: Throwable) {
            }
            if (!tmp.renameTo(target)) {
                target.writeText(json.toString(), Charsets.UTF_8)
                tmp.delete()
            }
        } catch (_: Throwable) {
            tmp.delete()
        }
    }

    fun isVpnProcessAlive(context: Context, pid: Int): Boolean {
        if (pid <= 0) return false
        val expectedProcess = "${context.packageName}:vpn"
        return try {
            val cmdline = File("/proc/$pid/cmdline")
            if (!cmdline.exists()) return false
            val text = cmdline.readText(Charsets.UTF_8)
            text.substringBefore('\u0000') == expectedProcess
        } catch (_: Throwable) {
            false
        }
    }

    fun queryLiveRunning(context: Context): Boolean {
        val state = readState(context)
        return state.running && isVpnProcessAlive(context, state.pid)
    }

    fun buildStartIntent(context: Context, state: VpnState): Intent =
        Intent(context, ClashVpnService::class.java).apply {
            action = ACTION_START
            putExtra(EXTRA_CONFIG_PATH, state.configPath)
            putExtra(EXTRA_SOCKET_PATH, state.socketPath)
            putExtra(EXTRA_SECRET, state.secret)
            putExtra(EXTRA_PER_APP_MODE, state.perAppMode)
            putExtra(EXTRA_PER_APP_PACKAGES, state.perAppPackagesCsv)
            putExtra(EXTRA_IPV6, state.ipv6)
            putExtra(EXTRA_BYPASS_LAN, state.bypassLan)
            putExtra(EXTRA_MIXED_PORT, state.mixedPort)
        }

    fun buildStopIntent(context: Context): Intent =
        Intent(context, ClashVpnService::class.java).apply {
            action = ACTION_STOP
        }
}
