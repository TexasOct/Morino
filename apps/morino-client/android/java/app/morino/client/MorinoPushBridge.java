package app.morino.client;

/**
 * JNI bridge forwarding FCM device registration tokens from Android Java code
 * into `apps/morino-client/src/platform/push.rs`.
 *
 * <p>If a token arrives before {@code libnsh.so} finishes loading, it is cached
 * in memory and can be replayed via {@link #replayCachedToken()} once the
 * native runtime is initialized.
 */
public final class MorinoPushBridge {
    private static volatile String latestToken;

    private MorinoPushBridge() {}

    public static native void nativeOnFcmToken(String token);

    public static void onFcmToken(String token) {
        if (token == null) {
            return;
        }
        String trimmed = token.trim();
        if (trimmed.isEmpty()) {
            return;
        }
        latestToken = trimmed;
        try {
            nativeOnFcmToken(trimmed);
        } catch (UnsatisfiedLinkError ignored) {
            // Native library has not been loaded yet; replayCachedToken() will deliver it.
        }
    }

    public static void replayCachedToken() {
        String cached = latestToken;
        if (cached != null && !cached.isEmpty()) {
            try {
                nativeOnFcmToken(cached);
            } catch (UnsatisfiedLinkError ignored) {
                // Retry after libnsh.so loads.
            }
        }
    }
}
