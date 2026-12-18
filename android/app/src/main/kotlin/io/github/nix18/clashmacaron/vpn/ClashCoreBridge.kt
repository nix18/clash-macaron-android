package io.github.nix18.clashmacaron.vpn

object ClashCoreBridge {
    init {
        System.loadLibrary("clash")
    }

    @JvmStatic
    external fun nativeInit(homeDir: String): String

    @JvmStatic
    external fun nativeStartCore(
        configYamlUtf8: ByteArray,
        unixSockPath: String,
        secret: String,
    ): String

    @JvmStatic
    external fun nativeStartTun(
        tunFd: Int,
        stack: String,
        gateway: String,
        dns: String,
        vpnService: ClashVpnService,
    ): String

    @JvmStatic
    external fun nativeStopTun()

    @JvmStatic
    external fun nativeStopCore()

    @JvmStatic
    external fun nativeUpdateDns(dnsCsv: String)

    @JvmStatic
    external fun nativeGetTrafficStats(): LongArray?

    @JvmStatic
    external fun nativeGetMode(): String

    @JvmStatic
    external fun nativeSetMode(mode: String): String

    @JvmStatic
    external fun nativeForceGc()

    @JvmStatic
    external fun nativeVersion(): String
}
