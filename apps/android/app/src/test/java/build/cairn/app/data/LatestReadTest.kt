package build.cairn.app.data

import org.junit.Assert.assertEquals
import org.junit.Test

class LatestReadTest {
    private val reads = LatestRead()
    private val shown = mutableListOf<String>()

    private fun answer(request: Long, value: String, current: Boolean = true) =
        reads.show(request, { current }) { shown += value }

    @Test
    fun aSlowAnswerNeverReplacesALaterOne() {
        val beforeEdit = reads.start()
        val afterEdit = reads.start()

        answer(afterEdit, "after")
        answer(beforeEdit, "before")
        answer(afterEdit, "repeated")

        assertEquals(listOf("after"), shown)
    }

    @Test
    fun answersInOrderAreAllShown() {
        val first = reads.start()
        val second = reads.start()

        answer(first, "first")
        answer(second, "second")

        assertEquals(listOf("first", "second"), shown)
    }

    @Test
    fun aRefusedAnswerDoesNotHideAnEarlierRead() {
        val earlier = reads.start()
        val refused = reads.start()

        answer(refused, "another installation", current = false)
        answer(earlier, "earlier")

        assertEquals(listOf("earlier"), shown)
    }
}
