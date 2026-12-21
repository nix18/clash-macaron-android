package io.github.nix18.clashmacaron

object NativeBridge {
    init {
        System.loadLibrary("clash_macaron")
    }

    @JvmStatic
    external fun nativeOnVpnStateChanged(
        running: Boolean,
        statusMessage: String,
        socketPath: String,
        secret: String,
        mode: String,
        startedAtMs: Long,
    )

    @JvmStatic
    external fun nativeOnDeepLink(url: String)

    @JvmStatic
    external fun nativeOnYamlImported(name: String, content: String)

    @JvmStatic
    external fun nativeOnInstalledAppsLoaded(appsJson: String)

    @JvmStatic
    external fun nativeOnClipboardText(text: String)

    @JvmStatic
    external fun nativeOnSystemThemeChanged(isDark: Boolean)

    @JvmStatic
    external fun nativeOnLifecyclePause(paused: Boolean)

    @JvmStatic
    external fun nativeOnIgnoreUpdateVersion(version: String)

    @JvmStatic
    external fun nativeOnOpenUpdateSettings()

    @JvmStatic
    external fun nativeOnTrimMemory(level: Int)

    @JvmStatic
    external fun nativeQueryGeometryJson(): String
}
