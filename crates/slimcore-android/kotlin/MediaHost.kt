package org.slimcore.media

import android.Manifest.permission.*
import android.content.Context
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.hardware.camera2.CameraManager
import android.media.*
import android.media.AudioFormat.*
import android.os.SystemClock
import java.io.Closeable
import java.util.concurrent.atomic.AtomicBoolean

/** Construct once per endpoint. The UI reports permission results via permissionResult. */
class MediaHost(context: Context) {
    private val app = context.applicationContext
    private val audio = requireNotNull(app.getSystemService(AudioManager::class.java))
    private val cameras = requireNotNull(app.getSystemService(CameraManager::class.java))
    private val denied = mutableSetOf<String>()

    /** Call on the main thread after a user action. Forward the result to permissionResult. */
    fun requestMissing(activity: android.app.Activity, code: Int, mic: Boolean, camera: Boolean): Boolean {
        val missing = buildList {
            if (mic && access(RECORD_AUDIO) != "available") add(RECORD_AUDIO)
            if (camera && access(CAMERA) != "available") add(CAMERA)
        }
        if (missing.isEmpty()) return false
        activity.requestPermissions(missing.toTypedArray(), code)
        return true
    }

    @Synchronized fun permissionResult(permission: String, granted: Boolean) {
        if (granted) denied.remove(permission) else denied.add(permission)
    }

    @Synchronized private fun access(permission: String) = when {
        app.checkSelfPermission(permission) == PERMISSION_GRANTED -> "available"
        permission in denied -> "denied"
        else -> "consent"
    }

    private fun routes(input: Boolean) = audio.getDevices(
        if (input) AudioManager.GET_DEVICES_INPUTS else AudioManager.GET_DEVICES_OUTPUTS
    )

    // Flat groups of four strings avoid separators in vendor labels.
    fun devices(): Array<String> = buildList {
        for (input in listOf(false, true)) {
            val kind = if (input) "mic" else "speaker"
            val state = if (input) access(RECORD_AUDIO) else "available"
            val devices = routes(input)
            if (devices.isNotEmpty()) addAll(listOf(kind, "default", state, "Android default"))
            for (device in devices) addAll(listOf(kind, device.id.toString(), state,
                "${device.productName} (type ${device.type})"))
        }
        for (id in cameras.cameraIdList) addAll(listOf("camera", id, access(CAMERA), "Camera $id"))
    }.toTypedArray()

    private fun route(input: Boolean, id: String) =
        if (id == "default") null else routes(input).single { it.id.toString() == id }

    private fun format(rate: Int, mask: Int) = AudioFormat.Builder()
        .setEncoding(ENCODING_PCM_16BIT).setChannelMask(mask).setSampleRate(rate).build()

    fun speaker(id: String, rate: Int, channels: Int): Playback {
        val mask = if (channels == 1) CHANNEL_OUT_MONO else CHANNEL_OUT_STEREO
        val attributes = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build()
        val lost = AtomicBoolean()
        val focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
            .setAudioAttributes(attributes).setOnAudioFocusChangeListener {
                lost.set(it != AudioManager.AUDIOFOCUS_GAIN)
            }.build()
        val track = AudioTrack.Builder().setAudioAttributes(attributes)
            .setAudioFormat(format(rate, mask)).setTransferMode(AudioTrack.MODE_STREAM)
            .setBufferSizeInBytes(AudioTrack.getMinBufferSize(rate, mask, ENCODING_PCM_16BIT))
            .build()
        val stream = Playback(track, audio, focus, lost)
        try {
            check(track.sampleRate == rate && track.channelCount == channels)
            route(false, id)?.let { check(track.setPreferredDevice(it)) }
            check(audio.requestAudioFocus(focus) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED)
            track.play()
            return stream
        } catch (e: Throwable) {
            stream.close()
            throw e
        }
    }

    fun microphone(id: String, rate: Int, channels: Int): Capture {
        check(access(RECORD_AUDIO) == "available") { "RECORD_AUDIO required" }
        val mask = if (channels == 1) CHANNEL_IN_MONO else CHANNEL_IN_STEREO
        val record = AudioRecord.Builder().setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
            .setAudioFormat(format(rate, mask))
            .setBufferSizeInBytes(AudioRecord.getMinBufferSize(rate, mask, ENCODING_PCM_16BIT))
            .build()
        try {
            check(record.sampleRate == rate && record.channelCount == channels)
            route(true, id)?.let { check(record.setPreferredDevice(it)) }
            record.startRecording()
            check(record.recordingState == AudioRecord.RECORDSTATE_RECORDING)
            return Capture(record)
        } catch (e: Throwable) {
            record.release()
            throw e
        }
    }

    fun camera(id: String, width: Int, height: Int, fps: Int): Video {
        check(access(CAMERA) == "available") { "CAMERA required" }
        return Video.open(cameras, if (id == "default") cameras.cameraIdList.first() else id,
            width, height, fps)
    }
}

class Playback(private val track: AudioTrack, private val audio: AudioManager,
               private val focus: AudioFocusRequest, private val lost: AtomicBoolean) : Closeable {
    fun write(samples: ShortArray) {
        var pos = 0
        while (pos < samples.size) {
            check(!lost.get()) { "Audio focus lost" }
            val count = track.write(samples, pos, samples.size - pos, AudioTrack.WRITE_BLOCKING)
            check(count > 0) { "AudioTrack.write $count" }
            pos += count
        }
    }

    override fun close() {
        try { track.release() } finally { audio.abandonAudioFocusRequest(focus) }
    }
}

class Capture(private val record: AudioRecord) : Closeable {
    private val samples = ShortArray((record.sampleRate / 50) * record.channelCount)

    fun read(timeoutMs: Int): ShortArray? {
        val deadline = SystemClock.elapsedRealtime() + timeoutMs
        while (true) {
            val count = record.read(samples, 0, samples.size, AudioRecord.READ_NON_BLOCKING)
            check(count >= 0) { "AudioRecord.read $count" }
            if (count > 0) return samples.copyOf(count)
            val remaining = deadline - SystemClock.elapsedRealtime()
            if (remaining <= 0) return null
            Thread.sleep(minOf(remaining, 2L))
        }
    }

    override fun close() = record.release()
}
