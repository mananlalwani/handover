# Keep line numbers and source file names for crash diagnostics.
-keepattributes SourceFile,LineNumberTable

# WebRTC invokes Java methods and fields from native JNI libraries.
-keep class org.webrtc.** { *; }
-dontwarn org.webrtc.**

# ZXing barcode scanner and embedded camera capture views use reflection.
-keep class com.google.zxing.** { *; }
-keep class com.journeyapps.barcodescanner.** { *; }
-dontwarn com.google.zxing.**
-dontwarn com.journeyapps.barcodescanner.**
