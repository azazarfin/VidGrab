# Keep JNI bridge methods & callback hooks invoked from native Rust code
-keep class com.vidgrab.android.engine.VidGrabEngineBridge { *; }
-keep interface com.vidgrab.android.engine.EngineEventListener { *; }
-keep interface com.vidgrab.android.engine.ToolProgressListener { *; }
-keep class com.vidgrab.android.browser.ChromiumTabManager$JsBridge { *; }
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}
