package app.perebros

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract as Docs
import android.provider.DocumentsContract.Document as Doc
import java.io.InputStream
import java.io.OutputStream
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

internal data class FolderItem(val id: String, val name: String, val directory: Boolean)

internal fun archiveFolder(
    output: OutputStream, root: FolderItem, list: (FolderItem) -> List<FolderItem>,
    open: (FolderItem) -> InputStream, progress: (Long) -> Unit
) {
    ZipOutputStream(output).use { zip ->
        FolderWriter(zip, list, open, progress).add(root, "")
    }
}

private class FolderWriter(
    private val zip: ZipOutputStream,
    private val list: (FolderItem) -> List<FolderItem>,
    private val open: (FolderItem) -> InputStream,
    private val progress: (Long) -> Unit
) {
    private val buffer = ByteArray(65_536)
    private val parents = mutableSetOf<String>()
    private var copied = 0L

    fun add(item: FolderItem, parent: String) {
        val name = safeName(item.name)
        if (name.trimEnd(' ', '.').isEmpty()) throw ProtocolError("The folder contains an unsafe name.")
        progress(copied)
        if (item.directory) addDirectory(item, "$parent$name/") else addFile(item, parent + name)
    }

    private fun addDirectory(item: FolderItem, path: String) {
        if (parents.size >= 64 || !parents.add(item.id)) {
            throw ProtocolError("The selected folder has a cycle or more than 64 levels.")
        }
        zip.putNextEntry(ZipEntry(path))
        zip.closeEntry()
        val children = list(item)
        val names = HashSet<String>()
        if (children.any { !names.add(it.name) }) {
            throw ProtocolError("The selected folder contains duplicate names.")
        }
        children.forEach { add(it, path) }
        parents.remove(item.id)
    }

    private fun addFile(item: FolderItem, path: String) {
        zip.putNextEntry(ZipEntry(path))
        open(item).use { input ->
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                zip.write(buffer, 0, count)
                copied += count
                progress(copied)
            }
        }
        zip.closeEntry()
    }
}

internal class DocumentFolder(private val resolver: ContentResolver, private val tree: Uri) {
    init {
        if (tree.scheme != "content" || !Docs.isTreeUri(tree)) throw ProtocolError("Choose a folder from Android Files.")
    }

    private val columns = arrayOf(Doc.COLUMN_DOCUMENT_ID, Doc.COLUMN_DISPLAY_NAME, Doc.COLUMN_MIME_TYPE)
    private fun document(id: String) = Docs.buildDocumentUriUsingTree(tree, id)

    private fun query(uri: Uri): List<FolderItem> = resolver.query(uri, columns, null, null, null)?.use { cursor ->
        buildList {
            while (cursor.moveToNext()) {
                add(FolderItem(cursor.getString(0), cursor.getString(1), cursor.getString(2) == Doc.MIME_TYPE_DIR))
            }
        }
    } ?: throw ProtocolError("Could not read the selected folder.")

    val root = query(document(Docs.getTreeDocumentId(tree))).singleOrNull()?.takeIf { it.directory }
        ?: throw ProtocolError("Could not open the selected folder.")

    fun zip(output: OutputStream, progress: (Long) -> Unit) = archiveFolder(output, root,
        list = { query(Docs.buildChildDocumentsUriUsingTree(tree, it.id)) },
        open = { resolver.openInputStream(document(it.id)) ?: throw ProtocolError("Could not open ${it.name}.") },
        progress = progress)
}
