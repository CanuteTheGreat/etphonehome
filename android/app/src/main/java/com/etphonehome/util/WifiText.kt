package com.etphonehome.util

/**
 * What the app shows for WiFi mode. The auth token is a credential, so the
 * screen (and any screenshot of it) shows it masked; tapping the text copies
 * the full desktop command to the clipboard.
 */
object WifiText {
    fun mask(token: String): String =
        if (token.length <= 4) "\u2022".repeat(token.length) else token.take(2) + "\u2022".repeat(8)

    /** Linux/FreeBSD command; the token comes from $ETPH_TOKEN so it stays out of `ps`. */
    fun desktopCommand(ip: String, port: Int): String =
        "sudo -E etphonehome wifi --host $ip${PortSetting.desktopFlag(port)}"

    /** What tapping copies: one pasteable line that sets the variable for sudo -E. */
    fun clipboardCommand(ip: String, port: Int, token: String): String =
        "ETPH_TOKEN=$token ${desktopCommand(ip, port)}"

    /**
     * On-screen text: the token appears exactly once (the "Auth Token:" line,
     * needed for manual entry and read by the e2e scripts); the commands never
     * show it. Tapping copies the one-line command with the real token.
     */
    fun info(ip: String, port: Int, token: String): String = buildString {
        appendLine("WiFi IP: $ip:$port")
        appendLine("Auth Token: $token")
        appendLine()
        appendLine("Linux / FreeBSD computer: set the token, then connect")
        appendLine("  export ETPH_TOKEN=<Auth Token>")
        appendLine("  ${desktopCommand(ip, port)}")
        appendLine("(tap here to copy this as one line with the token filled in)")
        appendLine("Windows / macOS computer: open the ET Phone Home app, add this phone with the address (port $port) and token above.")
        append(TokenText.REGENERATE_HINT)
    }

    /**
     * Which label the encryption switch shows. A disabled (greyed) switch looks
     * "off" whatever its state, so while tethering the label says what is in force.
     */
    enum class EncryptionLabel { IDLE, LOCKED_ON, LOCKED_OFF }

    fun encryptionLabel(required: Boolean, running: Boolean): EncryptionLabel = when {
        !running -> EncryptionLabel.IDLE
        required -> EncryptionLabel.LOCKED_ON
        else -> EncryptionLabel.LOCKED_OFF
    }
}
