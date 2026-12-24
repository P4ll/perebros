package app.perebros

import android.content.Context

internal fun syncFolder(context: Context, store: SyncStore, config: SyncSettings, peer: Peer, periodic: Boolean): String {
    fun checkCurrent() {
        syncCancelled()
        val current = store.get(peer)
        if (current?.id != config.id || periodic && !current.periodic) throw InterruptedException()
    }

    checkCurrent()
    val local = SyncFiles(context.contentResolver, config.tree)
    val phone = local.scan()
    val remote = SyncRemote(peer)
    if (!config.active) {
        checkCurrent()
        remote.enable()
        store.update(peer, config, config.copy(active = true))
    }
    val mac = remote.manifest()
    val prior = store.baseline(config)
    var plan = syncPlan(phone, mac, prior)
    val conflicts = plan.conflicts.size
    if (conflicts > 0) {
        val remoteNames = mac.keys.mapTo(HashSet(), ::syncFold)
        for (path in plan.conflicts) {
            checkCurrent()
            local.preserve(path, remoteNames)
        }
        plan = syncPlan(local.scan(), mac, prior)
        if (plan.conflicts.isNotEmpty()) throw ProtocolError("New conflicts appeared during sync. Retry to continue.")
    }

    val synced = mac.toMutableMap()
    for (change in plan.changes) {
        checkCurrent()
        change.applyTo(local, remote)
        synced[change.path] = change.content
    }
    checkCurrent()
    store.baseline(peer, config, synced)
    return when {
        conflicts > 0 -> "Sync complete. Conflicts preserved: $conflicts."
        plan.changes.isEmpty() -> "Up to date. No files copied."
        else -> "Sync complete. Updated entries: ${plan.changes.size}."
    }
}

private fun SyncChange.applyTo(local: SyncFiles, remote: SyncRemote) {
    when {
        content == null -> if (upload) remote.mkdir(path) else local.mkdir(path)
        upload -> local.input(path).use { remote.upload(path, content, prior, it) }
        else -> local.download(path, content, prior) { remote.download(path, content, it) }
    }
}
