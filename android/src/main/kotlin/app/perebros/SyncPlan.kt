package app.perebros

import java.text.Normalizer
import java.util.Locale

internal data class SyncContent(val size: Long, val hash: String)
internal data class SyncChange(val path: String, val upload: Boolean, val content: SyncContent?, val prior: SyncContent?)
internal data class SyncPlan(val conflicts: List<String>, val changes: List<SyncChange>)

internal fun syncPlan(
    phone: Map<String, SyncContent?>, mac: Map<String, SyncContent?>, baseline: Map<String, SyncContent>
): SyncPlan {
    val macNames = mac.keys.associateBy(::syncFold)
    if (macNames.size != mac.size) throw ProtocolError("The Mac folder has names that differ only by case or Unicode spelling.")
    val phoneNames = mutableMapOf<String, String>()
    for (path in phone.keys.sorted()) {
        val folded = syncFold(path)
        if (path == macNames[folded]) phoneNames[folded] = path else phoneNames.putIfAbsent(folded, path)
    }
    val conflicts = linkedSetOf<String>()
    val changes = mutableListOf<SyncChange>()
    for (path in (phone.keys + mac.keys).sorted()) {
        if (hasConflictedParent(path, conflicts)) continue
        val local = phone[path]
        val remote = mac[path]
        val folded = syncFold(path)
        when {
            path !in phone -> changes += SyncChange(path, false, remote, null)
            phoneNames[folded] != path || (macNames[folded]?.let { it != path } == true) -> conflicts += path
            path !in mac -> changes += SyncChange(path, true, local, null)
            local == remote -> Unit
            local == null || remote == null -> conflicts += path
            local == baseline[path] -> changes += SyncChange(path, false, remote, local)
            remote == baseline[path] -> changes += SyncChange(path, true, local, remote)
            else -> conflicts += path
        }
    }
    return SyncPlan(conflicts.toList(), changes)
}

private fun hasConflictedParent(path: String, conflicts: Set<String>): Boolean {
    if (conflicts.isEmpty()) return false
    var prefix = path
    while ('/' in prefix) {
        prefix = prefix.substringBeforeLast('/')
        if (prefix in conflicts) return true
    }
    return false
}

internal fun syncFold(path: String): String = Normalizer.normalize(path, Normalizer.Form.NFC).lowercase(Locale.ROOT)

internal fun syncReserved(name: String): Boolean =
    name.equals(".DS_Store", ignoreCase = true) || name.startsWith(".perebros-sync-", ignoreCase = true)

internal fun syncPath(path: String): String {
    val parts = path.split('/')
    if (parts.size > 64 || path.toByteArray(Charsets.UTF_8).size > 4096 || parts.any(::syncReserved)) {
        throw ProtocolError("A sync path is too long or reserved.")
    }
    parts.forEach(::safeName)
    return path
}
