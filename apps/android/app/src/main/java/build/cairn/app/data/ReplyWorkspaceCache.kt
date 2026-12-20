package build.cairn.app.data

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.security.KeyStore
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.serialization.json.*

/**
 * The last model a block workspace received from the installation, kept on this device so the panel
 * opens offline or before its first response. One slot per installation, account, conversation and
 * block ID; a different block revision replaces it. The device key never leaves the Android
 * keystore, and sign-out clears every slot.
 */
internal class ReplyWorkspaceCache(
    private val root: File,
    private val encode: (String, ByteArray) -> ByteArray = { _, bytes -> bytes },
    private val decode: (String, ByteArray) -> ByteArray = { _, bytes -> bytes },
) {
    // The web's limit for one snapshot; the encrypted file adds a small margin.
    private val maxModelBytes = 256 * 1024
    private val maxBytes = maxModelBytes + 4096
    private val maxEntries = 64
    private val maxAgeMillis = 7L * 24 * 60 * 60 * 1000
    private val entryName = Regex("[0-9a-f]{64}(\\.bak|\\.new)?")

    private fun digest(text: String) =
        MessageDigest.getInstance("SHA-256").digest(text.toByteArray()).joinToString("") {
            "%02x".format(it)
        }

    private fun key(scope: String, chat: String, block: String) =
        digest("$scope\u0000$chat\u0000$block")

    // Stored inside the encrypted body so a deleted chat's snapshots can be found for every
    // account and permission of the installation (the scope's first part).
    private fun owner(scope: String, chat: String) =
        digest("${scope.substringBefore('\u0000')}\u0000$chat")

    @Synchronized
    fun read(scope: String, chat: String, block: String, revision: String): JsonObject? {
        val key = key(scope, chat, block)
        val file = AtomicFile(File(root, key))
        return try {
            val backup = File(root, "$key.bak")
            // AtomicFile.readFully() restores .bak when present; check the file it will read.
            val source = if (backup.exists()) backup else file.baseFile
            if (!source.exists()) return null
            val modified = source.lastModified()
            if (modified > 0L && modified < System.currentTimeMillis() - maxAgeMillis) {
                file.delete()
                return null
            }
            val bytes = file.readFully()
            if (bytes.size > maxBytes) throw IOException("Workspace snapshot is too large.")
            val body = wireJson.parseToJsonElement(decode(key, bytes).decodeToString()).jsonObject
            check((body["version"] as? JsonPrimitive)?.intOrNull == 1)
            if ((body["revision"] as? JsonPrimitive)?.contentOrNull != revision) {
                // The block changed: its saved view no longer describes it.
                file.delete()
                null
            } else body["model"] as? JsonObject
        } catch (_: FileNotFoundException) {
            null
        } catch (_: Exception) {
            file.delete()
            null
        }
    }

    /**
     * Writes the snapshot unless [keep] says otherwise. [keep] is checked under the same lock as
     * [removeChat] and [clear], so a session discarded before either never writes after it.
     */
    @Synchronized
    fun write(
        scope: String,
        chat: String,
        block: String,
        revision: String,
        model: JsonObject,
        keep: () -> Boolean = { true },
    ) {
        if (!keep()) return
        val key = key(scope, chat, block)
        try {
            val bytes = buildJsonObject {
                put("version", 1)
                put("chat", owner(scope, chat))
                put("revision", revision)
                put("model", model)
            }
                .toString()
                .toByteArray()
            if (bytes.size > maxModelBytes) {
                AtomicFile(File(root, key)).delete()
                return
            }
            val encoded = encode(key, bytes)
            if (encoded.size > maxBytes) {
                AtomicFile(File(root, key)).delete()
                return
            }
            if (!root.isDirectory && !root.mkdirs())
                throw IOException("Workspace directory unavailable.")
            val file = AtomicFile(File(root, key))
            val output = file.startWrite()
            try {
                output.write(encoded)
                file.finishWrite(output)
            } catch (error: Exception) {
                file.failWrite(output)
                throw error
            }
            prune(key)
        } catch (_: Exception) {
            // The live model stays in memory; only the offline copy is missing. No older copy
            // outlives the failed write, as on the web.
            try {
                AtomicFile(File(root, key(scope, chat, block))).delete()
            } catch (_: Exception) {}
        }
    }

    /**
     * Deletes every account's snapshots of a deleted chat, with the files an interrupted write left
     * beside them. Unreadable entries go too.
     */
    @Synchronized
    fun removeChat(scope: String, chat: String) {
        val owner = owner(scope, chat)
        root
            .listFiles()
            .orEmpty()
            .filter { entryName.matches(it.name) }
            .map { it.name.take(64) }
            .distinct()
            .forEach { name ->
                val entry = AtomicFile(File(root, name))
                val matches =
                    try {
                        val body =
                            wireJson
                                .parseToJsonElement(
                                    decode(name, entry.readFully()).decodeToString()
                                )
                                .jsonObject
                        (body["chat"] as? JsonPrimitive)?.contentOrNull == owner
                    } catch (_: Exception) {
                        true
                    }
                if (matches) {
                    entry.delete()
                    // AtomicFile leaves an unfinished new copy to its next write.
                    File(root, "$name.new").delete()
                }
            }
    }

    @Synchronized
    fun remove(scope: String, chat: String, block: String, onlyRevision: String? = null) {
        val key = key(scope, chat, block)
        val entry = AtomicFile(File(root, key))
        if (onlyRevision != null) {
            val matches =
                try {
                    val body =
                        wireJson
                            .parseToJsonElement(decode(key, entry.readFully()).decodeToString())
                            .jsonObject
                    (body["revision"] as? JsonPrimitive)?.contentOrNull == onlyRevision
                } catch (_: FileNotFoundException) {
                    return
                } catch (_: Exception) {
                    true
                }
            if (!matches) return
        }
        entry.delete()
    }

    @Synchronized
    fun clear() {
        root.listFiles()?.filter { entryName.matches(it.name) }?.forEach { it.delete() }
    }

    private fun prune(keep: String) {
        val cutoff = System.currentTimeMillis() - maxAgeMillis
        root
            .listFiles()
            .orEmpty()
            .filter { entryName.matches(it.name) }
            .groupBy { it.name.take(64) }
            .entries
            .sortedWith(
                compareByDescending<Map.Entry<String, List<File>>> { it.key == keep }
                    .thenByDescending { entry -> entry.value.maxOf { it.lastModified() } }
            )
            .forEachIndexed { index, entry ->
                if (
                    entry.key != keep &&
                        (index >= maxEntries || entry.value.all { it.lastModified() < cutoff })
                )
                    AtomicFile(File(root, entry.key)).delete()
            }
    }

    companion object {
        fun encrypted(
            context: Context,
            directory: File = File(context.noBackupFilesDir, "reply-workspaces-v1"),
        ): ReplyWorkspaceCache {
            fun key(): SecretKey {
                val alias = "cairn.reply-workspaces.v1"
                val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
                return (store.getKey(alias, null) as? SecretKey)
                    ?: KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
                        .apply {
                            init(
                                KeyGenParameterSpec.Builder(
                                        alias,
                                        KeyProperties.PURPOSE_ENCRYPT or
                                            KeyProperties.PURPOSE_DECRYPT,
                                    )
                                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                                    .build()
                            )
                        }
                        .generateKey()
            }
            return ReplyWorkspaceCache(
                directory,
                { name, bytes ->
                    val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                    cipher.init(Cipher.ENCRYPT_MODE, key())
                    cipher.updateAAD(name.toByteArray())
                    cipher.iv + cipher.doFinal(bytes)
                },
                { name, bytes ->
                    val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                    cipher.init(
                        Cipher.DECRYPT_MODE,
                        key(),
                        GCMParameterSpec(128, bytes.copyOfRange(0, 12)),
                    )
                    cipher.updateAAD(name.toByteArray())
                    cipher.doFinal(bytes.copyOfRange(12, bytes.size))
                },
            )
        }
    }
}
