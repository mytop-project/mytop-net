package dev.droidtop.shared.net

import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import dev.droidtop.shared.net.BoundedStreamCopy.FailureKind
import java.util.concurrent.CancellationException
import org.junit.Assert.*
import org.junit.Test

class BoundedStreamCopyTest {
    private class Input(bytes: ByteArray) : ByteArrayInputStream(bytes) {
        var closed = false
        override fun close() { closed = true; super.close() }
    }
    private class Output : ByteArrayOutputStream() {
        var closed = false
        var flushed = false
        override fun close() { closed = true; super.close() }
        override fun flush() { flushed = true; super.flush() }
    }

    @Test fun `exact and unknown lengths preserve bytes without taking ownership`() {
        for (expected in listOf(-1L, 3L)) {
            val input = Input(byteArrayOf(1, 2, 3))
            val output = Output()
            val progress = mutableListOf<Long>()
            assertEquals(3L, BoundedStreamCopy.copy(input, output, 10, expected, progress = { progress += it }))
            assertArrayEquals(byteArrayOf(1, 2, 3), output.toByteArray())
            assertEquals(3L, progress.last())
            assertFalse(input.closed); assertFalse(output.closed); assertFalse(output.flushed)
        }
        assertEquals(0L, BoundedStreamCopy.copy(Input(byteArrayOf()), Output(), 0, 0))
    }

    @Test fun `a short declared body and excess bytes fail instead of succeeding`() {
        val cases = listOf(
            Triple(10L, 4L, FailureKind.DECLARED_LENGTH_SHORT),
            Triple(10L, 2L, FailureKind.DECLARED_LENGTH_EXCEEDED),
            Triple(2L, -1L, FailureKind.BYTE_LIMIT),
            Triple(0L, -1L, FailureKind.BYTE_LIMIT),
        )
        for ((max, expected, kind) in cases) {
            val input = Input(byteArrayOf(1, 2, 3))
            val output = Output()
            val failure = assertThrows(BoundedStreamCopy.Failure::class.java) {
                BoundedStreamCopy.copy(input, output, max, expected)
            }
            assertEquals(kind, failure.kind)
            assertFalse(input.closed); assertFalse(output.closed); assertFalse(output.flushed)
            assertTrue(output.size().toLong() <= max)
            if (expected >= 0) assertTrue(output.size().toLong() <= expected)
        }
    }

    @Test fun `stream read and write failures keep their original cause`() {
        val readError = IOException("response closed")
        val writeError = IOException("destination closed")
        val input = object : InputStream() {
            override fun read(): Int = throw readError
        }
        val output = object : OutputStream() {
            override fun write(value: Int) = throw writeError
        }
        val read = assertThrows(BoundedStreamCopy.Failure::class.java) {
            BoundedStreamCopy.copy(input, Output(), 1)
        }
        val write = assertThrows(BoundedStreamCopy.Failure::class.java) {
            BoundedStreamCopy.copy(Input(byteArrayOf(1)), output, 1)
        }
        assertEquals(FailureKind.READ, read.kind)
        assertEquals(FailureKind.WRITE, write.kind)
        assertSame(readError, read.cause)
        assertSame(writeError, write.cause)
    }

    @Test fun `zero-byte read fails without spinning or accepting a partial response`() {
        val source = object : InputStream() {
            override fun read(): Int = error("Unexpected single-byte read")
            private var read = false
            override fun read(bytes: ByteArray, offset: Int, length: Int): Int {
                check(!read) { "A no-progress read must not be retried" }
                read = true
                return 0
            }
        }
        val failure = assertThrows(BoundedStreamCopy.Failure::class.java) {
            BoundedStreamCopy.copy(source, ByteArrayOutputStream(), maxBytes = 16)
        }
        assertEquals(FailureKind.READ, failure.kind)
    }

    @Test fun `caller cancellation stops further reads and preserves its exception`() {
        val input = Input(ByteArray(128 * 1024) { it.toByte() })
        val output = Output()
        val cancelled = CancellationException("caller cancelled")
        var received = 0L
        val failure = assertThrows(CancellationException::class.java) {
            BoundedStreamCopy.copy(input, output, 128 * 1024L,
                beforeRead = { if (received > 0) throw cancelled },
                progress = { received = it },
            )
        }
        assertSame(cancelled, failure)
        assertTrue(received > 0 && received < 128 * 1024L)
        assertEquals(received, output.size().toLong())
        assertFalse(input.closed); assertFalse(output.closed)
    }

    @Test fun `a destination policy can refuse before any bytes are written`() {
        val output = Output()
        val refusal = IllegalStateException("destination is not available")
        assertSame(refusal, assertThrows(IllegalStateException::class.java) {
            BoundedStreamCopy.copy(Input(byteArrayOf(1, 2, 3)), output, 3, beforeWrite = { throw refusal })
        })
        assertEquals(0, output.size())
        assertFalse(output.closed)
    }
}
