package app.perebros

import org.junit.Assert.*
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.util.zip.ZipInputStream

class FolderArchiveTest {
    private val root = FolderItem("root", "Photos", true)

    @Test fun archivePreservesNestedFilesAndEmptyFolders() {
        val archive = ByteArrayOutputStream()
        val children = mapOf(
            "root" to listOf(FolderItem("deep", "2026", true), FolderItem("empty", "Later", true)),
            "deep" to listOf(FolderItem("file", "été.jpg", false), FolderItem("zero", "blank", false))
        )
        val progress = mutableListOf<Long>()
        archiveFolder(archive, root, { children[it.id].orEmpty() }, {
            if (it.id == "file") byteArrayOf(0, 9, 20).inputStream() else byteArrayOf().inputStream()
        }, progress::add)
        val entries = linkedMapOf<String, List<Byte>>()
        ZipInputStream(archive.toByteArray().inputStream()).use { zip ->
            while (true) {
                val entry = zip.nextEntry ?: break
                entries[entry.name] = zip.readBytes().toList()
            }
        }
        assertEquals(listOf("Photos/", "Photos/2026/", "Photos/2026/été.jpg", "Photos/2026/blank", "Photos/Later/"),
            entries.keys.toList())
        assertEquals(listOf<Byte>(0, 9, 20), entries["Photos/2026/été.jpg"])
        assertEquals(emptyList<Byte>(), entries["Photos/2026/blank"])
        assertEquals(3L, progress.last())
    }

    private fun rejects(label: String, children: (FolderItem) -> List<FolderItem>) {
        assertThrows(label, ProtocolError::class.java) {
            archiveFolder(ByteArrayOutputStream(), root, children, { error("Opened ${it.name}") }, {})
        }
    }

    @Test fun unsafeOrAmbiguousNamesNeverOpenTheirContent() {
        for (name in listOf("../outside", "..", ".. ", "/absolute", "back\\slash", "C:drive", "hello\nworld", "x".repeat(256))) {
            rejects(name) { listOf(FolderItem("file", name, false)) }
        }
        rejects("duplicate names") { listOf(FolderItem("first", "same", false), FolderItem("second", "same", false)) }
    }

    @Test fun providerCyclesAndOverdeepFolderTreesDoNotRecurseForever() {
        rejects("cycle") { listOf(root.copy(name = "Loop")) }
        rejects("depth") { listOf(FolderItem("${it.id}/child", "child", true)) }
    }
}
