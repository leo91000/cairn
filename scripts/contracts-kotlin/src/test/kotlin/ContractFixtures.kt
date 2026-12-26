import java.io.File
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject

private val wireDirectory = File(System.getProperty("cairn.contractWire")).parentFile

internal fun Json.contractFixture(name: String): JsonObject =
    parseToJsonElement(File(wireDirectory, "../../../tests/fixtures/$name").readText()).jsonObject

internal fun Json.contractWire(name: String): JsonObject =
    parseToJsonElement(File(wireDirectory, name).readText()).jsonObject
