package io.github.nix18.clashmacaron

import android.Manifest
import android.app.ActivityManager
import android.app.NativeActivity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ComponentCallbacks2
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.net.Uri
import android.net.VpnService
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.Process
import android.os.SystemClock
import android.provider.OpenableColumns
import android.provider.Settings
import android.util.Log
import android.view.WindowManager
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.view.WindowCompat
import io.github.nix18.clashmacaron.vpn.VpnIpc
import io.github.nix18.clashmacaron.vpn.VpnState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

class ClashActivity : NativeActivity() {
    companion object {
        private const val TAG = "ClashActivity"
        private const val REQ_VPN_CONSENT = 4001
        private const val REQ_PICK_YAML = 4002
        private const val REQ_POST_NOTIFICATIONS = 4003
        private const val VPN_LAUNCH_GRACE_MS = 15000L
        private const val MAX_YAML_BYTES = 4 * 1024 * 1024 // 4 MiB
        private const val CLIPBOARD_TIMEOUT_MS = 1500L
        private const val COLOR_SYSTEM_BAR_LIGHT = 0xFFF7F3EC.toInt()
        private const val COLOR_SYSTEM_BAR_DARK = 0xFF1F1C22.toInt()
        private const val HEX_DIGITS = "0123456789abcdef"
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    @Volatile
    private var pendingStartState: VpnState? = null
    @Volatile
    private var consentPausedOnce: Boolean = false
    @Volatile
    private var vpnStartingUntilMs: Long = 0L
    @Volatile
    private var pendingInstallApkPath: String? = null
    @Volatile
    private var installPermissionPausedOnce: Boolean = false
    @Volatile
    private var hideFromRecentsEnabled: Boolean = true
    @Volatile
    private var lastVpnRunning: Boolean = false
    @Volatile
    private var lastDarkMode: Boolean = false
    private var vpnStateReceiverRegistered = false

    private val vpnStateReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action != VpnIpc.ACTION_VPN_STATE) return
            vpnStartingUntilMs = 0L
            val running = intent.getBooleanExtra(VpnIpc.EXTRA_RUNNING, false)
            lastVpnRunning = running
            applyExcludeFromRecents()
            val statusMessage = intent.getStringExtra(VpnIpc.EXTRA_STATUS_MESSAGE).orEmpty()
            val socketPath = intent.getStringExtra(VpnIpc.EXTRA_SOCKET_PATH).orEmpty()
            val secret = intent.getStringExtra(VpnIpc.EXTRA_SECRET).orEmpty()
            val mode = intent.getStringExtra(VpnIpc.EXTRA_MODE).orEmpty()
            val startedAtMs = intent.getLongExtra(VpnIpc.EXTRA_STARTED_AT_MS, 0L)
            safeNativeCall {
                NativeBridge.nativeOnVpnStateChanged(
                    running,
                    statusMessage,
                    socketPath,
                    secret,
                    mode,
                    startedAtMs,
                )
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        WindowCompat.setDecorFitsSystemWindows(window, false)
        lastDarkMode = isSystemDarkMode()
        applySystemBarAppearance(lastDarkMode)

        registerVpnStateReceiver()
        requestNotificationPermissionIfNeeded()
        syncVpnStateToNative()
        handleDeepLinkIntent(intent)
        handleOpenUpdateIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleDeepLinkIntent(intent)
        handleOpenUpdateIntent(intent)
    }

    override fun onResume() {
        super.onResume()
        safeNativeCall { NativeBridge.nativeOnLifecyclePause(false) }

        val pendingApk = pendingInstallApkPath
        if (pendingApk != null && installPermissionPausedOnce) {
            pendingInstallApkPath = null
            installPermissionPausedOnce = false
            val canInstall = Build.VERSION.SDK_INT < Build.VERSION_CODES.O ||
                packageManager.canRequestPackageInstalls()
            if (canInstall) {
                val apkFile = File(pendingApk)
                if (apkFile.isFile) {
                    launchApkInstaller(apkFile)
                }
            }
        }

        val pendingVpn = pendingStartState
        if (pendingVpn != null && consentPausedOnce) {
            pendingStartState = null
            consentPausedOnce = false
            if (VpnService.prepare(this) == null) {
                beginVpnLaunch(pendingVpn)
                return
            } else {
                vpnStartingUntilMs = 0L
                safeNativeCall {
                    NativeBridge.nativeOnVpnStateChanged(
                        false,
                        "VPN permission denied",
                        pendingVpn.socketPath,
                        pendingVpn.secret,
                        pendingVpn.mode,
                        0L,
                    )
                }
                return
            }
        }

        syncVpnStateToNative()
    }

    override fun onPause() {
        if (pendingStartState != null) {
            consentPausedOnce = true
        }
        if (pendingInstallApkPath != null) {
            installPermissionPausedOnce = true
        }
        applyExcludeFromRecents()
        safeNativeCall { NativeBridge.nativeOnLifecyclePause(true) }
        super.onPause()
    }

    override fun onStop() {
        super.onStop()
        if (!isChangingConfigurations) {
            safeNativeCall {
                NativeBridge.nativeOnTrimMemory(ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN)
            }
        }
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) {
            safeNativeCall { NativeBridge.nativeOnTrimMemory(level) }
        }
    }

    @Suppress("DEPRECATION")
    override fun onLowMemory() {
        super.onLowMemory()
        safeNativeCall {
            NativeBridge.nativeOnTrimMemory(ComponentCallbacks2.TRIM_MEMORY_COMPLETE)
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val dark = (newConfig.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
        if (dark != lastDarkMode) {
            lastDarkMode = dark
            safeNativeCall { NativeBridge.nativeOnSystemThemeChanged(dark) }
        }
    }

    override fun onDestroy() {
        val finishing = isFinishing
        if (vpnStateReceiverRegistered) {
            try {
                unregisterReceiver(vpnStateReceiver)
            } catch (_: Throwable) {
            }
            vpnStateReceiverRegistered = false
        }
        ioScope.cancel()
        super.onDestroy()
        if (finishing) {
            // ClashVpnService runs in android:process=":vpn", so terminating the UI
            // process on true Activity finish keeps the VPN tunnel alive while ensuring
            // the next launch initializes a fresh Slint AndroidPlatform without a stale
            // android_main / AndroidApp handle.
            Process.killProcess(Process.myPid())
        }
    }

    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        when (requestCode) {
            REQ_VPN_CONSENT -> {
                val pending = pendingStartState ?: return
                val granted = resultCode == RESULT_OK || VpnService.prepare(this) == null
                if (granted) {
                    pendingStartState = null
                    consentPausedOnce = false
                    beginVpnLaunch(pending)
                } else if (consentPausedOnce) {
                    pendingStartState = null
                    consentPausedOnce = false
                    vpnStartingUntilMs = 0L
                    safeNativeCall {
                        NativeBridge.nativeOnVpnStateChanged(
                            false,
                            "VPN permission denied",
                            pending.socketPath,
                            pending.secret,
                            pending.mode,
                            0L,
                        )
                    }
                }
                // Note: If `!consentPausedOnce`, some singleTask/OEM stacks emit an immediate
                // spurious RESULT_CANCELED before the VPN dialog opens; keep `pendingStartState`
                // intact so `onResume()` auto-starts after the user dismisses the dialog.
            }
            REQ_PICK_YAML -> {
                val uri = if (resultCode == RESULT_OK) data?.data else null
                if (uri != null) {
                    importYamlFromUriAsync(uri)
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // JNI-callable methods invoked by Rust (cm-android / clash_macaron)
    // -------------------------------------------------------------------------

    fun getNoBackupDirPath(): String {
        val dir = noBackupFilesDir
        if (!dir.exists()) {
            dir.mkdirs()
        }
        return dir.absolutePath
    }

    fun isSystemDarkMode(): Boolean =
        (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES

    fun getSystemLocaleTag(): String {
        val locale = resources.configuration.locales.get(0) ?: Locale.getDefault()
        return locale.toLanguageTag()
    }

    fun getPrimaryAbi(): String = Build.SUPPORTED_ABIS.firstOrNull().orEmpty()

    fun installApkFile(apkPath: String): Boolean {
        val sourceFile = File(apkPath)
        if (!sourceFile.isFile) {
            Log.w(TAG, "installApkFile: source APK not found at $apkPath")
            return false
        }

        val updatesDir = File(cacheDir, "updates").apply { mkdirs() }
        updatesDir.listFiles()?.forEach { child ->
            if (child.isFile) {
                child.delete()
            }
        }
        val stagedFile = File(updatesDir, "clash-macaron-update.apk")
        try {
            sourceFile.copyTo(stagedFile, overwrite = true)
        } catch (t: Throwable) {
            Log.e(TAG, "installApkFile: failed to stage APK into cache/updates", t)
            return false
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !packageManager.canRequestPackageInstalls()) {
            pendingInstallApkPath = stagedFile.absolutePath
            installPermissionPausedOnce = false
            runOnUiThread {
                try {
                    val permIntent = Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:$packageName"),
                    ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    startActivity(permIntent)
                } catch (t: Throwable) {
                    Log.e(TAG, "Failed to open unknown app sources settings", t)
                    pendingInstallApkPath = null
                }
            }
            return false
        }

        pendingInstallApkPath = null
        runOnUiThread {
            launchApkInstaller(stagedFile)
        }
        return true
    }

    fun requestStartVpn(
        configPath: String,
        socketPath: String,
        secret: String,
        perAppMode: String,
        perAppPackagesCsv: String,
        ipv6: Boolean,
        bypassLan: Boolean,
        allowBypass: Boolean,
        mixedPort: Int,
    ): Boolean {
        val existing = VpnIpc.readState(this)
        val requested = VpnState(
            running = existing.running,
            pid = existing.pid,
            statusMessage = existing.statusMessage,
            configPath = configPath.ifBlank { VpnIpc.defaultConfigPath(this) },
            socketPath = socketPath.ifBlank { VpnIpc.defaultSocketPath(this) },
            secret = secret,
            perAppMode = perAppMode.ifBlank { "all" },
            perAppPackagesCsv = perAppPackagesCsv,
            ipv6 = ipv6,
            bypassLan = bypassLan,
            allowBypass = allowBypass,
            mixedPort = mixedPort,
            mode = existing.mode,
        )
        VpnIpc.writeState(this, requested)

        val prepareIntent = VpnService.prepare(this)
        if (prepareIntent != null) {
            pendingStartState = requested
            consentPausedOnce = false
            runOnUiThread {
                try {
                    @Suppress("DEPRECATION")
                    startActivityForResult(prepareIntent, REQ_VPN_CONSENT)
                } catch (t: Throwable) {
                    Log.e(TAG, "Failed to launch VPN consent dialog", t)
                    pendingStartState = null
                    consentPausedOnce = false
                    vpnStartingUntilMs = 0L
                    safeNativeCall {
                        NativeBridge.nativeOnVpnStateChanged(
                            false,
                            t.message ?: "VPN consent error",
                            requested.socketPath,
                            requested.secret,
                            requested.mode,
                            0L,
                        )
                    }
                }
            }
            return false
        }

        beginVpnLaunch(requested)
        return true
    }

    fun requestStopVpn() {
        pendingStartState = null
        consentPausedOnce = false
        vpnStartingUntilMs = 0L
        lastVpnRunning = false
        applyExcludeFromRecents()
        VpnIpc.cancelKeepAliveRecovery(this)
        val state = VpnIpc.readState(this)
        if (!VpnIpc.isVpnProcessAlive(this, state.pid, state.socketPath)) {
            val stopped = state.copy(
                running = false,
                desiredRunning = false,
                pid = 0,
                startedAtMs = 0L,
                statusMessage = getString(R.string.vpn_status_stopped),
            )
            VpnIpc.writeState(this, stopped)
            safeNativeCall {
                NativeBridge.nativeOnVpnStateChanged(
                    false,
                    stopped.statusMessage,
                    stopped.socketPath,
                    stopped.secret,
                    stopped.mode,
                    0L,
                )
            }
            return
        }
        try {
            startService(VpnIpc.buildStopIntent(this))
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to send stop intent to ClashVpnService", t)
        }
    }

    fun requestVpnStateSync() {
        syncVpnStateToNative()
    }

    fun queryVpnRunning(): Boolean = VpnIpc.queryLiveRunning(this)

    fun readClipboardText(): String {
        val result = AtomicReference("")
        runOnMainSync {
            try {
                val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                val clip = cm?.primaryClip
                if (clip != null && clip.itemCount > 0) {
                    val text = clip.getItemAt(0).coerceToText(this)?.toString().orEmpty()
                    result.set(text)
                }
            } catch (t: Throwable) {
                Log.w(TAG, "readClipboardText failed", t)
            }
        }
        return result.get()
    }

    fun writeClipboardText(text: String): Boolean {
        val ok = AtomicBoolean(false)
        runOnMainSync {
            try {
                val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                if (cm != null) {
                    cm.setPrimaryClip(ClipData.newPlainText("clash-macaron", text))
                    ok.set(true)
                }
            } catch (t: Throwable) {
                Log.w(TAG, "writeClipboardText failed", t)
            }
        }
        return ok.get()
    }

    fun openYamlFilePicker() {
        runOnUiThread {
            val pickerIntent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                putExtra(
                    Intent.EXTRA_MIME_TYPES,
                    arrayOf(
                        "application/x-yaml",
                        "text/yaml",
                        "text/x-yaml",
                        "text/plain",
                        "application/octet-stream",
                    ),
                )
            }
            try {
                @Suppress("DEPRECATION")
                startActivityForResult(pickerIntent, REQ_PICK_YAML)
            } catch (t: Throwable) {
                Log.e(TAG, "Failed to open SAF YAML picker", t)
            }
        }
    }

    @JvmOverloads
    fun loadInstalledAppsAsync(includeSystem: Boolean = false) {
        ioScope.launch {
            try {
                val pm = packageManager
                val apps = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    pm.getInstalledApplications(PackageManager.ApplicationInfoFlags.of(0L))
                } else {
                    @Suppress("DEPRECATION")
                    pm.getInstalledApplications(0)
                }

                val selectedPackages = if (!includeSystem) {
                    VpnIpc.readState(this@ClashActivity)
                        .perAppPackagesCsv
                        .split(",")
                        .asSequence()
                        .map { it.trim() }
                        .filter { it.isNotEmpty() }
                        .toHashSet()
                } else {
                    emptySet()
                }

                data class AppEntry(val packageName: String, val label: String, val isSystem: Boolean)

                val entries = ArrayList<AppEntry>(apps.size)
                for (info in apps) {
                    val isSystem = (info.flags and ApplicationInfo.FLAG_SYSTEM) != 0
                    val isUpdatedSystem = (info.flags and ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) != 0
                    val pkg = info.packageName
                    // Avoid calling pm.getApplicationLabel() on ~250+ untouched system APKs when
                    // Show System is off (each call permanently caches that APK's ApkAssets/StringPool
                    // in ART). Still emit the package name so one-tap Smart Presets (GMS/Play/OEM)
                    // match 100% accurately without opening system APK assets.
                    val loadHumanLabel = includeSystem || !isSystem || isUpdatedSystem || pkg in selectedPackages
                    val label = if (loadHumanLabel) {
                        try {
                            pm.getApplicationLabel(info)?.toString()?.takeIf { it.isNotBlank() } ?: pkg
                        } catch (_: Throwable) {
                            pkg
                        }
                    } else {
                        pkg
                    }
                    entries.add(AppEntry(pkg, label, isSystem))
                }
                entries.sortWith(compareBy<AppEntry> { it.isSystem }.thenBy { it.label.lowercase(Locale.ROOT) })

                val sb = StringBuilder(entries.size * 72 + 2)
                sb.append('[')
                for (idx in entries.indices) {
                    if (idx > 0) sb.append(',')
                    val entry = entries[idx]
                    sb.append("{\"packageName\":")
                    appendJsonEscaped(sb, entry.packageName)
                    sb.append(",\"label\":")
                    appendJsonEscaped(sb, entry.label)
                    sb.append(",\"isSystem\":")
                    sb.append(entry.isSystem)
                    sb.append('}')
                }
                sb.append(']')

                safeNativeCall {
                    NativeBridge.nativeOnInstalledAppsLoaded(sb.toString())
                }
            } catch (t: Throwable) {
                Log.e(TAG, "loadInstalledAppsAsync failed", t)
                safeNativeCall { NativeBridge.nativeOnInstalledAppsLoaded("[]") }
            }
        }
    }

    private fun appendJsonEscaped(sb: StringBuilder, value: String) {
        sb.append('"')
        for (i in 0 until value.length) {
            when (val ch = value[i]) {
                '"' -> sb.append("\\\"")
                '\\' -> sb.append("\\\\")
                '\b' -> sb.append("\\b")
                '\u000C' -> sb.append("\\f")
                '\n' -> sb.append("\\n")
                '\r' -> sb.append("\\r")
                '\t' -> sb.append("\\t")
                else -> {
                    if (ch.code < 0x20) {
                        sb.append("\\u00")
                        sb.append(HEX_DIGITS[(ch.code ushr 4) and 0xF])
                        sb.append(HEX_DIGITS[ch.code and 0xF])
                    } else {
                        sb.append(ch)
                    }
                }
            }
        }
        sb.append('"')
    }

    fun setBootAutoStartEnabled(enabled: Boolean) {
        try {
            val component = ComponentName(this, BootReceiver::class.java)
            val newState = if (enabled) {
                PackageManager.COMPONENT_ENABLED_STATE_ENABLED
            } else {
                PackageManager.COMPONENT_ENABLED_STATE_DISABLED
            }
            packageManager.setComponentEnabledSetting(
                component,
                newState,
                PackageManager.DONT_KILL_APP,
            )
        } catch (t: Throwable) {
            Log.w(TAG, "setBootAutoStartEnabled($enabled) failed", t)
        }
    }

    fun moveAppToBack() {
        runOnUiThread {
            moveTaskToBack(true)
        }
    }

    fun applyThemeSystemBars(isDark: Boolean) {
        runOnUiThread {
            applySystemBarAppearance(isDark)
        }
    }

    fun setHideFromRecentsEnabled(enabled: Boolean) {
        hideFromRecentsEnabled = enabled
        applyExcludeFromRecents()
    }

    fun isIgnoringBatteryOptimizations(): Boolean {
        return try {
            val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
            pm?.isIgnoringBatteryOptimizations(packageName) == true
        } catch (_: Throwable) {
            false
        }
    }

    fun requestIgnoreBatteryOptimizations() {
        runOnUiThread {
            try {
                val intent = Intent(
                    Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                    Uri.parse("package:$packageName"),
                ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                startActivity(intent)
            } catch (_: Throwable) {
                try {
                    startActivity(
                        Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
                            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    )
                } catch (_: Throwable) {
                    try {
                        startActivity(
                            Intent(
                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                Uri.parse("package:$packageName"),
                            ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                        )
                    } catch (t: Throwable) {
                        Log.w(TAG, "Failed to open battery optimization settings", t)
                    }
                }
            }
        }
    }

    fun openSystemVpnSettings() {
        runOnUiThread {
            try {
                startActivity(
                    Intent(Settings.ACTION_VPN_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                )
            } catch (_: Throwable) {
                try {
                    startActivity(
                        Intent(Settings.ACTION_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    )
                } catch (t: Throwable) {
                    Log.w(TAG, "Failed to open system VPN settings", t)
                }
            }
        }
    }

    /**
     * Read-only query of Android's system Private DNS mode (`off` / `opportunistic` / `hostname`).
     * Never modifies system settings.
     */
    fun getPrivateDnsMode(): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
            return "off"
        }
        return try {
            val raw = Settings.Global.getString(contentResolver, "private_dns_mode")
                ?.trim()
                ?.lowercase(Locale.ROOT)
                .orEmpty()
                .ifEmpty {
                    Settings.Global.getString(contentResolver, "private_dns_default_mode")
                        ?.trim()
                        ?.lowercase(Locale.ROOT)
                        .orEmpty()
                }
            when (raw) {
                "off" -> "off"
                "hostname" -> "hostname"
                "opportunistic", "" -> "opportunistic"
                else -> raw
            }
        } catch (_: Throwable) {
            "off"
        }
    }

    /**
     * Read-only query of Android's configured Private DNS provider hostname (used when mode is `hostname`).
     */
    fun getPrivateDnsSpecifier(): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
            return ""
        }
        return try {
            Settings.Global.getString(contentResolver, "private_dns_specifier")
                ?.trim()
                .orEmpty()
        } catch (_: Throwable) {
            ""
        }
    }

    fun openSystemNetworkSettings() {
        runOnUiThread {
            val intents = listOf(
                Intent(Settings.ACTION_WIRELESS_SETTINGS),
                Intent(Settings.ACTION_SETTINGS),
            )
            for (intent in intents) {
                try {
                    startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                    return@runOnUiThread
                } catch (_: Throwable) {
                }
            }
            Log.w(TAG, "Failed to open system network / Private DNS settings")
        }
    }

    // -------------------------------------------------------------------------
    // Internal helpers
    // -------------------------------------------------------------------------

    private fun applyExcludeFromRecents() {
        val shouldExclude = hideFromRecentsEnabled &&
            (lastVpnRunning || SystemClock.elapsedRealtime() < vpnStartingUntilMs)
        runOnUiThread {
            try {
                val am = getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
                am?.appTasks?.forEach { task ->
                    task.setExcludeFromRecents(shouldExclude)
                }
            } catch (t: Throwable) {
                Log.w(TAG, "setExcludeFromRecents($shouldExclude) failed", t)
            }
        }
    }

    private fun beginVpnLaunch(state: VpnState) {
        vpnStartingUntilMs = SystemClock.elapsedRealtime() + VPN_LAUNCH_GRACE_MS
        applyExcludeFromRecents()
        launchVpnService(state)
    }

    private fun launchApkInstaller(apkFile: File) {
        try {
            val contentUri = FileProvider.getUriForFile(
                this,
                "$packageName.fileprovider",
                apkFile,
            )
            val installIntent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(contentUri, "application/vnd.android.package-archive")
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            startActivity(installIntent)
        } catch (t: Throwable) {
            Log.e(TAG, "Failed to launch Android APK installer for ${apkFile.absolutePath}", t)
        }
    }

    private fun launchVpnService(state: VpnState) {
        try {
            ContextCompat.startForegroundService(this, VpnIpc.buildStartIntent(this, state))
        } catch (t: Throwable) {
            vpnStartingUntilMs = 0L
            Log.e(TAG, "Failed to start ClashVpnService", t)
            safeNativeCall {
                NativeBridge.nativeOnVpnStateChanged(
                    false,
                    t.message ?: "Failed to start VPN service",
                    state.socketPath,
                    state.secret,
                    state.mode,
                    0L,
                )
            }
        }
    }

    private fun registerVpnStateReceiver() {
        val filter = IntentFilter(VpnIpc.ACTION_VPN_STATE)
        ContextCompat.registerReceiver(
            this,
            vpnStateReceiver,
            filter,
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        vpnStateReceiverRegistered = true
    }

    private fun syncVpnStateToNative() {
        val state = VpnIpc.readState(this)
        val liveRunning = state.running && VpnIpc.isVpnProcessAlive(this, state.pid, state.socketPath)
        lastVpnRunning = liveRunning
        applyExcludeFromRecents()
        if (!liveRunning && SystemClock.elapsedRealtime() < vpnStartingUntilMs) {
            // Avoid overwriting an in-flight Connecting startup before `:vpn` finishes bootstrapping.
            return
        }
        val msg = if (liveRunning) state.statusMessage else getString(R.string.vpn_status_stopped)
        val startedAtMs = if (liveRunning) state.startedAtMs else 0L
        safeNativeCall {
            NativeBridge.nativeOnVpnStateChanged(
                liveRunning,
                msg,
                state.socketPath,
                state.secret,
                state.mode,
                startedAtMs,
            )
        }
    }

    fun showUpdateNotification(version: String, sizeText: String) {
        val cleanVer = version.trim()
        if (cleanVer.isEmpty()) return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.POST_NOTIFICATIONS,
            ) == PackageManager.PERMISSION_GRANTED
            if (!granted) return
        }
        try {
            val nm = getSystemService(NotificationManager::class.java) ?: return
            val channel = NotificationChannel(
                UpdateActionReceiver.UPDATE_CHANNEL_ID,
                getString(R.string.update_channel_name),
                NotificationManager.IMPORTANCE_DEFAULT,
            ).apply {
                description = getString(R.string.update_channel_desc)
            }
            nm.createNotificationChannel(channel)

            val openIntent = Intent(this, ClashActivity::class.java).apply {
                flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
                putExtra(UpdateActionReceiver.EXTRA_OPEN_UPDATE_SETTINGS, true)
            }
            val openPending = PendingIntent.getActivity(
                this,
                UpdateActionReceiver.NOTIF_ID_UPDATE,
                openIntent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )

            val ignoreIntent = Intent(this, UpdateActionReceiver::class.java).apply {
                action = UpdateActionReceiver.ACTION_IGNORE_UPDATE
                putExtra(UpdateActionReceiver.EXTRA_VERSION, cleanVer)
            }
            val ignorePending = PendingIntent.getBroadcast(
                this,
                UpdateActionReceiver.NOTIF_ID_UPDATE + 1,
                ignoreIntent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )

            val bodyText = if (sizeText.isNotBlank()) {
                getString(R.string.update_notif_body_size_fmt, cleanVer, sizeText)
            } else {
                getString(R.string.update_notif_body_fmt, cleanVer)
            }

            val notification = NotificationCompat.Builder(this, UpdateActionReceiver.UPDATE_CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_tile_cat)
                .setContentTitle(getString(R.string.update_notif_title))
                .setContentText(bodyText)
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(openPending)
                .addAction(0, getString(R.string.update_action_view), openPending)
                .addAction(0, getString(R.string.update_action_ignore), ignorePending)
                .build()

            nm.notify(UpdateActionReceiver.NOTIF_ID_UPDATE, notification)
        } catch (t: Throwable) {
            Log.w(TAG, "showUpdateNotification($cleanVer) failed", t)
        }
    }

    fun cancelUpdateNotification() {
        try {
            val nm = getSystemService(NotificationManager::class.java)
            nm?.cancel(UpdateActionReceiver.NOTIF_ID_UPDATE)
        } catch (_: Throwable) {
        }
    }

    private fun handleOpenUpdateIntent(intent: Intent?) {
        if (intent?.getBooleanExtra(UpdateActionReceiver.EXTRA_OPEN_UPDATE_SETTINGS, false) == true) {
            intent.removeExtra(UpdateActionReceiver.EXTRA_OPEN_UPDATE_SETTINGS)
            safeNativeCall { NativeBridge.nativeOnOpenUpdateSettings() }
        }
    }

    private fun handleDeepLinkIntent(intent: Intent?) {
        if (intent?.action != Intent.ACTION_VIEW) return
        val data = intent.data ?: return
        val scheme = data.scheme?.lowercase(Locale.ROOT) ?: return
        if (scheme == "clash" || scheme == "mihomo") {
            val url = data.toString()
            if (url.isNotBlank()) {
                safeNativeCall { NativeBridge.nativeOnDeepLink(url) }
            }
        }
    }

    private fun importYamlFromUriAsync(uri: Uri) {
        ioScope.launch {
            try {
                val displayName = resolveDocumentDisplayName(uri) ?: "imported.yaml"
                val content = readBoundedUtf8(uri, MAX_YAML_BYTES)
                if (content != null) {
                    safeNativeCall { NativeBridge.nativeOnYamlImported(displayName, content) }
                } else {
                    Log.w(TAG, "Imported YAML exceeded 4 MiB limit or could not be read: $uri")
                }
            } catch (t: Throwable) {
                Log.e(TAG, "Failed to import YAML from $uri", t)
            }
        }
    }

    private fun resolveDocumentDisplayName(uri: Uri): String? {
        return try {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) cursor.getString(idx)?.takeIf { it.isNotBlank() } else null
                } else {
                    null
                }
            }
        } catch (_: Throwable) {
            null
        }
    }

    private fun readBoundedUtf8(uri: Uri, maxBytes: Int): String? {
        contentResolver.openInputStream(uri)?.use { input ->
            val out = ByteArrayOutputStream()
            val buf = ByteArray(16 * 1024)
            var total = 0
            while (true) {
                val read = input.read(buf)
                if (read <= 0) break
                total += read
                if (total > maxBytes) {
                    return null
                }
                out.write(buf, 0, read)
            }
            return out.toString(Charsets.UTF_8.name())
        }
        return null
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val granted = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.POST_NOTIFICATIONS,
        ) == PackageManager.PERMISSION_GRANTED
        if (!granted) {
            ActivityCompat.requestPermissions(
                this,
                arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                REQ_POST_NOTIFICATIONS,
            )
        }
    }

    private fun applySystemBarAppearance(isDark: Boolean) {
        try {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                @Suppress("DEPRECATION")
                run {
                    window.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS)
                    val barColor = if (isDark) COLOR_SYSTEM_BAR_DARK else COLOR_SYSTEM_BAR_LIGHT
                    window.statusBarColor = barColor
                    window.navigationBarColor = barColor
                }
            }
            val controller = WindowCompat.getInsetsController(window, window.decorView)
            controller.isAppearanceLightStatusBars = !isDark
            controller.isAppearanceLightNavigationBars = !isDark
        } catch (_: Throwable) {
        }
    }

    private fun runOnMainSync(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            block()
            return
        }
        val latch = CountDownLatch(1)
        mainHandler.post {
            try {
                block()
            } finally {
                latch.countDown()
            }
        }
        try {
            latch.await(CLIPBOARD_TIMEOUT_MS, TimeUnit.MILLISECONDS)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
    }

    private inline fun safeNativeCall(block: () -> Unit) {
        try {
            block()
        } catch (e: UnsatisfiedLinkError) {
            Log.w(TAG, "Native library not ready for callback", e)
        }
    }
}
