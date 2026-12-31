package com.etphonehome.util

/**
 * The one TCP port the app listens on (USB: loopback behind `adb forward`; WiFi: the LAN),
 * the same number the desktop's `--port` / profile `port` / UCI `port` must use. Plain Kotlin
 * (PortSettingTest). Bluetooth (RFCOMM) and the USB accessory link have no TCP port and ignore it.
 *
 * Range 1024..65535: an app cannot bind below 1024, and 0 would mean "any port", which the
 * desktop could never find.
 */
object PortSetting {
    const val DEFAULT = 8888
    const val MIN = 1024
    const val MAX = 65535

    const val ERROR_RANGE = "Use a port number from $MIN to $MAX."

    /** [text] as a port, or null when it is blank, not plain digits, or out of range. */
    fun parse(text: String?): Int? {
        val t = text?.trim() ?: return null
        if (t.isEmpty() || t.length > 5 || !t.all { it in '0'..'9' }) return null
        return t.toInt().takeIf { it in MIN..MAX }
    }

    /** Why [text] is refused, or null when it is a valid port. */
    fun error(text: String?): String? = if (parse(text) != null) null else ERROR_RANGE

    fun isValid(port: Int?): Boolean = port != null && port in MIN..MAX

    /** A stored or passed-in number if valid, else the default (a damaged preference never breaks start). */
    fun orDefault(port: Int?): Int = if (isValid(port)) port!! else DEFAULT

    /** The saved port differs from the one the running service listens on. */
    fun restartNeeded(saved: Int, running: Int?): Boolean = running != null && running != saved

    fun restartText(saved: Int, running: Int): String =
        "Port $saved is saved, but sharing still listens on $running. Tap Stop, then Start, to use $saved."

    /** The desktop flag for [port]: nothing for the default, so the common command stays short. */
    fun desktopFlag(port: Int): String = if (port == DEFAULT) "" else " --port $port"
}
