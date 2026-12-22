package io.github.nix18.clashmacaron.vpn

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.ProxyInfo
import android.net.VpnService
import android.os.Build
import android.os.PowerManager
import android.os.Process
import android.os.SystemClock
import android.service.quicksettings.TileService
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import io.github.nix18.clashmacaron.ClashActivity
import io.github.nix18.clashmacaron.ClashTileService
import io.github.nix18.clashmacaron.R
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.io.File
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.security.SecureRandom
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

class ClashVpnService : VpnService() {
    companion object {
        private const val TAG = "ClashVpnService"
        private const val NOTIF_CHANNEL_ID = "clash_macaron_vpn"
        private const val NOTIF_ID = 1001
        private const val NOTIF_REQ_OPEN = 0
        private const val NOTIF_REQ_STOP = 1
        private const val NOTIF_REQ_MODE_RULE = 11
        private const val NOTIF_REQ_MODE_GLOBAL = 12
        private const val NOTIF_REQ_MODE_DIRECT = 13

        private const val TUN_MTU = 1500
        private const val MAX_CACHE_DB_BYTES = 4L * 1024L * 1024L
        private const val CORE_GC_TRIM_MIN_INTERVAL_MS = 30_000L
        private const val CORE_GC_SCREEN_OFF_MIN_INTERVAL_MS = 90_000L
        private const val TUN_IPV4_ADDR = "172.19.0.1"
        private const val TUN_IPV4_PREFIX = 30
        private const val TUN_IPV4_DNS = "172.19.0.2"
        private const val TUN_IPV6_ADDR = "fdfe:dcba:9876::1"
        private const val TUN_IPV6_PREFIX = 126
        private const val TUN_IPV6_DNS = "fdfe:dcba:9876::2"
        private const val TUN_STACK = "gvisor"
        private const val HEX_CHARS = "0123456789abcdef"

        // Exact complement of 0.0.0.0/0 minus LAN/loopback/link-local/CGNAT/multicast/reserved,
        // while keeping 172.19.0.0/30 routed so TUN DNS (172.19.0.2) enters the tunnel.
        private val BYPASS_LAN_IPV4_ROUTES: List<Pair<String, Int>> = listOf(
            "1.0.0.0" to 8,
            "2.0.0.0" to 7,
            "4.0.0.0" to 6,
            "8.0.0.0" to 7,
            "11.0.0.0" to 8,
            "12.0.0.0" to 6,
            "16.0.0.0" to 4,
            "32.0.0.0" to 3,
            "64.0.0.0" to 3,
            "96.0.0.0" to 6,
            "100.0.0.0" to 10,
            "100.128.0.0" to 9,
            "101.0.0.0" to 8,
            "102.0.0.0" to 7,
            "104.0.0.0" to 5,
            "112.0.0.0" to 5,
            "120.0.0.0" to 6,
            "124.0.0.0" to 7,
            "126.0.0.0" to 8,
            "128.0.0.0" to 3,
            "160.0.0.0" to 5,
            "168.0.0.0" to 8,
            "169.0.0.0" to 9,
            "169.128.0.0" to 10,
            "169.192.0.0" to 11,
            "169.224.0.0" to 12,
            "169.240.0.0" to 13,
            "169.248.0.0" to 14,
            "169.252.0.0" to 15,
            "169.255.0.0" to 16,
            "170.0.0.0" to 7,
            "172.0.0.0" to 12,
            "172.19.0.0" to 30,
            "172.32.0.0" to 11,
            "172.64.0.0" to 10,
            "172.128.0.0" to 9,
            "173.0.0.0" to 8,
            "174.0.0.0" to 7,
            "176.0.0.0" to 4,
            "192.0.0.0" to 9,
            "192.128.0.0" to 11,
            "192.160.0.0" to 13,
            "192.169.0.0" to 16,
            "192.170.0.0" to 15,
            "192.172.0.0" to 14,
            "192.176.0.0" to 12,
            "192.192.0.0" to 10,
            "193.0.0.0" to 8,
            "194.0.0.0" to 7,
            "196.0.0.0" to 6,
            "200.0.0.0" to 5,
            "208.0.0.0" to 4,
        )

        // Android ProxyInfo exclusion list uses glob patterns (NOT CIDR notation).
        private val HTTP_PROXY_BYPASS_LIST: List<String> = listOf(
            "localhost",
            "*.local",
            "127.*",
            "10.*",
            "172.16.*",
            "172.17.*",
            "172.18.*",
            "172.19.*",
            "172.2*",
            "172.30.*",
            "172.31.*",
            "192.168.*",
        )
    }

    private data class TrackedNetwork(
        @Volatile var linkProperties: LinkProperties? = null,
        @Volatile var losingDeadlineMs: Long = 0L,
    )

    private class RankedUnderlying(
        val networks: Array<Network>,
        val dnsCsv: String,
        val primaryLinkSignature: String,
    )

    private val workerExecutor = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "clash-vpn-worker").apply { isDaemon = false }
    }
    private val workerDispatcher = workerExecutor.asCoroutineDispatcher()
    private val serviceScope = CoroutineScope(SupervisorJob() + workerDispatcher)

    private var connectivityManager: ConnectivityManager? = null
    private var notificationManager: NotificationManager? = null
    private var powerManager: PowerManager? = null
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private val underlyingNetworks = ConcurrentHashMap<Network, TrackedNetwork>()
    @Volatile
    private var preferredInitialNetwork: Network? = null
    private var lastPushedDnsCsv: String = ""
    private var lastAppliedUnderlyingIds: List<Long> = emptyList()
    private var lastPrimaryLinkSignature: String = ""

    private val screenInteractive = AtomicBoolean(true)
    private val lastCoreGcElapsedMs = AtomicLong(0L)
    private var screenReceiverRegistered = false
    private val notifWakeChannel = Channel<Unit>(Channel.CONFLATED)
    private var notifTickerJob: Job? = null
    private var lastNotifKey: String = ""

    private val openActivityPendingIntent: PendingIntent by lazy {
        val openIntent = Intent(this, ClashActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        PendingIntent.getActivity(
            this,
            NOTIF_REQ_OPEN,
            openIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    private val ruleModePendingIntent: PendingIntent by lazy {
        buildModeActionPendingIntent(NOTIF_REQ_MODE_RULE, "rule")
    }

    private val globalModePendingIntent: PendingIntent by lazy {
        buildModeActionPendingIntent(NOTIF_REQ_MODE_GLOBAL, "global")
    }

    private val directModePendingIntent: PendingIntent by lazy {
        buildModeActionPendingIntent(NOTIF_REQ_MODE_DIRECT, "direct")
    }

    @Volatile
    private var coreInitialized = false
    private var coreActive = false
    private val destroyed = AtomicBoolean(false)
    @Volatile
    private var userRequestedStop = false
    @Volatile
    private var isRunning = false
    private var currentState: VpnState = VpnState()

    private val screenStateReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                Intent.ACTION_SCREEN_OFF -> {
                    screenInteractive.set(false)
                    if (isRunning) {
                        triggerCoreGc(minIntervalMs = CORE_GC_SCREEN_OFF_MIN_INTERVAL_MS)
                    }
                }
                Intent.ACTION_SCREEN_ON, Intent.ACTION_USER_PRESENT -> {
                    screenInteractive.set(true)
                    notifWakeChannel.trySend(Unit)
                }
            }
        }
    }

    override fun onCreate() {
        super.onCreate()
        connectivityManager = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        notificationManager = getSystemService(NotificationManager::class.java)
        powerManager = getSystemService(Context.POWER_SERVICE) as? PowerManager
        screenInteractive.set(powerManager?.isInteractive ?: true)
        ensureNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (destroyed.get()) {
            return START_NOT_STICKY
        }
        val action = intent?.action
        if (action == VpnIpc.ACTION_STOP) {
            userRequestedStop = true
            VpnIpc.cancelKeepAliveRecovery(this)
            serviceScope.launch {
                stopVpnInternal(getString(R.string.vpn_status_stopped), clearDesired = true)
                ServiceCompat.stopForeground(this@ClashVpnService, ServiceCompat.STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
            return START_NOT_STICKY
        }

        if (action == VpnIpc.ACTION_SET_MODE) {
            val targetMode = VpnIpc.normalizeMode(intent.getStringExtra(VpnIpc.EXTRA_MODE))
            serviceScope.launch {
                handleSetModeFromNotification(targetMode)
            }
            return START_STICKY
        }

        userRequestedStop = false
        VpnIpc.cancelKeepAliveRecovery(this)
        // Must enter foreground immediately to satisfy Android FGS startup budget.
        enterForeground(buildStatusNotification(getString(R.string.vpn_status_connecting)))

        val saved = VpnIpc.readState(this)
        val rawStartState = when (action) {
            VpnIpc.ACTION_START -> VpnState(
                running = false,
                desiredRunning = true,
                pid = Process.myPid(),
                statusMessage = getString(R.string.vpn_status_connecting),
                configPath = intent.getStringExtra(VpnIpc.EXTRA_CONFIG_PATH)
                    ?.takeIf { it.isNotBlank() } ?: saved.configPath,
                socketPath = intent.getStringExtra(VpnIpc.EXTRA_SOCKET_PATH)
                    ?.takeIf { it.isNotBlank() } ?: saved.socketPath,
                secret = intent.getStringExtra(VpnIpc.EXTRA_SECRET)
                    ?.takeIf { it.isNotBlank() } ?: saved.secret,
                perAppMode = intent.getStringExtra(VpnIpc.EXTRA_PER_APP_MODE)
                    ?.takeIf { it.isNotBlank() } ?: saved.perAppMode,
                perAppPackagesCsv = intent.getStringExtra(VpnIpc.EXTRA_PER_APP_PACKAGES)
                    ?: saved.perAppPackagesCsv,
                ipv6 = intent.getBooleanExtra(VpnIpc.EXTRA_IPV6, saved.ipv6),
                bypassLan = intent.getBooleanExtra(VpnIpc.EXTRA_BYPASS_LAN, saved.bypassLan),
                allowBypass = intent.getBooleanExtra(VpnIpc.EXTRA_ALLOW_BYPASS, saved.allowBypass),
                mixedPort = intent.getIntExtra(VpnIpc.EXTRA_MIXED_PORT, saved.mixedPort),
                mode = VpnIpc.normalizeMode(intent.getStringExtra(VpnIpc.EXTRA_MODE) ?: saved.mode),
                startedAtMs = 0L,
            )
            // Handles Always-On VPN (VpnService.SERVICE_INTERFACE) and sticky restarts (intent == null).
            else -> saved.copy(
                running = false,
                desiredRunning = true,
                pid = Process.myPid(),
                statusMessage = getString(R.string.vpn_status_connecting),
                startedAtMs = 0L,
            )
        }
        val startState = if (rawStartState.secret.isBlank()) {
            val generated = rawStartState.copy(secret = generateHexSecret256())
            VpnIpc.writeState(this, generated.copy(running = false, pid = 0))
            generated
        } else {
            rawStartState
        }

        serviceScope.launch {
            startVpnInternal(startState)
        }
        return START_STICKY
    }

    override fun onRevoke() {
        Log.w(TAG, "VPN permission revoked by system")
        userRequestedStop = true
        VpnIpc.cancelKeepAliveRecovery(this)
        if (destroyed.get()) return
        serviceScope.launch {
            stopVpnInternal(getString(R.string.vpn_status_stopped), clearDesired = true)
            ServiceCompat.stopForeground(this@ClashVpnService, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        // Keep `:vpn` alive when the UI task is swiped from Android Recent Tasks.
        if (isRunning && !userRequestedStop && !destroyed.get()) {
            Log.i(TAG, "UI task removed while VPN active; reinforcing foreground keep-alive")
            try {
                enterForeground(buildLiveNotification(currentState.mode, 0L, 0L, 0L, 0L))
                refreshLiveNotification(force = true)
            } catch (t: Throwable) {
                Log.w(TAG, "Failed to reinforce foreground notification onTaskRemoved", t)
            }
            VpnIpc.scheduleKeepAliveRecovery(this, 1500L)
        }
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        triggerCoreGc(minIntervalMs = CORE_GC_TRIM_MIN_INTERVAL_MS)
    }

    @Suppress("DEPRECATION")
    override fun onLowMemory() {
        super.onLowMemory()
        triggerCoreGc(minIntervalMs = CORE_GC_TRIM_MIN_INTERVAL_MS)
    }

    private fun triggerCoreGc(minIntervalMs: Long = CORE_GC_TRIM_MIN_INTERVAL_MS) {
        if (destroyed.get() || !coreInitialized) return
        val now = SystemClock.elapsedRealtime()
        while (true) {
            val prev = lastCoreGcElapsedMs.get()
            if (prev > 0L && (now - prev) < minIntervalMs) {
                return
            }
            if (lastCoreGcElapsedMs.compareAndSet(prev, now)) {
                break
            }
        }
        serviceScope.launch {
            if (!destroyed.get() && coreInitialized) {
                try {
                    ClashCoreBridge.nativeForceGc()
                } catch (t: Throwable) {
                    Log.w(TAG, "nativeForceGc failed", t)
                }
            }
        }
    }

    override fun onDestroy() {
        // Signal any queued/in-flight start to abort cleanly before tearing down.
        destroyed.set(true)
        unregisterScreenReceiver()
        notifTickerJob?.cancel()
        notifTickerJob = null
        notifWakeChannel.close()
        serviceScope.cancel()

        // Serialize native teardown on the single-threaded workerExecutor so
        // nativeStopTun/nativeStopCore never race with an active startVpnInternal
        // and never block the Main thread indefinitely (bounded awaitTermination).
        val shouldRecover = !userRequestedStop && currentState.desiredRunning
        val stoppedText = getString(R.string.vpn_status_stopped)
        try {
            workerExecutor.execute {
                stopVpnInternal(
                    stoppedText,
                    keepBroadcast = true,
                    fromDestroy = true,
                    clearDesired = !shouldRecover,
                )
            }
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to enqueue teardown on workerExecutor", t)
        }
        workerExecutor.shutdown()
        try {
            if (!workerExecutor.awaitTermination(1500, TimeUnit.MILLISECONDS)) {
                Log.w(TAG, "workerExecutor did not terminate within 1500ms during onDestroy")
            }
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
        if (shouldRecover) {
            VpnIpc.scheduleKeepAliveRecovery(this, 1500L)
        }
        super.onDestroy()
    }

    /**
     * Called from Go libclash.so via JNI on outbound socket creation to bypass the TUN.
     */
    fun protectSocket(fd: Int): Boolean = protect(fd)

    /**
     * Called from Go libclash.so via JNI to resolve the owning Android package name for PROCESS-NAME rules.
     */
    fun resolveProcessName(
        protocol: Int,
        srcIp: String,
        srcPort: Int,
        dstIp: String,
        dstPort: Int,
    ): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            return ""
        }
        val cm = connectivityManager ?: return ""
        return try {
            val src = InetSocketAddress(InetAddress.getByName(srcIp), srcPort)
            val dst = InetSocketAddress(InetAddress.getByName(dstIp), dstPort)
            val uid = cm.getConnectionOwnerUid(protocol, src, dst)
            if (uid <= 0) {
                ""
            } else {
                packageManager.getPackagesForUid(uid)?.firstOrNull().orEmpty()
            }
        } catch (_: Throwable) {
            ""
        }
    }

    private fun startVpnInternal(params: VpnState) {
        if (destroyed.get()) return
        currentState = params
        // Persist latest configuration immediately so Always-On / Tile / BootReceiver stay in sync.
        VpnIpc.writeState(this, params.copy(running = false, pid = 0, startedAtMs = 0L))

        try {
            if (isRunning || coreActive) {
                stopVpnInternal(getString(R.string.vpn_status_connecting), keepBroadcast = false)
            }
            if (destroyed.get()) return

            val configFile = File(params.configPath)
            if (!configFile.isFile) {
                throw IllegalStateException("Config file not found: ${params.configPath}")
            }

            val homeDir = File(noBackupFilesDir, "work").apply { mkdirs() }
            ensureBundledGeoData(homeDir)
            if (!coreInitialized) {
                pruneOversizedCacheDb(homeDir)
                val initErr = ClashCoreBridge.nativeInit(homeDir.absolutePath)
                if (initErr.isNotEmpty()) {
                    throw IllegalStateException("Core init failed: $initErr")
                }
                coreInitialized = true
            }
            if (destroyed.get()) return

            val sockParent = File(params.socketPath).parentFile
            if (sockParent != null && !sockParent.exists()) {
                sockParent.mkdirs()
            }

            // Capture active non-VPN physical networks & DNS BEFORE builder.establish()
            // promotes the TUN interface to system activeNetwork, and seed Mihomo + Go
            // net.DefaultResolver BEFORE nativeStartCore() so provider/DNS lookups never stall.
            val initialRanked = captureInitialUnderlyingNetworksAndDns()
            val initialUnderlying = initialRanked.networks
            val initialDnsCsv = initialRanked.dnsCsv
            val bootstrapDnsCsv = initialDnsCsv.ifBlank { "223.5.5.5,119.29.29.29" }
            try {
                ClashCoreBridge.nativeUpdateDns(bootstrapDnsCsv)
                lastPushedDnsCsv = bootstrapDnsCsv
            } catch (t: Throwable) {
                Log.w(TAG, "Pre-core nativeUpdateDns failed", t)
            }

            // Resolve a conflict-free loopback mixed-port when another proxy app already binds 7890.
            val effectiveMixedPort = resolveAvailableMixedPort(params.mixedPort)
            val effectiveParams = if (effectiveMixedPort != params.mixedPort) {
                Log.i(TAG, "Mixed port ${params.mixedPort} is in use; switching to fallback port $effectiveMixedPort")
                params.copy(mixedPort = effectiveMixedPort)
            } else {
                params
            }

            coreActive = true
            val startCoreErr = startCoreWithConfig(
                configFile = configFile,
                socketPath = effectiveParams.socketPath,
                secret = effectiveParams.secret,
                overrideMixedPort = if (effectiveMixedPort != params.mixedPort) effectiveMixedPort else null,
            )
            if (startCoreErr.isNotEmpty()) {
                throw IllegalStateException("Start core failed: $startCoreErr")
            }
            if (destroyed.get()) return

            val builder = buildVpnInterface(effectiveParams, initialUnderlying)
            val pfd = builder.establish()
                ?: throw IllegalStateException("VpnService.Builder.establish returned null")
            if (destroyed.get()) {
                try {
                    pfd.close()
                } catch (_: Throwable) {
                }
                return
            }

            // CRITICAL android_fdsan contract:
            // detachFd() transfers sole FD ownership to Go nativeStartTun.
            // Kotlin MUST NEVER call pfd.close() after detachFd().
            val tunFd = pfd.detachFd()
            val gateway = if (effectiveParams.ipv6) {
                "$TUN_IPV4_ADDR/$TUN_IPV4_PREFIX,$TUN_IPV6_ADDR/$TUN_IPV6_PREFIX"
            } else {
                "$TUN_IPV4_ADDR/$TUN_IPV4_PREFIX"
            }
            // Hijack all port-53 DNS entering the TUN (0.0.0.0:53 / [::]:53) plus TUN virtual DNS,
            // preventing dual-network Wi-Fi + Cellular DNS blackholes.
            val dns = if (effectiveParams.ipv6) {
                "0.0.0.0:53,[::]:53,$TUN_IPV4_DNS,$TUN_IPV6_DNS"
            } else {
                "0.0.0.0:53,$TUN_IPV4_DNS"
            }

            val tunErr = ClashCoreBridge.nativeStartTun(
                tunFd,
                TUN_STACK,
                gateway,
                dns,
                this,
            )
            if (tunErr.isNotEmpty()) {
                // nativeStartTun has already closed tunFd exactly once on error.
                throw IllegalStateException("Start TUN failed: $tunErr")
            }

            isRunning = true
            if (destroyed.get()) return
            lastAppliedUnderlyingIds = initialUnderlying.map { it.networkHandle }
            lastPrimaryLinkSignature = initialRanked.primaryLinkSignature
            if (initialDnsCsv.isNotEmpty() && initialDnsCsv != lastPushedDnsCsv) {
                try {
                    ClashCoreBridge.nativeUpdateDns(initialDnsCsv)
                    lastPushedDnsCsv = initialDnsCsv
                } catch (t: Throwable) {
                    Log.w(TAG, "Post-TUN nativeUpdateDns failed", t)
                }
            }
            registerNetworkCallback()

            val liveMode = queryLiveModeOrFallback(effectiveParams.mode)
            val connectedText = getString(R.string.vpn_status_connected)
            val startedAtMs = System.currentTimeMillis()
            val activeState = effectiveParams.copy(
                running = true,
                desiredRunning = true,
                pid = Process.myPid(),
                statusMessage = connectedText,
                mode = liveMode,
                startedAtMs = startedAtMs,
            )
            currentState = activeState
            VpnIpc.writeState(this, activeState)

            lastNotifKey = ""
            enterForeground(buildLiveNotification(liveMode, 0L, 0L, 0L, 0L))
            startNotificationTicker()

            broadcastState(activeState)
            requestTileRefresh()
        } catch (t: Throwable) {
            Log.e(TAG, "Failed to start VPN", t)
            if (destroyed.get()) {
                // onDestroy has already queued final teardown on workerExecutor.
                return
            }
            val errMsg = t.message?.takeIf { it.isNotBlank() } ?: t.javaClass.simpleName
            userRequestedStop = true
            VpnIpc.cancelKeepAliveRecovery(this)
            stopVpnInternal(errMsg, clearDesired = true)
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    private fun stopVpnInternal(
        statusMessage: String,
        keepBroadcast: Boolean = true,
        fromDestroy: Boolean = false,
        clearDesired: Boolean = false,
    ) {
        stopNotificationTicker()
        unregisterNetworkCallback()
        if (fromDestroy && !isRunning && !coreActive) {
            return
        }
        if (coreInitialized && (isRunning || coreActive)) {
            try {
                ClashCoreBridge.nativeStopTun()
            } catch (t: Throwable) {
                Log.w(TAG, "nativeStopTun failed", t)
            }
            try {
                ClashCoreBridge.nativeStopCore()
            } catch (t: Throwable) {
                Log.w(TAG, "nativeStopCore failed", t)
            }
            coreActive = false
        }
        isRunning = false
        val stopped = currentState.copy(
            running = false,
            desiredRunning = if (clearDesired) false else currentState.desiredRunning,
            pid = 0,
            startedAtMs = 0L,
            statusMessage = statusMessage,
        )
        currentState = stopped
        VpnIpc.writeState(this, stopped)
        if (keepBroadcast) {
            broadcastState(stopped)
            requestTileRefresh()
        }
    }

    private fun handleSetModeFromNotification(targetMode: String) {
        if (!isRunning || !coreActive || destroyed.get()) return
        val err = try {
            ClashCoreBridge.nativeSetMode(targetMode)
        } catch (t: Throwable) {
            Log.w(TAG, "nativeSetMode($targetMode) failed", t)
            t.message ?: "error"
        }
        if (err.isNotEmpty()) {
            Log.w(TAG, "nativeSetMode($targetMode) returned error: $err")
            return
        }

        val updated = currentState.copy(mode = targetMode)
        currentState = updated
        VpnIpc.writeState(this, updated)
        persistModeToMihomoYaml(targetMode)
        refreshLiveNotification(force = true)
        broadcastState(updated)
    }

    private fun persistModeToMihomoYaml(mode: String) {
        try {
            val file = File(noBackupFilesDir, "mihomo.yaml")
            if (!file.isFile) return
            val raw = file.readText(Charsets.UTF_8)
            val modeRegex = Regex("(?m)^mode:\\s*.*$")
            val updated = if (modeRegex.containsMatchIn(raw)) {
                modeRegex.replaceFirst(raw, "mode: $mode")
            } else {
                val sep = if (raw.endsWith('\n') || raw.isEmpty()) "" else "\n"
                "${raw}${sep}mode: $mode\n"
            }
            val tmp = File(file.parentFile, ".mihomo.yaml.tmp.${Process.myPid()}")
            tmp.writeText(updated, Charsets.UTF_8)
            if (!tmp.renameTo(file)) {
                file.writeText(updated, Charsets.UTF_8)
                tmp.delete()
            }
        } catch (t: Throwable) {
            Log.w(TAG, "persistModeToMihomoYaml($mode) ignored", t)
        }
    }

    private fun queryLiveModeOrFallback(fallback: String): String {
        if (!coreActive) return VpnIpc.normalizeMode(fallback)
        return try {
            val raw = ClashCoreBridge.nativeGetMode()
            if (raw.isBlank()) VpnIpc.normalizeMode(fallback) else VpnIpc.normalizeMode(raw)
        } catch (_: Throwable) {
            VpnIpc.normalizeMode(fallback)
        }
    }

    private fun buildVpnInterface(
        params: VpnState,
        initialUnderlying: Array<Network>,
    ): Builder {
        val builder = Builder()
            .setSession(getString(R.string.app_name))
            .setMtu(TUN_MTU)
            .addAddress(TUN_IPV4_ADDR, TUN_IPV4_PREFIX)
            .addDnsServer(TUN_IPV4_DNS)
            .setBlocking(false)

        // Default off: calling allowBypass() lets Google Play Services FCM (mtalk.google.com:5228)
        // bind directly to the physical network and bypass the VPN tunnel, breaking Google Prompts
        // on networks where direct access to Google is blocked.
        if (params.allowBypass) {
            builder.allowBypass()
        }

        if (params.ipv6) {
            builder.addAddress(TUN_IPV6_ADDR, TUN_IPV6_PREFIX)
            builder.addDnsServer(TUN_IPV6_DNS)
        }

        if (params.bypassLan) {
            for ((addr, prefixLen) in BYPASS_LAN_IPV4_ROUTES) {
                builder.addRoute(addr, prefixLen)
            }
            builder.addRoute(TUN_IPV4_DNS, 32)
            if (params.ipv6) {
                builder.addRoute("2000::", 3)
                builder.addRoute("fdfe:dcba:9876::", TUN_IPV6_PREFIX)
                builder.addRoute(TUN_IPV6_DNS, 128)
            }
        } else {
            builder.addRoute("0.0.0.0", 0)
            if (params.ipv6) {
                builder.addRoute("::", 0)
            }
        }

        if (initialUnderlying.isNotEmpty()) {
            try {
                builder.setUnderlyingNetworks(initialUnderlying)
            } catch (t: Throwable) {
                Log.w(TAG, "Builder.setUnderlyingNetworks failed", t)
            }
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            builder.setMetered(false)
            if (params.mixedPort in 1..65535) {
                try {
                    builder.setHttpProxy(
                        ProxyInfo.buildDirectProxy(
                            "127.0.0.1",
                            params.mixedPort,
                            HTTP_PROXY_BYPASS_LIST,
                        )
                    )
                } catch (t: Throwable) {
                    Log.w(TAG, "Builder.setHttpProxy ignored", t)
                }
            }
        }

        // Per-app proxy: addAllowedApplication and addDisallowedApplication are mutually exclusive.
        val packages = params.perAppPackagesCsv
            .split(",")
            .map { it.trim() }
            .filter { it.isNotEmpty() }
            .distinct()

        when (params.perAppMode.lowercase(Locale.ROOT)) {
            "whitelist" -> {
                var addedCount = 0
                for (pkg in packages) {
                    if (pkg == packageName) continue
                    try {
                        builder.addAllowedApplication(pkg)
                        addedCount++
                    } catch (_: PackageManager.NameNotFoundException) {
                        Log.w(TAG, "Whitelist package not installed: $pkg")
                    }
                }
                if (addedCount == 0) {
                    try {
                        builder.addDisallowedApplication(packageName)
                    } catch (_: PackageManager.NameNotFoundException) {
                    }
                }
            }
            "blacklist" -> {
                try {
                    builder.addDisallowedApplication(packageName)
                } catch (_: PackageManager.NameNotFoundException) {
                }
                for (pkg in packages) {
                    if (pkg == packageName) continue
                    try {
                        builder.addDisallowedApplication(pkg)
                    } catch (_: PackageManager.NameNotFoundException) {
                        Log.w(TAG, "Blacklist package not installed: $pkg")
                    }
                }
            }
            else -> {
                try {
                    builder.addDisallowedApplication(packageName)
                } catch (_: PackageManager.NameNotFoundException) {
                }
            }
        }

        return builder
    }

    private fun startCoreWithConfig(
        configFile: File,
        socketPath: String,
        secret: String,
        overrideMixedPort: Int?,
    ): String {
        val rawConfigUtf8 = configFile.readBytes()
        val effectiveConfigUtf8 = if (overrideMixedPort != null) {
            overrideMixedPortInYaml(rawConfigUtf8, overrideMixedPort)
        } else {
            rawConfigUtf8
        }
        return ClashCoreBridge.nativeStartCore(effectiveConfigUtf8, socketPath, secret)
    }

    private fun pruneOversizedCacheDb(homeDir: File) {
        try {
            val cacheDb = File(homeDir, "cache.db")
            if (cacheDb.isFile && cacheDb.length() > MAX_CACHE_DB_BYTES) {
                val sizeBytes = cacheDb.length()
                if (cacheDb.delete()) {
                    Log.i(TAG, "Pruned oversized cache.db ($sizeBytes bytes > $MAX_CACHE_DB_BYTES)")
                }
            }
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to prune cache.db", t)
        }
    }

    private fun ensureBundledGeoData(homeDir: File) {
        val assetNames = try {
            assets.list("geodata")?.filter { it.isNotBlank() }.orEmpty()
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to list bundled geodata assets", t)
            return
        }
        if (assetNames.isEmpty()) return

        val existingLower = homeDir.listFiles()
            ?.filter { it.isFile && it.length() > 0L }
            ?.map { it.name.lowercase(Locale.ROOT) }
            ?.toSet()
            .orEmpty()

        for (name in assetNames) {
            val lower = name.lowercase(Locale.ROOT)
            val alreadyPresent = if (lower == "geoip.metadb" || lower == "country.mmdb" || lower == "geoip.db") {
                "geoip.metadb" in existingLower || "country.mmdb" in existingLower || "geoip.db" in existingLower
            } else {
                lower in existingLower
            }
            if (alreadyPresent) continue

            val target = File(homeDir, name)
            val tmp = File(homeDir, ".$name.tmp.${Process.myPid()}")
            try {
                assets.open("geodata/$name").use { input ->
                    tmp.outputStream().use { output ->
                        input.copyTo(output, bufferSize = 64 * 1024)
                    }
                }
                if (tmp.length() > 0L) {
                    if (!tmp.renameTo(target)) {
                        tmp.copyTo(target, overwrite = true)
                        tmp.delete()
                    }
                    Log.i(TAG, "Extracted bundled geodata asset: $name (${target.length()} bytes)")
                } else {
                    tmp.delete()
                }
            } catch (t: Throwable) {
                tmp.delete()
                Log.w(TAG, "Failed to extract bundled geodata asset $name", t)
            }
        }
    }

    private fun isLoopbackPortAvailable(port: Int): Boolean {
        if (port !in 1024..65535) return false
        return try {
            ServerSocket().use { sock ->
                sock.reuseAddress = true
                sock.bind(InetSocketAddress(InetAddress.getByName("127.0.0.1"), port), 1)
                true
            }
        } catch (_: Throwable) {
            false
        }
    }

    private fun resolveAvailableMixedPort(preferred: Int): Int {
        val candidates = buildList {
            if (preferred in 1024..65535) add(preferred)
            add(7897)
            for (p in 17890..17899) add(p)
        }.distinct()

        for (port in candidates) {
            if (isLoopbackPortAvailable(port)) {
                return port
            }
        }
        return try {
            ServerSocket().use { sock ->
                sock.reuseAddress = true
                sock.bind(InetSocketAddress(InetAddress.getByName("127.0.0.1"), 0), 1)
                sock.localPort
            }
        } catch (_: Throwable) {
            preferred.takeIf { it in 1024..65535 } ?: 7890
        }
    }

    private fun overrideMixedPortInYaml(rawBytes: ByteArray, port: Int): ByteArray {
        val text = rawBytes.toString(Charsets.UTF_8)
        val regex = Regex("(?m)^mixed-port:\\s*.*$")
        val updated = if (regex.containsMatchIn(text)) {
            regex.replace(text, "mixed-port: $port")
        } else {
            val sep = if (text.endsWith('\n') || text.isEmpty()) "" else "\n"
            "${text}${sep}mixed-port: $port\n"
        }
        return updated.toByteArray(Charsets.UTF_8)
    }

    private fun generateHexSecret256(): String {
        val bytes = ByteArray(32)
        SecureRandom().nextBytes(bytes)
        val sb = StringBuilder(64)
        for (b in bytes) {
            val v = b.toInt() and 0xFF
            sb.append(HEX_CHARS[v ushr 4])
            sb.append(HEX_CHARS[v and 0x0F])
        }
        return sb.toString()
    }

    // -------------------------------------------------------------------------
    // Dual-Network (Wi-Fi + Cellular) Underlying Network & System DNS Tracking
    // -------------------------------------------------------------------------

    private fun isEligiblePhysicalCaps(caps: NetworkCapabilities?): Boolean {
        if (caps == null) return false
        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return false
        if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) return false
        if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)) return false
        return true
    }

    private fun scorePhysicalNetwork(
        net: Network,
        caps: NetworkCapabilities,
        tracked: TrackedNetwork?,
        activeNonVpn: Network?,
        nowMs: Long,
    ): Int {
        val losingPenalty = if (tracked != null && tracked.losingDeadlineMs > nowMs) -1000 else 0
        val foregroundBonus = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P &&
            caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_FOREGROUND)
        ) {
            30
        } else {
            0
        }
        val activeBonus = if (activeNonVpn != null && net == activeNonVpn) 25 else 0
        val transportScore = when {
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> 20
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> 15
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
                caps.hasTransport(NetworkCapabilities.TRANSPORT_USB) -> 12
            caps.hasTransport(NetworkCapabilities.TRANSPORT_BLUETOOTH) -> 10
            caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> 5
            else -> 2
        }
        // Keep VALIDATED as a gentle tiebreaker so active foreground Wi-Fi behind GFW
        // is never overridden by standby cellular DNS.
        val validatedBonus = if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) 3 else 0
        return losingPenalty + foregroundBonus + activeBonus + transportScore + validatedBonus
    }

    private fun captureInitialUnderlyingNetworksAndDns(): RankedUnderlying {
        val cm = connectivityManager ?: return RankedUnderlying(emptyArray(), "", "")
        return try {
            val candidates = LinkedHashMap<Network, TrackedNetwork>()
            val activeNet = cm.activeNetwork
            val activeNonVpn = if (activeNet != null && isEligiblePhysicalCaps(cm.getNetworkCapabilities(activeNet))) {
                activeNet
            } else {
                null
            }
            preferredInitialNetwork = activeNonVpn
            if (activeNonVpn != null) {
                candidates[activeNonVpn] = TrackedNetwork(linkProperties = cm.getLinkProperties(activeNonVpn))
            }
            @Suppress("DEPRECATION")
            val allNetworks = cm.allNetworks
            for (net in allNetworks) {
                if (candidates.containsKey(net)) continue
                if (!isEligiblePhysicalCaps(cm.getNetworkCapabilities(net))) continue
                candidates[net] = TrackedNetwork(linkProperties = cm.getLinkProperties(net))
            }
            rankUnderlyingNetworksAndDns(cm, candidates, activeNonVpn)
        } catch (t: Throwable) {
            Log.w(TAG, "captureInitialUnderlyingNetworksAndDns failed", t)
            RankedUnderlying(emptyArray(), "", "")
        }
    }

    private fun buildLinkSignature(net: Network, lp: LinkProperties?): String {
        val ifaceName = lp?.interfaceName?.trim().orEmpty()
        val addrs = lp?.linkAddresses
            ?.mapNotNull { la -> la.address?.hostAddress?.substringBefore('%')?.trim() }
            ?.filter { it.isNotEmpty() }
            ?.distinct()
            ?.sorted()
            ?.joinToString(",")
            .orEmpty()
        return "${net.networkHandle}|$ifaceName|$addrs"
    }

    private fun rankUnderlyingNetworksAndDns(
        cm: ConnectivityManager,
        entries: Map<Network, TrackedNetwork>,
        activeNonVpn: Network?,
    ): RankedUnderlying {
        val nowMs = System.currentTimeMillis()
        val scored = mutableListOf<Triple<Int, Network, LinkProperties?>>()
        for ((net, tracked) in entries) {
            val caps = try {
                cm.getNetworkCapabilities(net)
            } catch (_: Throwable) {
                null
            }
            if (!isEligiblePhysicalCaps(caps)) continue
            val lp = tracked.linkProperties ?: try {
                cm.getLinkProperties(net)
            } catch (_: Throwable) {
                null
            }
            val score = scorePhysicalNetwork(net, caps!!, tracked, activeNonVpn, nowMs)
            scored.add(Triple(score, net, lp))
        }
        scored.sortByDescending { it.first }

        val orderedNets = scored.map { it.second }.toTypedArray()
        var chosenDnsCsv = ""
        for ((_, _, lp) in scored) {
            if (lp != null) {
                val csv = extractDnsCsv(lp)
                if (csv.isNotEmpty()) {
                    chosenDnsCsv = csv
                    break
                }
            }
        }
        val primarySignature = scored.firstOrNull()?.let { (_, net, lp) ->
            buildLinkSignature(net, lp)
        }.orEmpty()
        return RankedUnderlying(orderedNets, chosenDnsCsv, primarySignature)
    }

    private fun registerNetworkCallback() {
        unregisterNetworkCallback(resetTrackedState = false)
        val cm = connectivityManager ?: return
        seedUnderlyingNetworks(cm)
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)
            .build()
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                val caps = try {
                    cm.getNetworkCapabilities(network)
                } catch (_: Throwable) {
                    null
                }
                if (!isEligiblePhysicalCaps(caps)) {
                    underlyingNetworks.remove(network)
                    return
                }
                val lp = try {
                    cm.getLinkProperties(network)
                } catch (_: Throwable) {
                    null
                }
                underlyingNetworks[network] = TrackedNetwork(linkProperties = lp, losingDeadlineMs = 0L)
                recomputeUnderlyingNetworksAndDns()
            }

            override fun onLosing(network: Network, maxMsToLive: Int) {
                underlyingNetworks[network]?.losingDeadlineMs = System.currentTimeMillis() + maxMsToLive
                if (preferredInitialNetwork == network) {
                    preferredInitialNetwork = null
                }
                recomputeUnderlyingNetworksAndDns()
            }

            override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                val caps = try {
                    cm.getNetworkCapabilities(network)
                } catch (_: Throwable) {
                    null
                }
                if (!isEligiblePhysicalCaps(caps)) {
                    underlyingNetworks.remove(network)
                    recomputeUnderlyingNetworksAndDns()
                    return
                }
                val existing = underlyingNetworks.computeIfAbsent(network) { TrackedNetwork() }
                existing.linkProperties = linkProperties
                recomputeUnderlyingNetworksAndDns()
            }

            override fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) {
                if (!isEligiblePhysicalCaps(networkCapabilities)) {
                    underlyingNetworks.remove(network)
                    if (preferredInitialNetwork == network) {
                        preferredInitialNetwork = null
                    }
                } else {
                    val existing = underlyingNetworks.computeIfAbsent(network) { TrackedNetwork() }
                    if (existing.linkProperties == null) {
                        try {
                            existing.linkProperties = cm.getLinkProperties(network)
                        } catch (_: Throwable) {
                        }
                    }
                }
                recomputeUnderlyingNetworksAndDns()
            }

            override fun onLost(network: Network) {
                underlyingNetworks.remove(network)
                if (preferredInitialNetwork == network) {
                    preferredInitialNetwork = null
                }
                recomputeUnderlyingNetworksAndDns()
            }
        }
        try {
            cm.registerNetworkCallback(request, cb)
            networkCallback = cb
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to register NetworkCallback", t)
        }
    }

    private fun unregisterNetworkCallback(resetTrackedState: Boolean = true) {
        val cb = networkCallback
        networkCallback = null
        if (cb != null) {
            try {
                connectivityManager?.unregisterNetworkCallback(cb)
            } catch (_: Throwable) {
            }
        }
        underlyingNetworks.clear()
        // Always clear preferredInitialNetwork after startup handoff so a degraded
        // initial Wi-Fi/cellular link never retains a stale +25 bonus over a new
        // foreground network.
        preferredInitialNetwork = null
        if (resetTrackedState) {
            lastAppliedUnderlyingIds = emptyList()
            lastPrimaryLinkSignature = ""
            lastPushedDnsCsv = ""
        }
    }

    private fun seedUnderlyingNetworks(cm: ConnectivityManager) {
        try {
            @Suppress("DEPRECATION")
            val allNetworks = cm.allNetworks
            for (net in allNetworks) {
                val caps = cm.getNetworkCapabilities(net)
                if (!isEligiblePhysicalCaps(caps)) continue
                val lp = cm.getLinkProperties(net)
                underlyingNetworks[net] = TrackedNetwork(linkProperties = lp)
            }
        } catch (t: Throwable) {
            Log.w(TAG, "seedUnderlyingNetworks failed", t)
        }
    }

    private fun extractDnsCsv(linkProperties: LinkProperties): String =
        linkProperties.dnsServers
            .mapNotNull { addr -> addr.hostAddress?.substringBefore('%')?.trim() }
            .filter { ip -> ip.isNotEmpty() && ip != TUN_IPV4_DNS && ip != TUN_IPV6_DNS }
            .distinct()
            .joinToString(",")

    private fun recomputeUnderlyingNetworksAndDns() {
        if (!isRunning || destroyed.get()) return
        serviceScope.launch {
            if (!isRunning || destroyed.get()) return@launch
            val cm = connectivityManager ?: return@launch
            val snapshot = LinkedHashMap(underlyingNetworks)
            val ranked = rankUnderlyingNetworksAndDns(cm, snapshot, preferredInitialNetwork)

            val newIds = ranked.networks.map { it.networkHandle }
            if (newIds != lastAppliedUnderlyingIds) {
                lastAppliedUnderlyingIds = newIds
                try {
                    setUnderlyingNetworks(if (ranked.networks.isEmpty()) null else ranked.networks)
                } catch (t: Throwable) {
                    Log.w(TAG, "setUnderlyingNetworks failed", t)
                }
            }

            val primaryLinkChanged = ranked.primaryLinkSignature != lastPrimaryLinkSignature
            if (primaryLinkChanged) {
                lastPrimaryLinkSignature = ranked.primaryLinkSignature
            }

            val dnsChanged = ranked.dnsCsv.isNotEmpty() && ranked.dnsCsv != lastPushedDnsCsv
            // Always flush Mihomo interface cache & DNS sockets when the primary physical
            // network or IP changes — even if the carrier DNS list stays identical (e.g.
            // cellular PDP rebuild rmnet_data6 -> rmnet_data5 or airplane mode toggle).
            if (dnsChanged || (primaryLinkChanged && ranked.networks.isNotEmpty())) {
                val effectiveDnsCsv = ranked.dnsCsv.ifEmpty { lastPushedDnsCsv }
                if (ranked.dnsCsv.isNotEmpty()) {
                    lastPushedDnsCsv = ranked.dnsCsv
                }
                Log.i(
                    TAG,
                    "Refreshing core network state (primaryLinkChanged=$primaryLinkChanged, dnsChanged=$dnsChanged)",
                )
                try {
                    ClashCoreBridge.nativeUpdateDns(effectiveDnsCsv)
                } catch (t: Throwable) {
                    Log.w(TAG, "nativeUpdateDns failed", t)
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Live Speed & One-Tap Mode-Switching Persistent Foreground Notification
    // -------------------------------------------------------------------------

    private fun registerScreenReceiver() {
        if (screenReceiverRegistered) return
        screenInteractive.set(powerManager?.isInteractive ?: true)
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_USER_PRESENT)
        }
        try {
            ContextCompat.registerReceiver(
                this,
                screenStateReceiver,
                filter,
                ContextCompat.RECEIVER_EXPORTED,
            )
            screenReceiverRegistered = true
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to register screen state receiver", t)
        }
    }

    private fun unregisterScreenReceiver() {
        if (!screenReceiverRegistered) return
        screenReceiverRegistered = false
        try {
            unregisterReceiver(screenStateReceiver)
        } catch (_: Throwable) {
        }
    }

    private fun startNotificationTicker() {
        stopNotificationTicker()
        registerScreenReceiver()
        notifTickerJob = serviceScope.launch {
            while (isActive && isRunning && !destroyed.get()) {
                if (!screenInteractive.get()) {
                    // 0 Hz while screen is off; wake immediately on ACTION_SCREEN_ON / USER_PRESENT.
                    notifWakeChannel.receiveCatching()
                    continue
                }
                refreshLiveNotification(force = false)
                delay(1000L)
            }
        }
    }

    private fun stopNotificationTicker() {
        notifTickerJob?.cancel()
        notifTickerJob = null
        lastNotifKey = ""
        unregisterScreenReceiver()
    }

    private fun refreshLiveNotification(force: Boolean) {
        if (!isRunning || !coreActive || destroyed.get()) return
        val stats = try {
            ClashCoreBridge.nativeGetTrafficStats()
        } catch (_: Throwable) {
            null
        }
        val upNow = stats?.getOrNull(0)?.coerceAtLeast(0L) ?: 0L
        val downNow = stats?.getOrNull(1)?.coerceAtLeast(0L) ?: 0L
        val upTotal = stats?.getOrNull(2)?.coerceAtLeast(0L) ?: 0L
        val downTotal = stats?.getOrNull(3)?.coerceAtLeast(0L) ?: 0L

        val liveMode = queryLiveModeOrFallback(currentState.mode)
        if (liveMode != currentState.mode) {
            val synced = currentState.copy(mode = liveMode)
            currentState = synced
            VpnIpc.writeState(this, synced)
        }

        val speedText = formatNotificationSpeed(downNow, upNow)
        val totalText = formatNotificationTotal(downTotal, upTotal)
        val key = "$liveMode|$speedText|$totalText"
        if (!force && key == lastNotifKey) {
            return
        }
        lastNotifKey = key

        val notification = buildLiveNotification(liveMode, upNow, downNow, upTotal, downTotal)
        try {
            notificationManager?.notify(NOTIF_ID, notification)
        } catch (t: Throwable) {
            Log.w(TAG, "notificationManager.notify failed", t)
        }
    }

    private fun localizedModeLabel(mode: String): String = when (VpnIpc.normalizeMode(mode)) {
        "global" -> getString(R.string.vpn_mode_global)
        "direct" -> getString(R.string.vpn_mode_direct)
        else -> getString(R.string.vpn_mode_rule)
    }

    private fun formatBytesCompact(bytes: Long): String {
        val value = bytes.coerceAtLeast(0L)
        if (value < 1024L) return "$value B"
        val kb = value / 1024.0
        if (kb < 1024.0) return String.format(Locale.US, "%.1f KB", kb)
        val mb = kb / 1024.0
        if (mb < 1024.0) return String.format(Locale.US, "%.2f MB", mb)
        val gb = mb / 1024.0
        return String.format(Locale.US, "%.2f GB", gb)
    }

    private fun formatNotificationSpeed(downBps: Long, upBps: Long): String =
        getString(
            R.string.vpn_notif_speed_fmt,
            "${formatBytesCompact(downBps)}/s",
            "${formatBytesCompact(upBps)}/s",
        )

    private fun formatNotificationTotal(downTotal: Long, upTotal: Long): String =
        getString(
            R.string.vpn_notif_total_fmt,
            formatBytesCompact(downTotal),
            formatBytesCompact(upTotal),
        )

    private fun buildModeActionPendingIntent(requestCode: Int, mode: String): PendingIntent =
        PendingIntent.getService(
            this,
            requestCode,
            VpnIpc.buildSetModeIntent(this, mode),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    private fun ensureNotificationChannel() {
        val nm = notificationManager ?: getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            NOTIF_CHANNEL_ID,
            getString(R.string.vpn_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.vpn_channel_desc)
            setShowBadge(false)
            setSound(null, null)
            enableVibration(false)
        }
        nm.createNotificationChannel(channel)
    }

    private fun buildStatusNotification(statusText: String): Notification {
        val stopPending = PendingIntent.getService(
            this,
            NOTIF_REQ_STOP,
            VpnIpc.buildStopIntent(this),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        return NotificationCompat.Builder(this, NOTIF_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_tile_cat)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(statusText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .setShowWhen(false)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(openActivityPendingIntent)
            .addAction(0, getString(R.string.vpn_action_stop), stopPending)
            .build()
    }

    private fun buildLiveNotification(
        activeMode: String,
        upNow: Long,
        downNow: Long,
        upTotal: Long,
        downTotal: Long,
    ): Notification {
        val normalized = VpnIpc.normalizeMode(activeMode)
        val title = getString(R.string.vpn_notif_title_fmt, localizedModeLabel(normalized))
        val speedLine = formatNotificationSpeed(downNow, upNow)
        val totalLine = formatNotificationTotal(downTotal, upTotal)

        val ruleLabel = (if (normalized == "rule") "● " else "") + getString(R.string.vpn_mode_rule)
        val globalLabel = (if (normalized == "global") "● " else "") + getString(R.string.vpn_mode_global)
        val directLabel = (if (normalized == "direct") "● " else "") + getString(R.string.vpn_mode_direct)

        return NotificationCompat.Builder(this, NOTIF_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_tile_cat)
            .setContentTitle(title)
            .setContentText(speedLine)
            .setSubText(totalLine)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .setShowWhen(false)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(openActivityPendingIntent)
            .addAction(0, ruleLabel, ruleModePendingIntent)
            .addAction(0, globalLabel, globalModePendingIntent)
            .addAction(0, directLabel, directModePendingIntent)
            .build()
    }

    private fun enterForeground(notification: Notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            ServiceCompat.startForeground(
                this,
                NOTIF_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            )
        } else {
            startForeground(NOTIF_ID, notification)
        }
    }

    private fun broadcastState(state: VpnState) {
        val intent = Intent(VpnIpc.ACTION_VPN_STATE).apply {
            setPackage(packageName)
            putExtra(VpnIpc.EXTRA_RUNNING, state.running)
            putExtra(VpnIpc.EXTRA_STATUS_MESSAGE, state.statusMessage)
            putExtra(VpnIpc.EXTRA_SOCKET_PATH, state.socketPath)
            putExtra(VpnIpc.EXTRA_SECRET, state.secret)
            putExtra(VpnIpc.EXTRA_MODE, state.mode)
            putExtra(VpnIpc.EXTRA_STARTED_AT_MS, state.startedAtMs)
        }
        sendBroadcast(intent)
    }

    private fun requestTileRefresh() {
        try {
            TileService.requestListeningState(
                this,
                ComponentName(this, ClashTileService::class.java),
            )
        } catch (_: Throwable) {
        }
    }
}
