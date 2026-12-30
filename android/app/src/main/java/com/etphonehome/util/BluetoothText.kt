package com.etphonehome.util

/**
 * What the app tells the user about Bluetooth mode. Android never gives apps
 * their own Bluetooth MAC address (BluetoothAdapter.getAddress() returns
 * 02:00:00:00:00:00 since Android 6), so the desktop is pointed at the
 * phone's name as paired; `etphonehome bluetooth --address` accepts either.
 */
object BluetoothText {
    /** Placeholder Android returns instead of the real address. */
    const val HIDDEN_ADDRESS = "02:00:00:00:00:00"

    private fun quoted(phoneName: String?): String {
        val name = phoneName?.takeIf { it.isNotBlank() }?.replace("\"", "\\\"") ?: "<phone name or address>"
        return "\"$name\""
    }

    /** Linux command; the token comes from $ETPH_TOKEN so it stays out of `ps`. */
    fun desktopCommand(phoneName: String?): String =
        "sudo -E etphonehome bluetooth --address ${quoted(phoneName)}"

    fun clipboardCommand(phoneName: String?, token: String): String =
        "ETPH_TOKEN=$token ${desktopCommand(phoneName)}"

    fun info(phoneName: String?, token: String): String = buildString {
        appendLine("Device Name: ${phoneName ?: "unknown"}")
        appendLine("Auth Token: $token")
        appendLine()
        appendLine("1. Pair the computer with this phone (bluetoothctl: pair, trust)")
        appendLine("2. Linux computer: set the token, then connect")
        appendLine("  export ETPH_TOKEN=<Auth Token>")
        appendLine("  ${desktopCommand(phoneName)}")
        appendLine("Windows / macOS computer: open the ET Phone Home app, add this phone with the name and token above.")
        append(TokenText.REGENERATE_HINT)
    }
}
