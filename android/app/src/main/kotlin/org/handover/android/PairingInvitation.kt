package org.handover.android

import org.json.JSONObject

/** Connection hints only. TLS and the comparison-code ceremony still establish trust. */
internal data class PairingInvitation(val fingerprint: String, val endpoints: List<String>) {
    companion object {
        fun parse(raw: String, channel: String): PairingInvitation? = runCatching {
            require(raw.length in 1..4096)
            val value = JSONObject(raw)
            require(value.getString("type") == "handover-pairing" && value.getInt("version") == 1)
            require(value.getString("channel") == channel)
            val fingerprint = value.getString("fingerprint").lowercase()
            require(Regex("[0-9a-f]{64}").matches(fingerprint))
            val array = value.getJSONArray("endpoints")
            require(array.length() in 1..8)
            val endpoints = (0 until array.length()).map { index ->
                val address = array.getString(index)
                require(address.length <= 32)
                val parts = address.split(':')
                require(parts.size == 2 && parts[1].toInt() in 1..65535)
                val octets = parts[0].split('.')
                require(octets.size == 4 && octets.all { it.isNotEmpty() && it.all(Char::isDigit) && it.toInt() in 0..255 })
                require(octets[0].toInt() !in listOf(0, 127) && octets[0].toInt() < 224)
                address
            }.distinct()
            PairingInvitation(fingerprint, endpoints)
        }.getOrNull()
    }
}
