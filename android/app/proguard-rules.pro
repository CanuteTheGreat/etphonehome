# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# If your project uses WebView with JS, uncomment the following
# and specify the fully qualified class name to the JavaScript interface
# class:
#-keepclassmembers class fqcn.of.javascript.interface.for.webview {
#   public *;
#}

# Uncomment this to preserve the line number information for
# debugging stack traces.
#-keepattributes SourceFile,LineNumberTable

# If you keep the line number information, uncomment this to
# hide the original source file name.
#-renamesourcefileattribute SourceFile

# Keep protocol classes
-keep class com.etphonehome.protocol.** { *; }

# Keep VPN service
-keep class com.etphonehome.service.** { *; }

# ---- R8 (release: minifyEnabled + shrinkResources) ----
# Keep line numbers for readable crash traces (Play uploads the mapping file).
-keepattributes SourceFile,LineNumberTable,*Annotation*,Signature,InnerClasses,EnclosingMethod
-renamesourcefileattribute SourceFile

# Core: the TLS layer talks to Bouncy Castle's JSSE socket factory by reflection (CertPin.layerOver) and the
# protocol classes are (de)serialised by name; keep the whole package.
-keep class com.etphonehome.tls.** { *; }
-keep class com.etphonehome.protocol.** { *; }

# Bouncy Castle: providers, JSSE and algorithms are looked up by name through the JCA / ServiceLoader
# (java.security.Provider, KeyFactory.getInstance("Ed25519", ...), TLS cipher suites), so R8 cannot see the uses.
-keep class org.bouncycastle.** { *; }
-keepnames class org.bouncycastle.** { *; }
-dontwarn org.bouncycastle.**
-dontwarn org.conscrypt.**
-dontwarn org.openjsse.**

# JNA (only if a dependency brings it in: native lookups and callbacks are reflective).
-dontwarn com.sun.jna.**
-keep class com.sun.jna.** { *; }
-keepclassmembers class * extends com.sun.jna.* { public *; }

# Entry points that the system instantiates by name are kept via the manifest (activities, services,
# TestHookReceiver). View binding classes are referenced directly. Play Billing and AndroidX ship consumer rules.
-dontwarn javax.annotation.**
-dontwarn org.slf4j.**
