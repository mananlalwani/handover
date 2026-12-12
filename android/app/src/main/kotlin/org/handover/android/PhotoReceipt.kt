package org.handover.android

import java.io.InputStream
import java.security.MessageDigest

internal fun MessageDigest.photoHex() = digest().joinToString("") { "%02x".format(it) }

internal fun photoDigest(input: InputStream, size: Long, active: () -> Boolean): String? {
    val hash = MessageDigest.getInstance("SHA-256")
    val buffer = ByteArray(65536)
    var remaining = size
    while (remaining > 0) {
        if (!active()) return null
        val count = input.read(buffer, 0, minOf(buffer.size.toLong(), remaining).toInt())
        if (count <= 0) return null
        hash.update(buffer, 0, count)
        remaining -= count
    }
    return hash.photoHex()
}

internal fun photoUnchanged(receipt: String?, version: String, verify: Boolean, hash: () -> String?): Boolean {
    if (receipt == null) return false
    // Receipts from older installations contain only size and modification time.
    if (receipt == version) return !verify
    if (!receipt.startsWith("$version:")) return false
    return !verify || hash() == receipt.substringAfterLast(':')
}
