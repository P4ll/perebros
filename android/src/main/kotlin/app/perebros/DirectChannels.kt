package app.perebros

internal sealed interface DirectChannel {
    data class Current(val mhz: Int) : DirectChannel
    enum class Band : DirectChannel { FiveGHz, Auto }

    fun deadline(now: Long, setupDeadline: Long): Long =
        minOf(setupDeadline, now + if (this is Current) 9_000 else 17_000)

    fun accepts(reportedMhz: Int): Boolean = this !is Current || reportedMhz <= 0 || reportedMhz == mhz
}

internal fun directChannels(stationMhz: Int?): List<DirectChannel> = buildList {
    // These are the 5 GHz band bounds, not a regulatory allowlist. Android validates GO channels.
    if (stationMhz != null && stationMhz in 5160..5885 && stationMhz % 5 == 0) {
        add(DirectChannel.Current(stationMhz))
    }
    add(DirectChannel.Band.FiveGHz)
    add(DirectChannel.Band.Auto)
}
