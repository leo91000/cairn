package build.cairn.app.ui

import androidx.compose.ui.graphics.Color
import org.junit.Assert.assertEquals
import org.junit.Test

/** Chart marks keep the web's colours: series in palette order, danger only for flagged marks. */
class ReplyPlotPaintTest {
    private fun palette(series: List<Color>, onSeries: List<Color>) =
        ReplyPalette(
            dark = false,
            sky = ReplyTone(Color.White, Color.Black),
            mint = ReplyTone(Color.White, Color.Black),
            sun = ReplyTone(Color.White, Color.Black),
            peach = ReplyTone(Color.White, Color.Black),
            lilac = ReplyTone(Color.White, Color.Black),
            series = series,
            onSeries = onSeries,
            accent = Color.Black,
            primary = Color.Black,
            onPrimary = Color.White,
            primaryEdge = Color.Black,
            surface = Color.White,
            raised = Color.White,
            inset = Color.White,
            line = Color.Gray,
            ink = Color.Black,
            muted = Color.Gray,
            halo = Color.Black,
        )

    @Test
    fun sevenSeriesTakeSevenDistinctColoursAndNeverTheDangerColour() {
        // A grouped bar chart with seven series, the most a chart draws: tone j - 1 per series.
        val series = (0..6).map { plotPaint("bar", target = false, it, "r", it, 7) }
        assertEquals(listOf(0, 1, 2, 3, 4, 5, 6), series)
        for ((colours, on) in listOf(LightSeries to LightOnSeries, DarkSeries to DarkOnSeries)) {
            assertEquals(7, colours.toSet().size)
            assertEquals(7, on.size)
            val chart = palette(colours, on)
            // The seventh series no longer repeats the first.
            assertEquals(colours, series.map(chart::chartColor))
            assertEquals(colours[0], chart.chartColor(7))
            // Explorer layers and avatars keep the first five, as the web's `seriesCount`.
            assertEquals(colours.take(5), (0..4).map(chart::seriesColor))
            assertEquals(colours[0], chart.seriesColor(5))
            assertEquals(on[0], chart.onSeriesColor(5))
        }
        // The fourth series is lilac, not the danger colour.
        assertEquals(3, plotPaint("line", target = false, 3, "l", 0, 4))
        assertEquals(3, plotPaint("stacked", target = true, 3, "r", 0, 9))
        // Tone 6 is the seventh series, not a guide.
        assertEquals(6, plotPaint("line", target = false, 6, "l", 0, 3))
    }

    @Test
    fun targetsNegativeStepsAndTheCriticalPathKeepTheDangerColour() {
        // The target line is the last mark.
        assertEquals(PlotDanger, plotPaint("bar", target = true, 3, "l", 8, 9))
        // A fourth series line before it is not.
        assertEquals(3, plotPaint("line", target = true, 3, "l", 3, 9))
        assertEquals(PlotDanger, plotPaint("waterfall", target = false, 3, "r", 2, 5))
        assertEquals(0, plotPaint("waterfall", target = false, 0, "r", 1, 5))
        for (plot in listOf("calendar", "timeline", "gantt")) {
            assertEquals(PlotDanger, plotPaint(plot, target = false, 3, "r", 0, 3))
        }
        // Guides, tone 7, are muted.
        assertEquals(PlotMuted, plotPaint("line", target = false, PlotGuide, "l", 0, 3))
        assertEquals(PlotMuted, plotPaint("bar", target = true, 7, "l", 8, 9))
    }
}
