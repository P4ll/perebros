package app.perebros

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import java.io.FileNotFoundException
import java.io.InputStream
import java.io.OutputStream
import java.security.MessageDigest

internal class SyncFiles(private val resolver: ContentResolver, private val tree: Uri) {
    private data class Node(val uri: Uri, val name: String, val directory: Boolean)
    private val root = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
    private val nodes = mutableMapOf<String, Node>()
    private val buffer = ByteArray(65_536)
    private val columns = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE)

    fun scan(): Map<String, SyncContent?> {
        nodes.clear()
        val index = mutableMapOf<String, SyncContent?>()
        fun visit(parent: Uri, prefix: String) {
            for (node in children(parent)) {
                syncCancelled()
                if (syncReserved(node.name)) continue
                val path = syncPath(prefix + node.name)
                if (nodes.put(path, node) != null) throw ProtocolError("The Android folder has duplicate names.")
                index[path] = if (node.directory) null else fingerprint(node.uri)
                if (node.directory) visit(node.uri, "$path/")
            }
        }
        visit(root, "")
        return index
    }

    fun mkdir(path: String) {
        val parent = parent(path)
        val name = path.substringAfterLast('/')
        requireAbsent(parent, name)
        val uri = DocumentsContract.createDocument(resolver, parent, Document.MIME_TYPE_DIR, name)
            ?: throw ProtocolError("Android could not create a sync folder.")
        if (displayName(uri) != name) throw changed()
        nodes[path] = Node(uri, name, directory = true)
    }

    fun input(path: String): InputStream = resolver.openInputStream(nodes[path]?.uri ?: throw changed())
        ?: throw FileNotFoundException()

    fun preserve(path: String, remoteNames: Set<String>) {
        val parent = parent(path)
        val original = path.substringAfterLast('/')
        val source = children(parent).singleOrNull { it.name == original } ?: throw changed()
        val name = alternate(path, "conflict", parent, remoteNames)
        rename(source.uri, name)
    }

    fun download(path: String, expected: SyncContent, prior: SyncContent?, load: (OutputStream) -> Unit) {
        val parent = parent(path)
        val name = path.substringAfterLast('/')
        val stageName = ".perebros-sync-${newId()}.bin"
        val stage = DocumentsContract.createDocument(resolver, parent, "application/octet-stream", stageName)
            ?: throw ProtocolError("Android could not stage a sync download.")
        if (displayName(stage) != stageName) throw ProtocolError("This Android folder cannot stage sync downloads.")
        var pending: Uri? = stage
        var recovery: Uri? = null
        var installed = false
        try {
            (resolver.openOutputStream(stage, "w") ?: throw FileNotFoundException()).use(load)
            if (fingerprint(stage) != expected) throw changed()
            val current = verifiedPrior(parent, name, prior)
            if (current != null) {
                val recoveryName = alternate(path, "recovery", parent)
                recovery = renameRaw(current, recoveryName)
                if (displayName(recovery) != recoveryName || fingerprint(recovery) != prior) throw changed()
            }
            requireAbsent(parent, name)
            val published = renameRaw(stage, name)
            pending = null
            if (displayName(published) != name) throw changed()
            installed = true
            if (recovery != null) {
                if (fingerprint(recovery) != prior) throw changed()
                if (!DocumentsContract.deleteDocument(resolver, recovery)) {
                    throw ProtocolError("The prior Android file was kept as a recovery copy.")
                }
            }
        } finally {
            pending?.let { runCatching { DocumentsContract.deleteDocument(resolver, it) } }
            if (!installed) recovery?.let { saved ->
                runCatching {
                    requireAbsent(parent, name)
                    rename(saved, name)
                }
            }
        }
    }

    private fun verifiedPrior(parent: Uri, name: String, prior: SyncContent?): Uri? {
        val current = uniqueChild(parent, name)
        if (prior == null) {
            if (current != null) throw changed()
            return null
        }
        if (current == null || current.directory || fingerprint(current.uri) != prior) throw changed()
        return current.uri
    }

    private fun parent(path: String): Uri {
        val prefix = path.substringBeforeLast('/', "")
        return if (prefix.isEmpty()) root else nodes[prefix]?.takeIf { it.directory }?.uri ?: throw changed()
    }

    private fun alternate(path: String, kind: String, parent: Uri, remoteNames: Set<String> = emptySet()): String {
        val name = "Perebros $kind ${newId()}"
        val prefix = path.substringBeforeLast('/', "").let { if (it.isEmpty()) it else "$it/" }
        val original = "$name - ${path.substringAfterLast('/')}"
        val candidate = original.takeIf { it.toByteArray(Charsets.UTF_8).size <= 255 && (prefix + it).toByteArray(Charsets.UTF_8).size <= 4096 } ?: name
        val relative = syncPath(prefix + candidate)
        if (syncFold(relative) in remoteNames) throw changed()
        requireAbsent(parent, candidate)
        return candidate
    }

    private fun renameRaw(uri: Uri, name: String): Uri = DocumentsContract.renameDocument(resolver, uri, name)
        ?: throw ProtocolError("This Android folder does not support the rename needed for safe sync.")

    private fun rename(uri: Uri, name: String) {
        if (displayName(renameRaw(uri, name)) != name) throw changed()
    }

    private fun displayName(uri: Uri): String = resolver.query(uri, arrayOf(Document.COLUMN_DISPLAY_NAME), null, null, null)?.use {
        if (it.moveToFirst()) it.getString(0) else null
    } ?: throw FileNotFoundException()

    private fun children(parent: Uri): List<Node> {
        val query = DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getDocumentId(parent))
        return resolver.query(query, columns, null, null, null)?.use { cursor ->
            if (cursor.extras.getBoolean(DocumentsContract.EXTRA_LOADING)) throw ProtocolError("The Android folder is still loading.")
            buildList {
                while (cursor.moveToNext()) add(Node(
                    DocumentsContract.buildDocumentUriUsingTree(tree, cursor.getString(0)), cursor.getString(1),
                    cursor.getString(2) == Document.MIME_TYPE_DIR
                ))
            }
        } ?: throw FileNotFoundException()
    }

    private fun uniqueChild(parent: Uri, name: String): Node? {
        val folded = syncFold(name)
        var match: Node? = null
        for (node in children(parent)) {
            if (syncFold(node.name) != folded) continue
            if (match != null || node.name != name) throw changed()
            match = node
        }
        return match
    }

    private fun requireAbsent(parent: Uri, name: String) {
        if (uniqueChild(parent, name) != null) throw changed()
    }

    private fun fingerprint(uri: Uri): SyncContent {
        val digest = MessageDigest.getInstance("SHA-256")
        var size = 0L
        (resolver.openInputStream(uri) ?: throw FileNotFoundException()).use {
            while (true) {
                syncCancelled()
                val count = it.read(buffer)
                if (count < 0) break
                digest.update(buffer, 0, count)
                size += count
            }
        }
        return SyncContent(size, digest.digest().hex())
    }

    private fun changed() = ProtocolError("The Android folder changed during sync. Check both folders and retry.")
}
