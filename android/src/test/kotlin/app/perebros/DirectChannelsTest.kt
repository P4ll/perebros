package app.perebros

import org.junit.Assert.*
import org.junit.Test

class DirectChannelsTest {
    private val fallbacks = listOf(DirectChannel.Band.FiveGHz, DirectChannel.Band.Auto)

    @Test fun reuseTheStationChannelBeforeTryingEitherBand() {
        for (mhz in listOf(5160, 5240, 5500, 5745, 5805, 5885)) {
            val sameChannel = DirectChannel.Current(mhz)
            assertEquals(listOf(sameChannel) + fallbacks, directChannels(mhz))
            assertTrue(sameChannel.accepts(mhz))
            assertFalse(sameChannel.accepts(if (mhz == 5240) 5805 else 5240))
        }
    }

    @Test fun unknownAndNonFiveGhzFrequenciesKeepTheExistingFallbacks() {
        for (mhz in listOf(null, -1, 0, 2412, 5155, 5241, 5890, 5935, 6115)) {
            assertEquals(fallbacks, directChannels(mhz))
        }
        assertTrue(fallbacks.all { it.accepts(5745) })
        assertTrue(DirectChannel.Current(5240).accepts(0)) // Frequency not reported by the platform.
    }

    @Test fun fallbackDoesNotRenewTheSharedSetupDeadline() {
        val overall = 38_000L
        val (sameChannel, fiveGhz, auto) = directChannels(5240)
        assertEquals(9_000L, sameChannel.deadline(0, overall))
        assertEquals(26_000L, fiveGhz.deadline(9_000, overall))
        assertEquals(overall, auto.deadline(26_000, overall))
        assertEquals(overall, sameChannel.deadline(37_900, overall))
    }
}
