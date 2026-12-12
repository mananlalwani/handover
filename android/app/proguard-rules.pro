# Keep line numbers and source file names for crash diagnostics.
-keepattributes SourceFile,LineNumberTable

# WebRTC invokes Java methods and fields from native JNI libraries.
-keep class org.webrtc.** { *; }
-dontwarn org.webrtc.**

# WebRTC's JNI_OnLoad resolves org.jni_zero.JniZero by name from native code,
# so R8 must not strip or rename it even though no Java code references it.
-keep class org.jni_zero.** { *; }
-dontwarn org.jni_zero.**

# ZXing barcode scanner and embedded camera capture views use reflection.
-keep class com.google.zxing.** { *; }
-keep class com.journeyapps.barcodescanner.** { *; }
-dontwarn com.google.zxing.**
-dontwarn com.journeyapps.barcodescanner.**
