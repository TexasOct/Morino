package app.morino.mobile;

import com.google.firebase.messaging.FirebaseMessagingService;
import com.google.firebase.messaging.RemoteMessage;

/**
 * Minimal FCM service forwarding issued/rotated registration tokens to Rust.
 *
 * <p>Notification display and tap launch intents are handled by FCM and
 * {@code nsh-platform-android}'s foreign notification handler using the flat
 * {@code morino_backend_id} / {@code morino_notification_id} data extras.
 */
public final class MorinoFirebaseMessagingService extends FirebaseMessagingService {
    @Override
    public void onNewToken(String token) {
        MorinoPushBridge.onFcmToken(token);
    }

    @Override
    public void onMessageReceived(RemoteMessage message) {
        // Data-only silent messages require no local banner here; visible pushes
        // are displayed directly by FCM when the app is backgrounded.
    }
}
