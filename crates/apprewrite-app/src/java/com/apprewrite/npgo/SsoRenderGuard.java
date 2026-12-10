package com.apprewrite.npgo;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.pm.PackageInfo;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Rect;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.PixelCopy;
import android.view.View;
import android.view.Window;
import android.webkit.WebView;

/**
 * Device-local memory for the sign-in WebView's Auto rendering mode. Some
 * WebView 153+ builds on Android 16 hang their hardware renderer: the page
 * stays black and a touch blocks the main thread until an ANR. Auto tries the
 * default hardware path once per WebView build and device firmware, and caches
 * whether it painted. A probe that never finishes (process killed by an ANR)
 * leaves a sentinel that is read back as a failure on the next launch.
 */
final class SsoRenderGuard {
    static final String VERDICT_GOOD = "good";
    static final String VERDICT_BAD = "bad";

    private static final String TAG = "NPGoSSO";
    private static final String PREFS = "npgo_sso_render";
    private static final String KEY_VERDICT_FOR = "verdict_for";
    private static final String KEY_VERDICT = "verdict";
    private static final String KEY_PROBING_FOR = "probing_for";
    /** Sampled size for the black-frame check; PixelCopy scales into it. */
    private static final int SAMPLE_SIZE = 32;
    /** Channel ceiling for a "black" pixel and the share that counts as blank. */
    private static final int BLACK_CHANNEL_MAX = 10;
    private static final float BLACK_SHARE = 0.98f;
    private static final long WATCHDOG_PING_MS = 500;
    /** Main-thread stall that marks the hardware renderer as hung. */
    private static final long WATCHDOG_STALL_MS = 3_000;

    private final SharedPreferences prefs;
    private final String key;
    private volatile boolean watching;
    private volatile boolean stalled;

    SsoRenderGuard(Context context) {
        prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        key = environmentKey();
    }

    /**
     * Oppo / ColorOS devices can black-screen or hang the hardware WebView
     * renderer on the sign-in page even when initial pixels pass a probe.
     */
    static boolean isKnownBrokenHardwareDevice() {
        String manufacturer = Build.MANUFACTURER == null
                ? "" : Build.MANUFACTURER.toLowerCase(java.util.Locale.ROOT);
        String brand = Build.BRAND == null
                ? "" : Build.BRAND.toLowerCase(java.util.Locale.ROOT);
        return manufacturer.contains("oppo") || brand.contains("oppo");
    }

    /**
     * Cached verdict for this WebView build and firmware, or null when the
     * hardware path has not been tried yet. A leftover probe sentinel means the
     * last attempt never completed and is recorded as a failure.
     */
    String cachedVerdict() {
        if (isKnownBrokenHardwareDevice()) {
            return VERDICT_BAD;
        }
        if (key.equals(prefs.getString(KEY_PROBING_FOR, null))) {
            Log.i(TAG, "render probe did not finish last time; using software");
            record(false);
        }
        if (!key.equals(prefs.getString(KEY_VERDICT_FOR, null))) {
            return null;
        }
        return prefs.getString(KEY_VERDICT, null);
    }

    /** Synchronously persist the sentinel so an ANR kill still leaves it. */
    void beginProbe() {
        prefs.edit().putString(KEY_PROBING_FOR, key).commit();
    }

    void record(boolean good) {
        prefs.edit()
                .putString(KEY_VERDICT_FOR, key)
                .putString(KEY_VERDICT, good ? VERDICT_GOOD : VERDICT_BAD)
                .remove(KEY_PROBING_FOR)
                .commit();
    }

    /** Drop the sentinel without a verdict (the window closed mid-probe). */
    void abandonProbe() {
        prefs.edit().remove(KEY_PROBING_FOR).commit();
    }

    /**
     * Background watchdog: pings the main thread and records a failure if it
     * stops answering. It cannot unfreeze the current window, but it keeps the
     * next sign-in on software even if Android never kills the process.
     */
    void startWatchdog() {
        if (watching) {
            return;
        }
        watching = true;
        final Handler main = new Handler(Looper.getMainLooper());
        final long[] lastPong = {SystemClock.uptimeMillis()};
        Thread thread = new Thread(() -> {
            while (watching) {
                main.post(() -> lastPong[0] = SystemClock.uptimeMillis());
                try {
                    Thread.sleep(WATCHDOG_PING_MS);
                } catch (InterruptedException interrupted) {
                    return;
                }
                if (watching
                        && SystemClock.uptimeMillis() - lastPong[0] > WATCHDOG_STALL_MS) {
                    Log.i(TAG, "render watchdog: main thread stalled; recording software");
                    watching = false;
                    stalled = true;
                    record(false);
                    return;
                }
            }
        }, "NPGoSsoRenderWatchdog");
        thread.setDaemon(true);
        thread.start();
    }

    void stopWatchdog() {
        watching = false;
    }

    /** True once the watchdog has recorded a main-thread stall. */
    boolean stalled() {
        return stalled;
    }

    interface FrameResult {
        /** @param painted true, false, or null when the copy was inconclusive. */
        void onResult(Boolean painted);
    }

    /**
     * Copy the WebView's on-screen region from the window surface and decide
     * whether it painted anything other than black.
     */
    static void checkPainted(Window window, View view, FrameResult result) {
        int[] location = new int[2];
        view.getLocationInWindow(location);
        int width = view.getWidth();
        int height = view.getHeight();
        if (width <= 0 || height <= 0) {
            result.onResult(null);
            return;
        }
        Rect source = new Rect(location[0], location[1],
                location[0] + width, location[1] + height);
        Bitmap sample = Bitmap.createBitmap(SAMPLE_SIZE, SAMPLE_SIZE, Bitmap.Config.ARGB_8888);
        try {
            PixelCopy.request(window, source, sample, status -> {
                if (status != PixelCopy.SUCCESS) {
                    Log.i(TAG, "render probe copy status=" + status);
                    sample.recycle();
                    result.onResult(null);
                    return;
                }
                boolean painted = !mostlyBlack(sample);
                sample.recycle();
                result.onResult(painted);
            }, new Handler(Looper.getMainLooper()));
        } catch (IllegalArgumentException error) {
            sample.recycle();
            result.onResult(null);
        }
    }

    private static boolean mostlyBlack(Bitmap bitmap) {
        int total = bitmap.getWidth() * bitmap.getHeight();
        int[] pixels = new int[total];
        bitmap.getPixels(pixels, 0, bitmap.getWidth(), 0, 0,
                bitmap.getWidth(), bitmap.getHeight());
        int black = 0;
        for (int pixel : pixels) {
            if (Color.red(pixel) <= BLACK_CHANNEL_MAX
                    && Color.green(pixel) <= BLACK_CHANNEL_MAX
                    && Color.blue(pixel) <= BLACK_CHANNEL_MAX) {
                black++;
            }
        }
        return black >= total * BLACK_SHARE;
    }

    /** WebView provider version plus firmware, so either update re-probes. */
    private static String environmentKey() {
        String webView = "unknown";
        try {
            PackageInfo info = WebView.getCurrentWebViewPackage();
            if (info != null) {
                long code = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P
                        ? info.getLongVersionCode()
                        : info.versionCode;
                webView = info.packageName + ":" + code;
            }
        } catch (RuntimeException error) {
            // Keep "unknown": the firmware still scopes the verdict.
        }
        return webView + "|" + Build.FINGERPRINT;
    }
}
