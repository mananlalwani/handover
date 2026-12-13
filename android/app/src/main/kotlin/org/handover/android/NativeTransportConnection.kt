package org.handover.android

import android.net.ConnectivityManager
import android.util.Log
import org.handover.android.DeviceIdentityStore.Companion.fingerprint
import org.handover.android.NativeTransport.Companion.ACTION_CONNECTION_STATE
import org.handover.android.NativeTransport.Companion.ACTION_DISCOVERY
import org.handover.android.NativeTransport.Companion.LAST_ENDPOINT_KEY
import org.handover.android.NativeTransport.Companion.MAX_FRAME
import org.handover.android.NativeTransport.Companion.PAIRING_TIMEOUT_MS
import org.handover.android.NativeTransport.Companion.PENDING_CODE_KEY
import org.handover.android.NativeTransport.Companion.SOCKET_READ_TIMEOUT_MS
import org.handover.android.NativeTransport.Companion.TAG
import org.handover.android.NativeTransport.Companion.TRANSFER_DISCONNECTED
import org.handover.android.NativeTransport.Companion.generatePairingNonce
import org.handover.android.NativeTransport.Companion.jsonNestingWithin
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.EOFException
import java.io.IOException
import java.net.InetAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.nio.ByteBuffer
import java.security.SecureRandom
import java.security.cert.X509Certificate
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager

internal fun NativeTransport.connectionLoop() {
    broadcast(ACTION_CONNECTION_STATE, JSONObject().put("state", "reconnecting"))
    while (running) {
        contactsChunkedSupported = false
        val revision = synchronized(reconnectSignal) { networkRevision }
        val generation = connectionGeneration.get()
        val target = targets.next()
        if (target == null) {
            broadcast(ACTION_CONNECTION_STATE, JSONObject().put("state", "offline"))
            try {
                // Discovery, manual targets and shutdown all advance the revision.
                synchronized(reconnectSignal) {
                    while (running && networkRevision == revision) reconnectSignal.wait()
                }
            } catch (_: InterruptedException) {
                return
            }
            continue
        }
        var connectingSocket: Socket? = null
        var setupDeadline: ConnectionSetupDeadline? = null
        try {
            holdConnectionWakeLock(setup = true)
            pendingCode = null
            preferences.edit().remove(PENDING_CODE_KEY).apply()
            approvalGranted = false
            serverId = null
            ownNonce = generatePairingNonce()
            serverCommit = null
            runCatching { socket?.close() }
            connectionNetwork = target.network ?: context.getSystemService(ConnectivityManager::class.java).activeNetwork
            val connected = connectEndpoint(
                target.address,
                resolve = { host -> target.network?.getAllByName(host) ?: InetAddress.getAllByName(host) },
                createSocket = { target.network?.socketFactory?.createSocket() ?: Socket() },
                checkActive = { check(running && generation == connectionGeneration.get()) { "Connection cancelled" } },
                trackSocket = { attemptSocket = it },
            )
            connectingSocket = connected
            setupDeadline = ConnectionSetupDeadline(connected, connectionTimeout, if (serverFingerprint != null) 15_000 else PAIRING_TIMEOUT_MS)
            val ssl = sslContext().socketFactory.createSocket(connected, target.address.host, target.address.port, true) as SSLSocket
            connectingSocket = ssl
            ssl.enabledProtocols = arrayOf("TLSv1.3")
            ssl.tcpNoDelay = true
            ssl.soTimeout = SOCKET_READ_TIMEOUT_MS.toInt()
            ssl.startHandshake()
            val certificate = ssl.session.peerCertificates.firstOrNull() as? X509Certificate
                ?: throw IOException("Missing peer identity")
            val stream = BufferedOutputStream(ssl.outputStream)
            check(generation == connectionGeneration.get()) { "Connection cancelled" }
            write(stream, hello())
            val session = synchronized(pairingLock) {
                check(generation == connectionGeneration.get()) { "Connection cancelled" }
                val attached = attachOutput(ssl, stream, certificate.fingerprint())
                attemptSocket = null
                endpoint = connected.inetAddress to target.address.port
                activeTarget = target
                attached
            }
            broadcast(ACTION_CONNECTION_STATE, JSONObject().put("state", "connected"))
            if (serverFingerprint != null) nearby.stop()
            val input = BufferedInputStream(ssl.inputStream)
            var missedPongs = 0
            while (!ssl.isClosed) {
                val message = try {
                    read(input)
                } catch (_: SocketTimeoutException) {
                    if (++missedPongs > 1) break
                    sendPairing(JSONObject().put("type", "ping").put("protocol", 1))
                    continue
                } ?: break
                missedPongs = 0
                val type = message.optString("type")
                if (!ownsOutput(session, requirePaired = false)) break
                if (type in setOf("hello", "pair_open", "paired")) {
                    synchronized(pairingLock) {
                        if (ownsOutput(session, requirePaired = false)) {
                            if (type == "paired" && message.optInt("protocol", -1) == 1 &&
                                (approvalGranted || serverFingerprint != null)
                            ) setupDeadline.complete()
                            handle(message, input)
                        }
                    }
                } else if (type in setOf("ping", "pong") || ownsOutput(session)) {
                    handle(message, input)
                }
                if (generation != connectionGeneration.get()) break
            }
        } catch (error: Exception) {
            Log.w(TAG, "LAN connection failed: ${error.javaClass.simpleName}")
            synchronized(pairingLock) {
                if (generation == connectionGeneration.get()) {
                    broadcast(ACTION_DISCOVERY, JSONObject().put("state", "unreachable"))
                }
            }
        } finally {
            releaseConnectionWakeLock()
            setupDeadline?.close()
            runCatching { connectingSocket?.close() }
            attemptSocket = null
            activeTarget = null
            connectionNetwork = null
            devUpdateRequestId = null
            remoteDesktop.close()
            RemoteDesktopCapture.currentId()?.let(RemoteDesktopCapture::cancel)
            fileTransfers.closeSession(socket)
            castAudioSupported = false
            webcamHdSupported = false
            webcamSupported = false
            microphoneSupported = false
            photoImports.supported = false
            ContinuePage.clearApp(context)
            LocationRequest.clear(this)
            contactRefresh.disconnect()
            photoImports.disconnect()
            pagesSupported = false
            volumeControlServer = false
            stopLaptopAudio()
            contactsChunkedSupported = false
            broadcast(ACTION_CONNECTION_STATE, JSONObject().put("state", "offline"))
            failPendingTransfers(TRANSFER_DISCONNECTED)
            outputSession = null
            output = null
            runCatching { socket?.close() }
            socket = null
            pendingCode = null
            preferences.edit().remove(PENDING_CODE_KEY).apply()
            approvalGranted = false
            serverId = null
            ownNonce = null
            serverCommit = null
            if (running) nearby.start()
        }
        if (running) try {
            awaitReconnect(revision)
        } catch (_: InterruptedException) {
            return
        }
    }
}

internal fun NativeTransport.rememberConnectedEndpoint() {
    activeTarget?.let { target ->
        targets.succeeded(target)
        preferences.edit().putString(LAST_ENDPOINT_KEY, target.address.toString()).apply()
        persistEndpoints()
    }
}

internal fun NativeTransport.holdConnectionWakeLock(setup: Boolean = false) = synchronized(this) {
    if (!running) return
    // Replace the bounded setup lease only after pairing succeeds.
    releaseConnectionWakeLock()
    connectionWakeLock = context.getSystemService(android.os.PowerManager::class.java)
        .newWakeLock(android.os.PowerManager.PARTIAL_WAKE_LOCK, "Handover:connection")
        .apply {
            setReferenceCounted(false)
            if (setup) acquire(PAIRING_TIMEOUT_MS + 30_000L) else acquire()
        }
}

internal fun NativeTransport.releaseConnectionWakeLock() = synchronized(this) {
    runCatching { if (connectionWakeLock?.isHeld == true) connectionWakeLock?.release() }
    connectionWakeLock = null
}

internal fun NativeTransport.sslContext(
    pin: String? = synchronized(pairingLock) { serverFingerprint ?: qrFingerprint },
): SSLContext {
    val keyManagers = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply {
        init(identity.keyStore(), null)
    }.keyManagers
    val trust = pinnedTrustManager(pin)
    return SSLContext.getInstance("TLSv1.3").apply { init(keyManagers, arrayOf(trust), SecureRandom()) }
}

internal fun NativeTransport.pinnedTrustManager(pin: String?): X509TrustManager =
    // This is deliberately custom: the first pairing handshake has no CA
    // trust anchor. It accepts only a non-empty, currently valid leaf for
    // the user-visible pairing ceremony; every subsequent handshake is
    // restricted to the stored certificate fingerprint. It never accepts
    // an empty chain and never disables TLS verification for a paired peer.
    PinnedIdentityTrustManager(pin)

internal fun NativeTransport.peerFingerprint(): String? =
    (socket?.session?.peerCertificates?.firstOrNull() as? X509Certificate)?.fingerprint()

internal fun NativeTransport.write(output: BufferedOutputStream, message: JSONObject) {
    val bytes = message.toString().toByteArray(Charsets.UTF_8)
    require(bytes.size <= MAX_FRAME)
    output.write(ByteBuffer.allocate(4).putInt(bytes.size).array())
    output.write(bytes)
    output.flush()
}

internal fun NativeTransport.read(input: BufferedInputStream): JSONObject? {
    val data = DataInputStream(input)
    val header = ByteArray(4)
    val first = input.read()
    if (first < 0) return null
    header[0] = first.toByte()
    try {
        data.readFully(header, 1, 3)
    } catch (_: EOFException) {
        return null
    }
    val size = ByteBuffer.wrap(header).int
    if (size !in 1..MAX_FRAME) return null
    val payload = ByteArray(size)
    try {
        data.readFully(payload)
    } catch (_: EOFException) {
        return null
    }
    if (!jsonNestingWithin(payload)) return null
    return runCatching { JSONObject(String(payload, Charsets.UTF_8)) }.getOrNull()
}
