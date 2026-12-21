package io.github.nix18.clashmacaron.vpn

import android.app.ActivityManager
import android.app.AlarmManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.os.SystemClock
import android.system.Os
import org.json.JSONObject
import java.io.File

internal data class VpnState(
    val running: Boolean = false,
    val desiredRunning: Boolean = false,
    val pid: Int = 0,
    val statusMessage: String = "",
    val configPath: String = "",
    val socketPath: String = "",
    val secret: String = "",
    val perAppMode: String = "all",
    val perAppPackagesCsv: String = "",
    val ipv6: Boolean = false,
    val bypassLan: Boolean = true,
    val allowBypass: Boolean = false,
    val mixedPort: Int = 7890,
    val mode: String = "rule",
    val startedAtMs: Long = 0L,
    val recoveryCount: Int = 0,
    val recoveryWindowStartMs: Long = 0L,
)

internal object VpnIpc {
    const val ACTION_START = "io.github.nix18.clashmacaron.vpn.ACTION_START"
    const val ACTION_STOP = "io.github.nix18.clashmacaron.vpn.ACTION_STOP"
    const val ACTION_SET_MODE = "io.github.nix18.clashmacaron.vpn.ACTION_SET_MODE"
    const val ACTION_VPN_STATE = "io.github.nix18.clashmacaron.vpn.ACTION_VPN_STATE"
    const val ACTION_KEEP_ALIVE_RECOVER = "io.github.nix18.clashmacaron.vpn.ACTION_KEEP_ALIVE_RECOVER"
    private const val REQ_KEEP_ALIVE_RECOVER = 4201

    const val EXTRA_CONFIG_PATH = "config_path"
    const val EXTRA_SOCKET_PATH = "socket_path"
    const val EXTRA_SECRET = "secret"
    const val EXTRA_PER_APP_MODE = "per_app_mode"
    const val EXTRA_PER_APP_PACKAGES = "per_app_packages"
    const val EXTRA_IPV6 = "ipv6"
    const val EXTRA_BYPASS_LAN = "bypass_lan"
    const val EXTRA_ALLOW_BYPASS = "allow_bypass"
    const val EXTRA_MIXED_PORT = "mixed_port"
    const val EXTRA_MODE = "mode"
    const val EXTRA_STARTED_AT_MS = "started_at_ms"

    const val EXTRA_RUNNING = "running"
    const val EXTRA_STATUS_MESSAGE = "status_message"

    private const val STATE_FILE_NAME = "vpn_state.json"

    fun defaultConfigPath(context: Context): String =
        File(context.noBackupFilesDir, "work/config.yaml").absolutePath

    fun defaultSocketPath(context: Context): String =
        File(context.noBackupFilesDir, "ipc/mihomo.sock").absolutePath

    fun normalizeMode(raw: String?): String = when (raw?.trim()?.lowercase()) {
        "global" -> "global"
        "direct" -> "direct"
        else -> "rule"
    }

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
                desiredRunning = json.optBoolean("desiredRunning", false),
                pid = json.optInt("pid", 0),
                statusMessage = json.optString("statusMessage", ""),
                configPath = json.optString("configPath", "").ifBlank { defaultConfigPath(context) },
                socketPath = json.optString("socketPath", "").ifBlank { defaultSocketPath(context) },
                secret = json.optString("secret", ""),
                perAppMode = json.optString("perAppMode", "all"),
                perAppPackagesCsv = json.optString("perAppPackagesCsv", ""),
                ipv6 = json.optBoolean("ipv6", false),
                bypassLan = json.optBoolean("bypassLan", true),
                allowBypass = json.optBoolean("allowBypass", false),
                mixedPort = json.optInt("mixedPort", 7890),
                mode = normalizeMode(json.optString("mode", "rule")),
                startedAtMs = json.optLong("startedAtMs", 0L),
                recoveryCount = json.optInt("recoveryCount", 0),
                recoveryWindowStartMs = json.optLong("recoveryWindowStartMs", 0L),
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
            put("desiredRunning", state.desiredRunning)
            put("pid", state.pid)
            put("statusMessage", state.statusMessage)
            put("configPath", state.configPath)
            put("socketPath", state.socketPath)
            put("secret", state.secret)
            put("perAppMode", state.perAppMode)
            put("perAppPackagesCsv", state.perAppPackagesCsv)
            put("ipv6", state.ipv6)
            put("bypassLan", state.bypassLan)
            put("allowBypass", state.allowBypass)
            put("mixedPort", state.mixedPort)
            put("mode", normalizeMode(state.mode))
            put("startedAtMs", state.startedAtMs)
            put("recoveryCount", state.recoveryCount)
            put("recoveryWindowStartMs", state.recoveryWindowStartMs)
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

    fun isUnixSocketAccepting(socketPath: String): Boolean {
        if (socketPath.isBlank()) return false
        val sockFile = File(socketPath)
        if (!sockFile.exists()) return false
        val socket = LocalSocket()
        return try {
            socket.connect(LocalSocketAddress(socketPath, LocalSocketAddress.Namespace.FILESYSTEM))
            true
        } catch (_: Throwable) {
            false
        } finally {
            try {
                socket.close()
            } catch (_: Throwable) {
            }
        }
    }

    fun isVpnProcessAlive(
        context: Context,
        pid: Int,
        socketPath: String = defaultSocketPath(context),
    ): Boolean {
        val expectedProcess = "${context.packageName}:vpn"

        // 1. Primary (SELinux-safe on Android 10-15): ActivityManager always reports all
        //    processes belonging to the caller's own UID (both UI and :vpn).
        try {
            val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
            val procs = am?.runningAppProcesses
            if (procs != null) {
                val matched = procs.any { proc ->
                    proc.processName == expectedProcess && (pid > 0 && proc.pid == pid)
                }
                if (matched) return true
            }
        } catch (_: Throwable) {
        }

        // 2. Secondary: live Unix Domain Socket probe on mihomo.sock (removed on stopCore).
        if (isUnixSocketAccepting(socketPath)) {
            return true
        }

        // 3. Legacy fallback: /proc/<pid>/cmdline on permissive kernels.
        if (pid > 0) {
            try {
                val cmdline = File("/proc/$pid/cmdline")
                if (cmdline.exists()) {
                    val text = cmdline.readText(Charsets.UTF_8)
                    if (text.substringBefore('\u0000') == expectedProcess) {
                        return true
                    }
                }
            } catch (_: Throwable) {
            }
        }
        return false
    }

    fun queryLiveRunning(context: Context): Boolean {
        val state = readState(context)
        return state.running && isVpnProcessAlive(context, state.pid, state.socketPath)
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
            putExtra(EXTRA_ALLOW_BYPASS, state.allowBypass)
            putExtra(EXTRA_MIXED_PORT, state.mixedPort)
            putExtra(EXTRA_MODE, normalizeMode(state.mode))
        }

    fun buildStopIntent(context: Context): Intent =
        Intent(context, ClashVpnService::class.java).apply {
            action = ACTION_STOP
        }

    fun buildSetModeIntent(context: Context, mode: String): Intent =
        Intent(context, ClashVpnService::class.java).apply {
            action = ACTION_SET_MODE
            putExtra(EXTRA_MODE, normalizeMode(mode))
        }

    private fun buildKeepAlivePendingIntent(context: Context, flags: Int): PendingIntent? {
        val intent = Intent(context, VpnKeepAliveReceiver::class.java).apply {
            action = ACTION_KEEP_ALIVE_RECOVER
        }
        return PendingIntent.getBroadcast(
            context,
            REQ_KEEP_ALIVE_RECOVER,
            intent,
            PendingIntent.FLAG_IMMUTABLE or flags,
        )
    }

    fun scheduleKeepAliveRecovery(context: Context, delayMs: Long = 1500L) {
        try {
            val am = context.getSystemService(Context.ALARM_SERVICE) as? AlarmManager ?: return
            val pi = buildKeepAlivePendingIntent(context, PendingIntent.FLAG_UPDATE_CURRENT) ?: return
            val triggerAt = SystemClock.elapsedRealtime() + delayMs.coerceAtLeast(500L)
            am.setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, triggerAt, pi)
        } catch (_: Throwable) {
        }
    }

    fun cancelKeepAliveRecovery(context: Context) {
        try {
            val am = context.getSystemService(Context.ALARM_SERVICE) as? AlarmManager ?: return
            val pi = buildKeepAlivePendingIntent(context, PendingIntent.FLAG_NO_CREATE) ?: return
            am.cancel(pi)
            pi.cancel()
        } catch (_: Throwable) {
        }
    }
}
