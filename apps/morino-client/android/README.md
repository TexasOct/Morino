# Android FCM Push Bridge

This directory holds the minimal Java bridge matching the JNI entrypoint exported by
[`apps/morino-client/src/platform/push.rs`](../src/platform/push.rs):

- `java/app/morino/mobile/MorinoPushBridge.java` — exposes `nativeOnFcmToken(String)` and caches the latest token if it arrives before `libnsh.so` finishes loading.
- `java/app/morino/mobile/MorinoFirebaseMessagingService.java` — forwards `FirebaseMessagingService.onNewToken(String)` into `MorinoPushBridge`.

`package app.morino.mobile` is the internal JNI bridge class namespace and remains fixed even when Android's `applicationId` is overridden via `MORINO_ANDROID_BUNDLE_ID` or `MORINO_MOBILE_BUNDLE_ID`.

## Packaging with Firebase

`nsh package --target android` uses `aapt2` + `d8` rather than Gradle. When producing a Firebase-enabled Android APK:

1. Bundle the `firebase-messaging` AAR (and its transitive Play Services / Firebase dependencies) together with the compiled Java classes in `java/` under Android library configuration.
2. Add the generated `google-services` XML string resources (`google_app_id`, `gcm_defaultSenderId`, `google_api_key`, `project_id`) from your Firebase console project.
3. Register the messaging service inside `<application>` in `AndroidManifest.xml`:

```xml
<service
    android:name="app.morino.mobile.MorinoFirebaseMessagingService"
    android:exported="false">
    <intent-filter>
        <action android:name="com.google.firebase.MESSAGING_EVENT" />
    </intent-filter>
</service>
```

4. Ensure `POST_NOTIFICATIONS` permission is declared for Android 13+.
5. On app launch after loading `libnsh.so`, call `MorinoPushBridge.replayCachedToken()` and fetch `FirebaseMessaging.getInstance().getToken()` into `MorinoPushBridge.onFcmToken(...)` so initial tokens are delivered immediately even when `onNewToken` did not fire during this run.
6. Notification taps are forwarded automatically by `nsh-platform-android`'s `set_foreign_handler` using the flat `morino_backend_id` and `morino_notification_id` data extras emitted by `apps/morino-relay`.
