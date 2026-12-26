package build.cairn.app.ui

/**
 * The same journey already runs under Robolectric in `testDebugUnitTest`, and the device class only
 * adds optional screenshots. CI and local emulator runs skip these classes with `--not-annotation`
 * so emulators stay focused on real device behavior. Leave it off when the device run produces a
 * required CI capture or checks something Robolectric cannot, such as the Android Keystore, real
 * gestures, WebView rendering, system insets, or permissions.
 */
@Target(AnnotationTarget.CLASS)
@Retention(AnnotationRetention.RUNTIME)
annotation class RobolectricTwin
