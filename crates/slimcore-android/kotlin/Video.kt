package org.slimcore.media

import android.graphics.ImageFormat.YUV_420_888
import android.hardware.camera2.*
import android.media.Image
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.util.Range
import android.util.Size
import java.io.Closeable
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class Video private constructor(private val reader: ImageReader, private val fps: Range<Int>) :
    CameraDevice.StateCallback(), Closeable {
    companion object {
        fun open(manager: CameraManager, id: String, width: Int, height: Int, rate: Int): Video {
            val info = manager.getCameraCharacteristics(id)
            val fps = Range(rate, rate)
            require(fps in info.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)!!)
            val map = info.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)!!
            val size = Size(width, height)
            require(size in map.getOutputSizes(YUV_420_888))
            require(map.getOutputMinFrameDuration(YUV_420_888, size) <= 1_000_000_000L / rate + 1)
            val stream = Video(ImageReader.newInstance(width, height, YUV_420_888, 3), fps)
            try {
                stream.reader.setOnImageAvailableListener(stream::receive, stream.handler)
                // Keep late onOpened callbacks deliverable after an opening timeout.
                manager.openCamera(id, stream, Handler(android.os.Looper.getMainLooper()))
                check(stream.ready.await(8, TimeUnit.SECONDS)) { "Camera opening timed out" }
                stream.checkError()
                return stream
            } catch (e: Throwable) {
                stream.close()
                throw e
            }
        }
    }

    private val ready = CountDownLatch(1)
    private val thread = HandlerThread("SlimCoreCamera").apply { start() }
    private val handler = Handler(thread.looper)
    private val frames = ArrayBlockingQueue<Pair<Long, ByteArray>>(1)
    private var device: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var closed = false
    private var first: Long? = null
    private var lastTimestamp = 0L
    @Volatile private var error: Throwable? = null

    private fun checkError() { error?.let { throw it } }

    @Synchronized private fun guarded(block: () -> Unit) {
        if (closed) return
        try { block() } catch (e: Exception) { fail(e) }
    }

    private fun fail(e: Throwable) {
        error = e
        ready.countDown()
        frames.clear()
        frames.offer(0L to ByteArray(0))
    }

    @Suppress("DEPRECATION")
    @Synchronized override fun onOpened(camera: CameraDevice) {
        if (closed) return camera.close()
        device = camera
        guarded {
            camera.createCaptureSession(listOf(reader.surface),
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigureFailed(s: CameraCaptureSession) {
                        fail(IllegalStateException("Camera configuration failed"))
                    }
                    override fun onConfigured(s: CameraCaptureSession) = guarded {
                        session = s
                        val request = camera.createCaptureRequest(CameraDevice.TEMPLATE_RECORD)
                        request.addTarget(reader.surface)
                        request.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, fps)
                        s.setRepeatingRequest(request.build(), null, handler)
                        ready.countDown()
                    }
                }, handler)
        }
    }

    override fun onDisconnected(camera: CameraDevice) = onError(camera, -1)
    override fun onError(camera: CameraDevice, code: Int) {
        camera.close()
        fail(IllegalStateException("Camera error $code"))
    }

    private fun receive(source: ImageReader) = guarded {
        source.acquireLatestImage()?.use { image ->
            if (first == null) first = image.timestamp
            val frame = (image.timestamp - first!!) to pack(image)
            frames.poll()
            frames.offer(frame)
        }
        Unit
    }

    // YUV_420_888 allows row padding and interleaved chroma.
    private fun pack(image: Image): ByteArray {
        check(image.width == reader.width && image.height == reader.height)
        val out = ByteArray(image.width * image.height * 3 / 2)
        var pos = 0
        image.planes.forEachIndexed { i, plane ->
            val buffer = plane.buffer
            val width = image.width shr minOf(i, 1)
            val height = image.height shr minOf(i, 1)
            val step = plane.pixelStride
            val base = buffer.position()
            repeat(height) { y ->
                val offset = base + y * plane.rowStride
                if (step == 1) {
                    buffer.position(offset)
                    buffer.get(out, pos, width)
                    pos += width
                } else {
                    repeat(width) { x -> out[pos++] = buffer.get(offset + x * step) }
                }
            }
        }
        return out
    }

    fun read(timeoutMs: Int): ByteArray? {
        checkError()
        val frame = frames.poll(timeoutMs.toLong(), TimeUnit.MILLISECONDS)
        checkError()
        if (frame == null) return null
        lastTimestamp = frame.first
        return frame.second
    }

    fun timestamp(): Long = lastTimestamp

    @Synchronized override fun close() {
        closed = true
        session?.close()
        device?.close()
        reader.close()
        frames.clear()
        thread.quitSafely()
    }
}
