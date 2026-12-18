package build.cairn.app.data

import kotlinx.serialization.json.JsonObject

/** Private, process-local edits survive recycling a timeline row and rotating the screen. */
internal class ReplyDrafts {
    data class Key(val chat: String, val card: String, val block: String)

    data class Draft(val source: String, val edits: JsonObject, val sections: Map<String, String>)

    private val drafts =
        object : LinkedHashMap<Key, Draft>(32, 0.75f, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Key, Draft>) = size > 32
        }

    operator fun get(key: Key) = drafts[key]

    operator fun set(key: Key, value: Draft) {
        drafts[key] = value
    }

    fun discard(chat: String) {
        drafts.keys.removeAll { it.chat == chat }
    }

    fun clear() = drafts.clear()
}
