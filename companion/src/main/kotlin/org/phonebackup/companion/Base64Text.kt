package org.phonebackup.companion

import kotlin.io.encoding.Base64

/** What a column kept as Base64 text is called: its own name and this. */
internal const val BASE64_SUFFIX = "_base64"

/**
 * The most bytes a listed cell keeps. A contact's photo is a thumbnail of a few kilobytes; with
 * its Base64 and the contact's other details it still fits one line of the PC's requests.
 */
internal const val MAX_KEPT_BYTES = 32 * 1024

/** `bytes` as Base64 text, the standard alphabet with padding. */
internal fun toBase64(bytes: ByteArray): String = Base64.encode(bytes)

/** The bytes of Base64 `text`, or null when it is not Base64 or holds none. */
internal fun fromBase64(text: String): ByteArray? = try {
    Base64.decode(text).takeIf { it.isNotEmpty() }
} catch (_: IllegalArgumentException) {
    null
}
