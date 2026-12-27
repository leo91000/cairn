package build.cairn.app.ui

import build.cairn.app.data.Agent
import build.cairn.app.data.ConversationExecution
import build.cairn.app.data.LiveBatch
import build.cairn.app.data.LiveState
import build.cairn.app.data.MAIN_AGENT_ID
import build.cairn.app.data.Snapshot
import build.cairn.app.data.wireJson
import build.cairn.contracts.ConversationTaskSnapshot
import java.util.concurrent.TimeUnit
import okhttp3.mockwebserver.MockResponse

internal fun succeededExecutionFixture(agent: Agent): ConversationExecution =
    ConversationExecution(
        chatId = "6cc6efab-10af-54c7-a91b-dcff664166a1",
        status = "succeeded",
        snapshot =
            Snapshot(
                agent = agent,
                task =
                    ConversationTaskSnapshot(
                        agentId = MAIN_AGENT_ID,
                        id = "00000000-0000-4000-8000-000000000003",
                        name = "Fixture",
                        prompt = "Fixture",
                    ),
            ),
    )

internal fun throttledFrameResponse(frame: String, keepalives: Int = 10000): MockResponse =
    MockResponse()
        .setHeader("Content-Type", "text/event-stream")
        .setBody(frame + ": keepalive\n\n".repeat(keepalives))
        .throttleBody(frame.toByteArray().size.toLong(), 1, TimeUnit.SECONDS)

internal fun stateBatchResponse(state: LiveState): MockResponse {
    val frame =
        "event: batch\nid: 1\ndata: ${wireJson.encodeToString(LiveBatch(emptyList(), state, true, false))}\n\n"

    return throttledFrameResponse(frame, keepalives = 100000)
}
