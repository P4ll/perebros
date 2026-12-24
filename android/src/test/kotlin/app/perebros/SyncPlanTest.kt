package app.perebros

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class SyncPlanTest {
    private val base = SyncContent(5, "original")
    private val phoneEdit = SyncContent(9, "android edit")
    private val macEdit = SyncContent(7, "mac edit")
    private val unchanged = SyncContent(0, "empty")

    private fun upload(path: String, content: SyncContent?, prior: SyncContent? = null) =
        SyncChange(path, true, content, prior)

    private fun download(path: String, content: SyncContent?, prior: SyncContent? = null) =
        SyncChange(path, false, content, prior)

    @Test fun changesFlowBothWaysWithoutCopyingUnchangedFiles() {
        val phone = mapOf("folder" to null, "folder/android" to phoneEdit, "mac" to base, "same" to unchanged)
        val mac = mapOf("folder" to null, "folder/android" to base, "mac" to macEdit, "same" to unchanged)
        val prior = mapOf("folder/android" to base, "mac" to base)
        val expected = listOf(upload("folder/android", phoneEdit, base), download("mac", macEdit, base))
        assertEquals(SyncPlan(emptyList(), expected), syncPlan(phone, mac, prior))
    }

    @Test fun missingFilesAreRestoredRatherThanDeleted() {
        val phone = mapOf("nested" to null, "nested/empty" to unchanged)
        val mac = mapOf("mac" to null, "mac/deeper" to null, "mac/deeper/item" to macEdit)
        val prior = mapOf("nested/empty" to unchanged, "mac/deeper/item" to macEdit)
        val expected = listOf(
            download("mac", null), download("mac/deeper", null), download("mac/deeper/item", macEdit),
            upload("nested", null), upload("nested/empty", unchanged)
        )
        assertEquals(SyncPlan(emptyList(), expected), syncPlan(phone, mac, prior))
    }

    @Test fun simultaneousAndFirstSyncDivergenceNeverOverwrite() {
        val phone = mapOf("same name" to phoneEdit)
        val mac = mapOf("same name" to macEdit)
        for (prior in listOf(emptyMap(), mapOf("same name" to base))) {
            assertEquals(SyncPlan(listOf("same name"), emptyList()), syncPlan(phone, mac, prior))
        }
        val preserved = mapOf("Perebros conflict - same name" to phoneEdit)
        val expected = listOf(upload("Perebros conflict - same name", phoneEdit), download("same name", macEdit))
        assertEquals(SyncPlan(emptyList(), expected), syncPlan(preserved, mac, emptyMap()))
    }

    @Test fun directoryConflictMovesWholeSubtreeAndCaseAliasesDoNotReplace() {
        val phone = mapOf("folder" to null, "folder/child" to phoneEdit, "Report" to base, "report" to phoneEdit)
        val mac = mapOf("folder" to macEdit, "Report" to base)
        assertEquals(SyncPlan(listOf("folder", "report"), emptyList()), syncPlan(phone, mac, emptyMap()))
        assertEquals(listOf("e\u0301"), syncPlan(mapOf("e\u0301" to phoneEdit), mapOf("é" to macEdit), emptyMap()).conflicts)
    }

    @Test fun unsafePathsCannotBeUsedInSync() {
        for (path in listOf("../file", "/folder", "folder/", "folder/.Perebros-Sync-hidden", "x\\y", "x\u0000y", "x/.DS_Store")) {
            assertThrows(path, ProtocolError::class.java) { syncPath(path) }
        }
        assertEquals("folder/雪 1", syncPath("folder/雪 1"))
    }

    @Test fun syncFolderIdMatchesTheMacForTheSamePairing() {
        assertEquals("ba7816bf8f01cfea414140de5dae2223", deviceId("abc"))
    }
}
