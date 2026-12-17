package io.github.nix18.clashmacaron.vpn

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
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
import android.os.Process
import android.service.quicksettings.TileService
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import io.github.nix18.clashmacaron.ClashActivity
import io.github.nix18.clashmacaron.ClashTileService
import io.github.nix18.clashmacaron.R
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import java.io.File
import java.net.InetAddress
import java.net.InetSocketAddress
import java.security.SecureRandom
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class ClashVpnService : VpnService() {
    companion object {
        private const val TAG = "ClashVpnService"
        private const val NOTIF_CHANNEL_ID = "clash_macaron_vpn"
        private const val NOTIF_ID = 1001
        private const val TUN_MTU = 9000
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

        private val HTTP_PROXY_BYPASS_LIST: List<String> = listOf(
            "localhost",
            "127.0.0.1",
            "::1",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
        )
    }

    private val workerExecutor = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "clash-vpn-worker").apply { isDaemon = false }
    }
    private val workerDispatcher = workerExecutor.asCoroutineDispatcher()
    private val serviceScope = CoroutineScope(SupervisorJob() + workerDispatcher)

    private var connectivityManager: ConnectivityManager? = null
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private val underlyingNetworks = ConcurrentHashMap<Network, LinkProperties>()
    private var lastPushedDnsCsv: String = ""
    @Volatile
    private var coreInitialized = false
    private var coreActive = false
    private val destroyed = AtomicBoolean(false)
    @Volatile
    private var isRunning = false
    private var currentState: VpnState = VpnState()

    override fun onCreate() {
        super.onCreate()
        connectivityManager = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        ensureNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (destroyed.get()) {
            return START_NOT_STICKY
        }
        val action = intent?.action
        if (action == VpnIpc.ACTION_STOP) {
            serviceScope.launch {
                stopVpnInternal(getString(R.string.vpn_status_stopped))
                ServiceCompat.stopForeground(this@ClashVpnService, ServiceCompat.STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
            return START_NOT_STICKY
        }

        // Must enter foreground immediately to satisfy Android FGS startup budget.
        enterForeground(getString(R.string.vpn_status_connecting))

        val saved = VpnIpc.readState(this)
        val rawStartState = when (action) {
            VpnIpc.ACTION_START -> VpnState(
                running = false,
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
                mixedPort = intent.getIntExtra(VpnIpc.EXTRA_MIXED_PORT, saved.mixedPort),
            )
            // Handles Always-On VPN (VpnService.SERVICE_INTERFACE) and sticky restarts (intent == null).
            else -> saved.copy(
                running = false,
                pid = Process.myPid(),
                statusMessage = getString(R.string.vpn_status_connecting),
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
        if (destroyed.get()) return
        serviceScope.launch {
            stopVpnInternal(getString(R.string.vpn_status_stopped))
            ServiceCompat.stopForeground(this@ClashVpnService, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (!destroyed.get() && coreInitialized) {
            serviceScope.launch {
                if (!destroyed.get() && coreInitialized) {
                    try {
                        ClashCoreBridge.nativeForceGc()
                    } catch (t: Throwable) {
                        Log.w(TAG, "nativeForceGc failed during onTrimMemory", t)
                    }
                }
            }
        }
    }

    override fun onDestroy() {
        // Signal any queued/in-flight start to abort cleanly before tearing down.
        destroyed.set(true)
        serviceScope.cancel()

        // Serialize native teardown on the single-threaded workerExecutor so
        // nativeStopTun/nativeStopCore never race with an active startVpnInternal
        // and never block the Main thread indefinitely (bounded awaitTermination).
        val stoppedText = getString(R.string.vpn_status_stopped)
        try {
            workerExecutor.execute {
                stopVpnInternal(stoppedText, keepBroadcast = true, fromDestroy = true)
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
        VpnIpc.writeState(this, params.copy(running = false, pid = 0))

        try {
            if (isRunning || coreActive) {
                stopVpnInternal(getString(R.string.vpn_status_connecting), keepBroadcast = false)
            }
            if (destroyed.get()) return

            val configFile = File(params.configPath)
            if (!configFile.isFile) {
                throw IllegalStateException("Config file not found: ${params.configPath}")
            }
            val configYamlUtf8 = configFile.readBytes()

            val homeDir = File(noBackupFilesDir, "work").apply { mkdirs() }
            if (!coreInitialized) {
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

            // Capture underlying non-VPN system DNS servers BEFORE builder.establish()
            // switches activeNetwork to the VPN interface.
            val initialDnsCsv = captureUnderlyingSystemDnsCsv()

            coreActive = true
            val startCoreErr = ClashCoreBridge.nativeStartCore(
                configYamlUtf8,
                params.socketPath,
                params.secret,
            )
            if (startCoreErr.isNotEmpty()) {
                throw IllegalStateException("Start core failed: $startCoreErr")
            }
            if (destroyed.get()) return

            val builder = buildVpnInterface(params)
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
            val gateway = if (params.ipv6) {
                "$TUN_IPV4_ADDR/$TUN_IPV4_PREFIX,$TUN_IPV6_ADDR/$TUN_IPV6_PREFIX"
            } else {
                "$TUN_IPV4_ADDR/$TUN_IPV4_PREFIX"
            }
            val dns = if (params.ipv6) {
                "$TUN_IPV4_DNS,$TUN_IPV6_DNS"
            } else {
                TUN_IPV4_DNS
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
            lastPushedDnsCsv = ""
            if (initialDnsCsv.isNotEmpty()) {
                try {
                    ClashCoreBridge.nativeUpdateDns(initialDnsCsv)
                    lastPushedDnsCsv = initialDnsCsv
                } catch (t: Throwable) {
                    Log.w(TAG, "Initial nativeUpdateDns failed", t)
                }
            }
            registerNetworkCallback()

            val connectedText = getString(R.string.vpn_status_connected)
            enterForeground(connectedText)

            val activeState = params.copy(
                running = true,
                pid = Process.myPid(),
                statusMessage = connectedText,
            )
            currentState = activeState
            VpnIpc.writeState(this, activeState)
            broadcastState(activeState)
            requestTileRefresh()
        } catch (t: Throwable) {
            Log.e(TAG, "Failed to start VPN", t)
            if (destroyed.get()) {
                // onDestroy has already queued final teardown on workerExecutor.
                return
            }
            val errMsg = t.message?.takeIf { it.isNotBlank() } ?: t.javaClass.simpleName
            stopVpnInternal(errMsg)
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    private fun stopVpnInternal(
        statusMessage: String,
        keepBroadcast: Boolean = true,
        fromDestroy: Boolean = false,
    ) {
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
            pid = 0,
            statusMessage = statusMessage,
        )
        currentState = stopped
        VpnIpc.writeState(this, stopped)
        if (keepBroadcast) {
            broadcastState(stopped)
            requestTileRefresh()
        }
    }

    private fun buildVpnInterface(params: VpnState): Builder {
        val builder = Builder()
            .setSession(getString(R.string.app_name))
            .setMtu(TUN_MTU)
            .addAddress(TUN_IPV4_ADDR, TUN_IPV4_PREFIX)
            .addDnsServer(TUN_IPV4_DNS)
            .setBlocking(false)

        if (params.ipv6) {
            builder.addAddress(TUN_IPV6_ADDR, TUN_IPV6_PREFIX)
            builder.addDnsServer(TUN_IPV6_DNS)
        }

        if (params.bypassLan) {
            for ((addr, prefixLen) in BYPASS_LAN_IPV4_ROUTES) {
                builder.addRoute(addr, prefixLen)
            }
            if (params.ipv6) {
                builder.addRoute("2000::", 3)
                builder.addRoute("fdfe:dcba:9876::", TUN_IPV6_PREFIX)
            }
        } else {
            builder.addRoute("0.0.0.0", 0)
            if (params.ipv6) {
                builder.addRoute("::", 0)
            }
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            builder.setMetered(false)
            if (params.mixedPort in 1..65535) {
                builder.setHttpProxy(
                    ProxyInfo.buildDirectProxy(
                        "127.0.0.1",
                        params.mixedPort,
                        HTTP_PROXY_BYPASS_LIST,
                    )
                )
            }
        }

        // Per-app proxy: addAllowedApplication and addDisallowedApplication are mutually exclusive.
        val packages = params.perAppPackagesCsv
            .split(",")
            .map { it.trim() }
            .filter { it.isNotEmpty() }
            .distinct()

        when (params.perAppMode.lowercase()) {
            "whitelist" -> {
                val allowed = packages.filter { it != packageName }
                if (allowed.isNotEmpty()) {
                    for (pkg in allowed) {
                        try {
                            builder.addAllowedApplication(pkg)
                        } catch (_: PackageManager.NameNotFoundException) {
                            Log.w(TAG, "Whitelist package not installed: $pkg")
                        }
                    }
                } else {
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

    private fun registerNetworkCallback() {
        unregisterNetworkCallback(resetLastDns = false)
        val cm = connectivityManager ?: return
        seedUnderlyingNetworks(cm)
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                val caps = try {
                    cm.getNetworkCapabilities(network)
                } catch (_: Throwable) {
                    null
                }
                if (caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) {
                    underlyingNetworks.remove(network)
                    return
                }
                underlyingNetworks[network] = linkProperties
                recomputeAndPushBestDns()
            }

            override fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) {
                if (networkCapabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN) ||
                    !networkCapabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                ) {
                    underlyingNetworks.remove(network)
                } else if (!underlyingNetworks.containsKey(network)) {
                    try {
                        cm.getLinkProperties(network)?.let { underlyingNetworks[network] = it }
                    } catch (_: Throwable) {
                    }
                }
                recomputeAndPushBestDns()
            }

            override fun onLost(network: Network) {
                underlyingNetworks.remove(network)
                recomputeAndPushBestDns()
            }
        }
        try {
            cm.registerNetworkCallback(request, cb)
            networkCallback = cb
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to register NetworkCallback", t)
        }
    }

    private fun unregisterNetworkCallback(resetLastDns: Boolean = true) {
        underlyingNetworks.clear()
        if (resetLastDns) {
            lastPushedDnsCsv = ""
        }
        val cb = networkCallback ?: return
        networkCallback = null
        try {
            connectivityManager?.unregisterNetworkCallback(cb)
        } catch (_: Throwable) {
        }
    }

    private fun seedUnderlyingNetworks(cm: ConnectivityManager) {
        try {
            @Suppress("DEPRECATION")
            val allNetworks = cm.allNetworks
            for (net in allNetworks) {
                val caps = cm.getNetworkCapabilities(net) ?: continue
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue
                if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) continue
                val lp = cm.getLinkProperties(net) ?: continue
                underlyingNetworks[net] = lp
            }
        } catch (t: Throwable) {
            Log.w(TAG, "seedUnderlyingNetworks failed", t)
        }
    }

    private fun captureUnderlyingSystemDnsCsv(): String {
        val cm = connectivityManager ?: return ""
        return try {
            val candidates = LinkedHashMap<Network, LinkProperties>()
            val activeNet = cm.activeNetwork
            if (activeNet != null) {
                val activeCaps = cm.getNetworkCapabilities(activeNet)
                if (activeCaps != null &&
                    !activeCaps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) &&
                    activeCaps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                ) {
                    cm.getLinkProperties(activeNet)?.let { candidates[activeNet] = it }
                }
            }
            @Suppress("DEPRECATION")
            val allNetworks = cm.allNetworks
            for (net in allNetworks) {
                if (candidates.containsKey(net)) continue
                val caps = cm.getNetworkCapabilities(net) ?: continue
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue
                if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) continue
                cm.getLinkProperties(net)?.let { candidates[net] = it }
            }
            selectBestUnderlyingDnsCsv(cm, candidates.entries.map { it.key to it.value })
        } catch (t: Throwable) {
            Log.w(TAG, "captureUnderlyingSystemDnsCsv failed", t)
            ""
        }
    }

    private fun selectBestUnderlyingDnsCsv(
        cm: ConnectivityManager,
        entries: Collection<Pair<Network, LinkProperties>>,
    ): String {
        val activeNonVpn = try {
            val activeNet = cm.activeNetwork
            if (activeNet != null) {
                val caps = cm.getNetworkCapabilities(activeNet)
                if (caps != null &&
                    !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) &&
                    caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                ) {
                    activeNet
                } else {
                    null
                }
            } else {
                null
            }
        } catch (_: Throwable) {
            null
        }

        var bestScore = -1
        var bestDnsCsv = ""
        for ((net, lp) in entries) {
            val caps = try {
                cm.getNetworkCapabilities(net)
            } catch (_: Throwable) {
                null
            } ?: continue
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue
            if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) continue

            val dnsCsv = extractDnsCsv(lp)
            if (dnsCsv.isEmpty()) continue

            val validatedBonus = if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) 100 else 0
            val transportScore = when {
                caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> 40
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> 30
                net == activeNonVpn -> 20
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> 10
                else -> 5
            }
            val activeBonus = if (net == activeNonVpn) 2 else 0
            val score = validatedBonus + transportScore + activeBonus
            if (score > bestScore) {
                bestScore = score
                bestDnsCsv = dnsCsv
            }
        }
        return bestDnsCsv
    }

    private fun extractDnsCsv(linkProperties: LinkProperties): String =
        linkProperties.dnsServers
            .mapNotNull { addr -> addr.hostAddress?.substringBefore('%')?.trim() }
            .filter { ip -> ip.isNotEmpty() && ip != TUN_IPV4_DNS && ip != TUN_IPV6_DNS }
            .distinct()
            .joinToString(",")

    private fun recomputeAndPushBestDns() {
        if (!isRunning || destroyed.get()) return
        serviceScope.launch {
            if (!isRunning || destroyed.get()) return@launch
            val cm = connectivityManager ?: return@launch
            val snapshot = underlyingNetworks.entries.map { it.key to it.value }
            val dnsCsv = selectBestUnderlyingDnsCsv(cm, snapshot)
            if (dnsCsv.isEmpty() || dnsCsv == lastPushedDnsCsv) return@launch
            lastPushedDnsCsv = dnsCsv
            try {
                ClashCoreBridge.nativeUpdateDns(dnsCsv)
            } catch (t: Throwable) {
                Log.w(TAG, "nativeUpdateDns failed", t)
            }
        }
    }

    private fun ensureNotificationChannel() {
        val nm = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            NOTIF_CHANNEL_ID,
            getString(R.string.vpn_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.vpn_channel_desc)
            setShowBadge(false)
        }
        nm.createNotificationChannel(channel)
    }

    private fun buildNotification(statusText: String): Notification {
        val openIntent = Intent(this, ClashActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openPending = PendingIntent.getActivity(
            this,
            0,
            openIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        val stopPending = PendingIntent.getService(
            this,
            1,
            VpnIpc.buildStopIntent(this),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        return NotificationCompat.Builder(this, NOTIF_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_tile_cat)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(statusText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setContentIntent(openPending)
            .addAction(0, getString(R.string.vpn_action_stop), stopPending)
            .build()
    }

    private fun enterForeground(statusText: String) {
        val notification = buildNotification(statusText)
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
