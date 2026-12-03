package dev.droidtop.shared.net

import java.io.IOException
import java.io.InputStream
import java.io.OutputStream

/**
 * Copies an already-owned stream without closing/flushing either side, retrying or opening a connection.
 * Callers own timeouts and interruption of blocking reads. Hooks may cancel by throwing; their exception propagates.
 */
object BoundedStreamCopy {
    enum class FailureKind { READ, WRITE, BYTE_LIMIT, DECLARED_LENGTH_EXCEEDED, DECLARED_LENGTH_SHORT }

    class Failure(val kind: FailureKind, message: String, cause: IOException? = null) : IOException(message, cause)

    @Throws(IOException::class)
    fun copy(
        input: InputStream,
        output: OutputStream,
        maxBytes: Long,
        expectedBytes: Long = -1,
        beforeRead: () -> Unit = {},
        beforeWrite: (Int) -> Unit = {},
        progress: (Long) -> Unit = {},
    ): Long {
        require(maxBytes >= 0 && expectedBytes >= -1 && expectedBytes <= maxBytes)
        val bytes = ByteArray(32 * 1024)
        var done = 0L
        while (true) {
            beforeRead()
            val count = try {
                input.read(bytes)
            } catch (failure: IOException) {
                throw Failure(FailureKind.READ, "Could not read the response", failure)
            }
            if (count < 0) break
            if (count == 0) throw Failure(FailureKind.READ, "The response stopped making progress")
            if (done > maxBytes - count) throw Failure(FailureKind.BYTE_LIMIT, "The response exceeds its byte limit")
            if (expectedBytes >= 0 && done > expectedBytes - count) {
                throw Failure(FailureKind.DECLARED_LENGTH_EXCEEDED, "The response exceeds its declared length")
            }
            beforeWrite(count)
            try {
                output.write(bytes, 0, count)
            } catch (failure: IOException) {
                throw Failure(FailureKind.WRITE, "Could not write the response", failure)
            }
            done += count
            progress(done)
        }
        if (expectedBytes >= 0 && done != expectedBytes) {
            throw Failure(FailureKind.DECLARED_LENGTH_SHORT, "The response ended before all declared bytes arrived")
        }
        return done
    }
}
