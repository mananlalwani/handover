package org.handover.android

import android.app.Activity
import android.content.Context
import android.content.res.Configuration
import android.graphics.Color

internal data class HandoverPalette(
    val isDark: Boolean,
    val surface: Int,
    val surfaceCard: Int,
    val outline: Int,
    val divider: Int,
    val onSurface: Int,
    val onSurfaceVariant: Int,
    val primary: Int,
    val onPrimary: Int,
    val secondaryContainer: Int,
    val onSecondaryContainer: Int,
    val successContainer: Int,
    val onSuccessContainer: Int,
    val warningContainer: Int,
    val onWarningContainer: Int,
    val selectedChip: Int,
    val unselectedChip: Int,
    val disabledText: Int,
    val ripple: Int,
)

private val LightPalette = HandoverPalette(
    isDark = false,
    surface = Color.rgb(241, 244, 249),
    surfaceCard = Color.WHITE,
    outline = Color.rgb(224, 228, 236),
    divider = Color.rgb(234, 236, 242),
    onSurface = Color.rgb(24, 30, 44),
    onSurfaceVariant = Color.rgb(92, 99, 116),
    primary = Color.rgb(48, 84, 210),
    onPrimary = Color.WHITE,
    secondaryContainer = Color.rgb(238, 242, 253),
    onSecondaryContainer = Color.rgb(42, 72, 170),
    successContainer = Color.rgb(232, 245, 237),
    onSuccessContainer = Color.rgb(32, 105, 62),
    warningContainer = Color.rgb(255, 241, 204),
    onWarningContainer = Color.rgb(102, 61, 0),
    selectedChip = Color.rgb(205, 218, 255),
    unselectedChip = Color.rgb(238, 240, 246),
    disabledText = Color.rgb(130, 139, 159),
    ripple = Color.argb(32, 48, 84, 210),
)

private val DarkPalette = HandoverPalette(
    isDark = true,
    surface = Color.rgb(17, 19, 24),
    surfaceCard = Color.rgb(28, 31, 38),
    outline = Color.rgb(46, 51, 62),
    divider = Color.rgb(38, 43, 53),
    onSurface = Color.rgb(227, 230, 238),
    onSurfaceVariant = Color.rgb(166, 174, 191),
    primary = Color.rgb(168, 199, 250),
    onPrimary = Color.rgb(11, 40, 89),
    secondaryContainer = Color.rgb(37, 44, 61),
    onSecondaryContainer = Color.rgb(211, 227, 253),
    successContainer = Color.rgb(26, 51, 38),
    onSuccessContainer = Color.rgb(139, 224, 169),
    warningContainer = Color.rgb(65, 46, 16),
    onWarningContainer = Color.rgb(255, 213, 141),
    selectedChip = Color.rgb(43, 61, 107),
    unselectedChip = Color.rgb(34, 38, 48),
    disabledText = Color.rgb(109, 116, 133),
    ripple = Color.argb(48, 168, 199, 250),
)

internal enum class HandoverThemeMode(val key: String, val label: String) {
    SYSTEM("system", "System default"),
    LIGHT("light", "Light"),
    DARK("dark", "Dark");

    companion object {
        private const val PREFS = "handover_ui"
        private const val KEY = "theme_mode"

        fun load(context: Context): HandoverThemeMode {
            val saved = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .getString(KEY, SYSTEM.key)
            return entries.firstOrNull { it.key == saved } ?: SYSTEM
        }

        fun save(context: Context, mode: HandoverThemeMode) {
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY, mode.key)
                .apply()
        }
    }
}

internal fun Activity.applyHandoverTheme() {
    when (HandoverThemeMode.load(this)) {
        HandoverThemeMode.SYSTEM -> Unit
        HandoverThemeMode.LIGHT -> setTheme(R.style.Theme_Handover_Light)
        HandoverThemeMode.DARK -> setTheme(R.style.Theme_Handover_Dark)
    }
}

internal val Context.palette: HandoverPalette
    get() = when (HandoverThemeMode.load(this)) {
        HandoverThemeMode.DARK -> DarkPalette
        HandoverThemeMode.LIGHT -> LightPalette
        HandoverThemeMode.SYSTEM -> {
            if ((resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES) {
                DarkPalette
            } else {
                LightPalette
            }
        }
    }
