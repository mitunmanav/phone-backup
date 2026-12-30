package org.phonebackup.companion

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ProtocolTest {
    @Test
    fun aDurationInWeeksDaysHoursMinutesAndSecondsIsCounted() {
        assertEquals(604_800_000L, durationMillis("P1W"))
        assertEquals(90_061_000L, durationMillis("P1DT1H1M1S"))
        assertEquals(3_600_000L, durationMillis("+PT1H"))
    }

    @Test
    fun aDurationThatDoesNotFitIsRefused() {
        assertNull(durationMillis("P9223372036854775808S"))
        assertNull(durationMillis("P9999999999999999S"))
        assertNull(durationMillis("P9223372036854775807W"))
    }

    @Test
    fun anEventEndPastTheLargestTimeStaysTheLargestTime() {
        assertEquals(Long.MAX_VALUE, eventSpan(Long.MAX_VALUE - 1000, null, "PT2S", false, false).end)
    }

    @Test
    fun anEventSpanAcrossTheWholeRangeFallsBackToItsDuration() {
        val span = eventSpan(Long.MIN_VALUE, Long.MAX_VALUE, "PT2S", false, false)
        assertEquals(Long.MIN_VALUE + 2000L, span.end)
    }
}
