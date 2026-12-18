# Keep JNI bridge classes and Android component entrypoints
-keep class io.github.nix18.clashmacaron.ClashActivity { *; }
-keep class io.github.nix18.clashmacaron.NativeBridge { *; }
-keep class io.github.nix18.clashmacaron.VpnConsentActivity { *; }
-keep class io.github.nix18.clashmacaron.ClashTileService { *; }
-keep class io.github.nix18.clashmacaron.BootReceiver { *; }
-keep class io.github.nix18.clashmacaron.vpn.ClashVpnService { *; }
-keep class io.github.nix18.clashmacaron.vpn.ClashCoreBridge { *; }
-keep class io.github.nix18.clashmacaron.vpn.VpnKeepAliveReceiver { *; }

# Keep Slint Android JNI bindings
-keep class org.slint.** { *; }
-keep class com.slint.** { *; }

# Keep all native methods across the app
-keepclasseswithmembernames,includedescriptorclasses class * {
    native <methods>;
}
