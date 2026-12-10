package com.apprewrite.npgo;

import android.app.PendingIntent;
import android.content.Intent;
import android.util.Log;
import android.webkit.CookieManager;

import java.io.File;
import java.io.FileInputStream;
import java.io.OutputStream;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * NativeActivity subclass that forwards SSO deep links to Rust.
 *
 * The activity keeps the default NativeActivity config (lib_name metadata,
 * configChanges) and only adds the callback hand-off. The SSO callback scheme
 * is owned by this port; the shipped app uses `sg.edu.np.npgo`.
 */
public class MainActivity extends android.app.NativeActivity {
    private static final String STARTUP_TAG = "AppRewriteStartup";
    private static final int PICK_SPLASH_GIF = 7001;
    private static final int PICK_MC = 7002;
    private static final int SAVE_MC = 7003;
    private static final int MC_MAX_BYTES = 2 * 1024 * 1024;
    private long mcPickTicket;
    private long mcSaveTicket;
    private byte[] mcSaveBytes;
    /** Mirrors the Rust-side cap so a mistaken pick cannot fill storage. */
    private static final long SPLASH_GIF_MAX_BYTES = 12L * 1024 * 1024;
    private static final String SPLASH_GIF_FILE = "splash.gif";
    // Device uptime at process creation, so Java timings line up with the
    // Rust AppRewriteStartup marks. No device or user data is read or logged.
    private static final long PROCESS_STARTED = android.os.Process.getStartElapsedRealtime();
    private static final AtomicBoolean COOKIE_PROBE_LOGGED = new AtomicBoolean();
    /** Last bar appearance requested by Rust; null until the first frame. */
    private static volatile Boolean lastDarkUi;
    private boolean resumedLogged;
    private boolean focusLogged;

    // A deep link can cold-start this activity, so onCreate() may call capture()
    // before NativeActivity has loaded the cdylib. Load it here, up front, so the
    // native callback below always resolves; NativeActivity reloading it is idempotent.
    static {
        Log.i(STARTUP_TAG, "MainActivity class load: +" + startupMillis() + " ms");
        System.loadLibrary("apprewrite_app");
        Log.i(STARTUP_TAG, "libapprewrite_app loaded: +" + startupMillis() + " ms");
    }

    private static long startupMillis() {
        return android.os.SystemClock.elapsedRealtime() - PROCESS_STARTED;
    }

    @Override
    public void onCreate(android.os.Bundle savedInstanceState) {
        Log.i(STARTUP_TAG, "onCreate begin: +" + startupMillis() + " ms");
        super.onCreate(savedInstanceState);
        Log.i(STARTUP_TAG, "super.onCreate done: +" + startupMillis() + " ms");
        registerPredictiveBack();
        watchWindowInsets();
        Boolean darkUi = lastDarkUi;
        if (darkUi != null) {
            // Rust caches the appearance it already sent, so a recreated
            // window restores the previous request itself.
            styleSystemBars(darkUi);
        }
        capture(getIntent());
        Log.i(STARTUP_TAG, "onCreate done: +" + startupMillis() + " ms");
    }

    /** First resumed window is the earliest point the launch window is live. */
    @Override
    public void onResume() {
        super.onResume();
        // Data refresh is app-wide: the Rust shell refreshes on resume even
        // when the QR scanner (a separate activity) was the last thing shown.
        nativeOnResumed();
        if (!resumedLogged) {
            resumedLogged = true;
            Log.i(STARTUP_TAG, "first onResume: +" + startupMillis() + " ms");
        }
    }

    /** First focus means the launch window can draw its background. */
    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && !focusLogged) {
            focusLogged = true;
            Log.i(STARTUP_TAG, "first window focus: +" + startupMillis() + " ms");
        }
    }

    /**
     * NativeActivity handles KEYCODE_BACK in its own native key loop before the
     * Activity's onBackPressed() is ever reached, so intercept the key at the
     * earliest Activity hook. Consume both DOWN and UP, notify Rust once on UP,
     * and never let NativeActivity see the key.
     */
    @Override
    public boolean dispatchKeyEvent(android.view.KeyEvent event) {
        if (event.getKeyCode() == android.view.KeyEvent.KEYCODE_BACK) {
            if (event.getAction() == android.view.KeyEvent.ACTION_UP && !event.isCanceled()) {
                nativeOnBackPressed();
            }
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    /**
     * Android 13+ predictive back delivers a callback instead of a key event.
     * Register it for edge-swipe/gesture back; legacy onBackPressed() remains
     * for older APIs and non-predictive paths.
     */
    @android.annotation.TargetApi(33)
    private void registerPredictiveBack() {
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            android.window.OnBackInvokedCallback callback =
                    new android.window.OnBackInvokedCallback() {
                        @Override
                        public void onBackInvoked() {
                            nativeOnBackPressed();
                        }
                    };
            getOnBackInvokedDispatcher()
                    .registerOnBackInvokedCallback(
                            android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
        }
    }

    /**
     * The native surface draws behind the status and navigation bars and Rust
     * pads its UI by the cached insets. An idle egui app paints no frame by
     * itself, so hand it the new insets and wake it whenever they change:
     * switching between gesture and 3-button navigation, rotation, or the
     * keyboard settling. The decor view's own inset handling still runs
     * unchanged.
     */
    private void watchWindowInsets() {
        android.view.View decor = getWindow().getDecorView();
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            nativeOnInsetsChanged();
            return view.onApplyWindowInsets(insets);
        });
    }

    /**
     * Match the bar icons to the egui palette. Called from Rust on a native
     * thread whenever the effective theme changes; the window is styled on the
     * UI thread.
     */
    public void applySystemBarAppearance(boolean darkUi) {
        lastDarkUi = darkUi;
        runOnUiThread(() -> styleSystemBars(darkUi));
    }

    /**
     * Put plain text on the Android clipboard. eframe does not bridge its own
     * copy command to Android, so the export and teacher-email Copy actions
     * come through here. Called from Rust on a native thread.
     */
    public void setTextToClipboard(String text) {
        runOnUiThread(() -> {
            try {
                android.content.ClipboardManager clipboard =
                        (android.content.ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                clipboard.setPrimaryClip(
                        android.content.ClipData.newPlainText("NPGo", text == null ? "" : text));
            } catch (RuntimeException error) {
                Log.w(STARTUP_TAG, "clipboard write skipped: " + error);
            }
        });
    }

    /**
     * Transparent bars over the app's own background, with dark icons on the
     * light palette and light icons on the dark one. The contrast scrim is
     * switched off because the app already paints its background under the
     * 3-button bar; the scrim would only tint it, and on the light palette the
     * default white buttons would otherwise vanish.
     */
    @SuppressWarnings("deprecation")
    private void styleSystemBars(boolean darkUi) {
        try {
            android.view.Window window = getWindow();
            window.setStatusBarColor(android.graphics.Color.TRANSPARENT);
            window.setNavigationBarColor(android.graphics.Color.TRANSPARENT);
            if (android.os.Build.VERSION.SDK_INT >= 29) {
                window.setStatusBarContrastEnforced(false);
                window.setNavigationBarContrastEnforced(false);
            }
            if (android.os.Build.VERSION.SDK_INT >= 30) {
                android.view.WindowInsetsController controller = window.getInsetsController();
                if (controller != null) {
                    int light = android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                            | android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                    controller.setSystemBarsAppearance(darkUi ? 0 : light, light);
                }
            } else {
                android.view.View decor = window.getDecorView();
                int light = android.view.View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
                        | android.view.View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
                int flags = decor.getSystemUiVisibility() & ~light;
                decor.setSystemUiVisibility(darkUi ? flags : flags | light);
            }
        } catch (RuntimeException err) {
            Log.w(STARTUP_TAG, "system bar styling skipped: " + err);
        }
    }

    /**
     * Automatic session refresh in a headless WebView, so the app screen stays
     * visible and running. Called from Rust on a native thread.
     */
    public void startBackgroundRefresh(String url, String renderMode) {
        BackgroundSsoRefresh.start(this, url, renderMode);
    }

    /** Stop a headless refresh without reporting it. Called from Rust. */
    public void cancelBackgroundRefresh() {
        runOnUiThread(BackgroundSsoRefresh::cancel);
    }

    @Override
    protected void onDestroy() {
        if (!isChangingConfigurations()) {
            BackgroundSsoRefresh.cancel();
        }
        super.onDestroy();
    }

    @Override
    public void onNewIntent(android.content.Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        capture(intent);
    }

    /**
     * The manifest keeps `uiMode` in-process, so a system light/dark switch
     * arrives here without recreating the activity. winit does not forward an
     * Android system theme, so Rust reads the configuration itself and must be
     * told when that cached answer is stale.
     */
    @Override
    public void onConfigurationChanged(android.content.res.Configuration configuration) {
        super.onConfigurationChanged(configuration);
        nativeOnConfigurationChanged();
    }

    /**
     * Back/gesture is owned by the Rust shell: close the top modal/popup,
     * otherwise go back a screen, otherwise stay on the root screen. Finishing
     * the activity here would drop the session instead.
     */
    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        nativeOnBackPressed();
    }

    /**
     * Open the system document picker for a replacement Attendance splash.
     * The file is copied into app-private storage, which Android keeps across
     * an APK update. Called from Rust on a native thread.
     */
    public void pickSplashGif() {
        runOnUiThread(() -> {
            android.content.Intent intent =
                    new android.content.Intent(android.content.Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(android.content.Intent.CATEGORY_OPENABLE);
            intent.setType("image/*");
            intent.putExtra(
                    android.content.Intent.EXTRA_MIME_TYPES,
                    new String[] {"image/gif", "image/png", "image/jpeg"});
            startActivityForResult(intent, PICK_SPLASH_GIF);
        });
    }

    /** Remove the custom splash and let the bundled animation show again. */
    public void resetSplashGif() {
        runOnUiThread(() -> {
            new java.io.File(getFilesDir(), SPLASH_GIF_FILE).delete();
            nativeOnSplashGifChanged();
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, android.content.Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == SAVE_MC) {
            long ticket = mcSaveTicket;
            byte[] bytes = mcSaveBytes;
            mcSaveTicket = 0;
            mcSaveBytes = null;
            if (ticket != 0) {
                android.net.Uri uri = data == null ? null : data.getData();
                if (resultCode != android.app.Activity.RESULT_OK || uri == null) {
                    nativeOnMcSaved(ticket, 0);
                } else {
                    new Thread(() -> writeMcFile(ticket, uri, bytes), "MC download").start();
                }
            }
            return;
        }
        if (requestCode == PICK_MC) {
            long ticket = mcPickTicket;
            mcPickTicket = 0;
            if (ticket != 0) {
                android.net.Uri uri = data == null ? null : data.getData();
                if (resultCode != android.app.Activity.RESULT_OK || uri == null) {
                    nativeOnMcPicked(ticket, 0, null, null);
                } else {
                    new Thread(() -> readMcFile(ticket, uri), "MC document picker").start();
                }
            }
            return;
        }
        if (requestCode != PICK_SPLASH_GIF) {
            return;
        }
        boolean copied = false;
        if (resultCode == android.app.Activity.RESULT_OK && data != null && data.getData() != null) {
            try (java.io.InputStream in = getContentResolver().openInputStream(data.getData())) {
                if (in != null) {
                    java.io.File destination = new java.io.File(getFilesDir(), SPLASH_GIF_FILE);
                    long total = 0;
                    try (java.io.FileOutputStream out =
                            new java.io.FileOutputStream(destination)) {
                        byte[] buffer = new byte[8192];
                        int read;
                        while ((read = in.read(buffer)) > 0) {
                            total += read;
                            if (total > SPLASH_GIF_MAX_BYTES) {
                                throw new java.io.IOException("splash file is too large");
                            }
                            out.write(buffer, 0, read);
                        }
                    }
                    copied = total > 0;
                }
            } catch (java.io.IOException | SecurityException error) {
                Log.w(STARTUP_TAG, "splash pick failed: " + error);
            }
        }
        // Signal either way so Rust reloads (or reports the pick failure).
        nativeOnSplashGifChanged();
        if (!copied) {
            Log.w(STARTUP_TAG, "splash pick produced no file");
        }
    }

    private void capture(android.content.Intent intent) {
        if (intent == null) {
            return;
        }
        android.net.Uri data = intent.getData();
        if (data == null) {
            return;
        }
        if ("com.apprewrite.npgo".equals(data.getScheme())) {
            nativeOnCallback(data.toString());
            consumeLink(intent);
        } else if (isAttendanceLink(data)) {
            // A QR code scanned by the system camera arrives as a VIEW intent.
            // Hand the raw link to Rust, which applies the same strict parser as
            // the in-app scanner before it reaches the attendance flow.
            nativeOnScannedLink(data.toString());
            consumeLink(intent);
        }
    }

    public void pickMcFile(long ticket) {
        runOnUiThread(() -> {
            if (mcPickTicket != 0) {
                nativeOnMcPicked(ticket, 3, null, null);
                return;
            }
            android.content.Intent intent = new android.content.Intent(android.content.Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(android.content.Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            intent.putExtra(android.content.Intent.EXTRA_MIME_TYPES,
                    new String[] {"image/jpeg", "application/pdf"});
            mcPickTicket = ticket;
            try {
                startActivityForResult(intent, PICK_MC);
            } catch (RuntimeException ignored) {
                mcPickTicket = 0;
                nativeOnMcPicked(ticket, 3, null, null);
            }
        });
    }

    /**
     * Hand downloaded attachment bytes to the Storage Access Framework save
     * dialog. The bytes stay in memory until Java copies them to the URI the
     * student chooses; cancellation is not an error.
     */
    public void saveMcFile(long ticket, String name, String mime, byte[] bytes) {
        runOnUiThread(() -> {
            if (mcSaveTicket != 0) {
                nativeOnMcSaved(ticket, 2);
                return;
            }
            String title = (name == null || name.isEmpty()) ? "medical-certificate" : name;
            String type = (mime == null || mime.isEmpty())
                    ? "application/octet-stream" : mime;
            android.content.Intent intent =
                    new android.content.Intent(android.content.Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(android.content.Intent.CATEGORY_OPENABLE);
            intent.setType(type);
            intent.putExtra(android.content.Intent.EXTRA_TITLE, title);
            mcSaveTicket = ticket;
            mcSaveBytes = bytes;
            try {
                startActivityForResult(intent, SAVE_MC);
            } catch (RuntimeException ignored) {
                mcSaveTicket = 0;
                mcSaveBytes = null;
                nativeOnMcSaved(ticket, 2);
            }
        });
    }

    // Write off the UI thread, then report the outcome. The bytes are cleared
    // as soon as the destination is known; no private copy remains.
    private void writeMcFile(long ticket, android.net.Uri uri, byte[] bytes) {
        boolean saved = false;
        if (bytes != null) {
            try (OutputStream out = getContentResolver().openOutputStream(uri, "w")) {
                if (out != null) {
                    out.write(bytes);
                    out.flush();
                    saved = true;
                }
            } catch (java.io.IOException | RuntimeException error) {
                Log.w(STARTUP_TAG, "MC save failed: " + error);
            }
        }
        nativeOnMcSaved(ticket, saved ? 1 : 2);
    }

    // Bounded read off the UI thread. No local copy or persisted URI grant.
    private void readMcFile(long ticket, android.net.Uri uri) {
        try {
            String column = android.provider.OpenableColumns.DISPLAY_NAME;
            String name;
            try (android.database.Cursor cursor = getContentResolver().query(
                    uri, new String[] {column}, null, null, null)) {
                if (cursor == null || !cursor.moveToFirst()) {
                    nativeOnMcPicked(ticket, 4, null, null);
                    return;
                }
                name = cursor.getString(cursor.getColumnIndexOrThrow(column));
            }
            try (java.io.InputStream in = getContentResolver().openInputStream(uri)) {
                if (in == null || name == null) {
                    nativeOnMcPicked(ticket, 4, null, null);
                    return;
                }
                java.io.ByteArrayOutputStream out = new java.io.ByteArrayOutputStream();
                byte[] buffer = new byte[8192];
                int read;
                while ((read = in.read(buffer)) != -1) {
                    if (out.size() + read > MC_MAX_BYTES) {
                        nativeOnMcPicked(ticket, 2, null, null);
                        return;
                    }
                    out.write(buffer, 0, read);
                }
                nativeOnMcPicked(ticket, 1, name, out.toByteArray());
            }
        } catch (java.io.IOException | RuntimeException ignored) {
            nativeOnMcPicked(ticket, 4, null, null);
        }
    }

    /**
     * Drop the data of a link Rust has already accepted, so recreating this
     * activity in-process (a configuration change) cannot submit it again.
     * Both onCreate and onNewIntent hand over the activity's own intent, so
     * clearing it — and the stored one, should they ever differ — updates what
     * the relaunched instance receives. Only an accepted link is cleared; an
     * unparsed or foreign link keeps its data.
     */
    private void consumeLink(android.content.Intent intent) {
        intent.setData(null);
        android.content.Intent stored = getIntent();
        if (stored != null && stored != intent) {
            stored.setData(null);
        }
    }

    /** The two attendance deep-link forms produced by the class QR. */
    private static boolean isAttendanceLink(android.net.Uri data) {
        String scheme = data.getScheme();
        String host = data.getHost();
        String path = data.getPath();
        if ("sg.edu.np.npgo".equals(scheme)) {
            return "NPGo".equals(host) && "/AttendanceRedirect_Login".equals(path);
        }
        return "https".equals(scheme)
                && "osapps.np.edu.sg".equals(host)
                && "/NPGo/AttendanceRedirect_Login".equals(path);
    }

    /**
     * In-app WebView return leg: the raw URI plus the cookies the WebView used
     * for its authenticated SAML session. Both are stored together in Rust.
     */
    public static void deliverCallback(String uri, String cookies) {
        nativeOnSsoCallback(uri, cookies == null ? "" : cookies);
    }

    /**
     * Authenticated NPGo web session: the cookie header after the WebView
     * completed "Login with email", plus the site URL for context and the
     * dashboard display name when it could be read. Stored in a slot distinct
     * from the callback-query path; the URL is never treated as an
     * authorization code and the name is display metadata only.
     */
    public static void deliverWebSession(String cookies, String url, String name) {
        nativeOnWebSession(
                cookies == null ? "" : cookies,
                url == null ? "" : url,
                name == null ? "" : name);
    }

    /**
     * Cookie names that identify the NPGo platform session. Only these are
     * removed by {@link #clearNpgoSessionCookies()}. Microsoft sign-in cookies
     * are handled separately: each saved account keeps its own snapshot, put
     * back by {@link #restoreIdentityCookies(String)} on a switch or refresh.
     */
    private static final String[] NPGO_AUTH_COOKIES = {
            "nr1Users", "nr2Users", "ASP.NET_SessionId", "Users.sid"
    };
    private static final String NPGO_ROOT = "https://osapps.np.edu.sg/";
    private static final String NPGO_SITE = "https://osapps.np.edu.sg/NPGo/";

    /** The NPGo cookie header currently held by the in-app WebView jar. */
    public static String storedNpgoCookies() {
        long probeStarted = android.os.SystemClock.elapsedRealtime();
        CookieManager jar = CookieManager.getInstance();
        String scoped = jar.getCookie(NPGO_SITE);
        String root = jar.getCookie(NPGO_ROOT);
        String header = mergeCookieHeaders(scoped, root);
        // Duration only; cookie names/values are never logged. One-shot so the
        // 500 ms warm-up probes do not repeat it.
        if (COOKIE_PROBE_LOGGED.compareAndSet(false, true)) {
            Log.i(STARTUP_TAG, "storedNpgoCookies probe: +" + startupMillis()
                    + " ms (took "
                    + (android.os.SystemClock.elapsedRealtime() - probeStarted) + " ms)");
        }
        return header;
    }

    /**
     * Merge the site-and-root cookie headers without repeating a name. The
     * site header already contains every root-path cookie that applies to
     * /NPGo/, so its entry wins and the root pass only adds a name the site
     * read omitted. Cookie values are never logged.
     */
    static String mergeCookieHeaders(String preferred, String extra) {
        StringBuilder header = new StringBuilder();
        java.util.Set<String> names = new java.util.HashSet<>();
        appendCookieHeader(header, names, preferred);
        appendCookieHeader(header, names, extra);
        return header.toString();
    }

    private static void appendCookieHeader(
            StringBuilder header, java.util.Set<String> names, String cookieHeader) {
        if (cookieHeader == null) {
            return;
        }
        for (String pair : cookieHeader.split(";")) {
            String entry = pair.trim();
            if (entry.isEmpty()) {
                continue;
            }
            int equals = entry.indexOf('=');
            String name = equals > 0 ? entry.substring(0, equals).trim() : entry;
            if (name.isEmpty() || !names.add(name)) {
                continue;
            }
            if (header.length() > 0) {
                header.append("; ");
            }
            header.append(entry);
        }
    }

    /**
     * Expire only the NPGo auth cookies. Several domain/path variants are sent
     * because Android's CookieManager keys cookies by both; every other cookie
     * (notably login.microsoftonline.com) is left intact. CookieManager commits
     * asynchronously, so success means every visible allowlisted cookie had its
     * deletion dispatched and the store flushed. A read-back immediately after
     * this call is best-effort only; the next read verifies the clean jar.
     */
    public static boolean clearNpgoSessionCookies() {
        CookieManager jar = CookieManager.getInstance();
        String[] urls = {NPGO_ROOT, NPGO_SITE};
        // A cookie deletion must still be a `name=value` pair: the empty value
        // plus Max-Age/Expires removes it. Without the "=", CookieManager
        // ignores the Set-Cookie as malformed.
        String[] deletions = {
                "=; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/",
                "=; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/NPGo",
                "=; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/NPGo/",
                "=; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/; Domain=osapps.np.edu.sg",
                "=; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/NPGo; Domain=osapps.np.edu.sg",
                "=; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/NPGo/; Domain=osapps.np.edu.sg"
        };
        boolean sawAuthCookie = false;
        boolean dispatched = false;
        for (String url : urls) {
            String cookies = jar.getCookie(url);
            if (cookies == null || cookies.trim().isEmpty()) {
                continue;
            }
            for (String pair : cookies.split(";")) {
                String name = pair.trim();
                int equals = name.indexOf('=');
                if (equals > 0) {
                    name = name.substring(0, equals).trim();
                }
                if (!isNpgoAuthCookie(name)) {
                    continue;
                }
                sawAuthCookie = true;
                for (String deletion : deletions) {
                    try {
                        jar.setCookie(url, name + deletion);
                        dispatched = true;
                    } catch (RuntimeException ignored) {
                        // A single rejected variant must not abandon the rest.
                    }
                }
            }
        }
        flushInBackground(jar);
        if (!sawAuthCookie) {
            return true;
        }
        // Two-phase completion: the read below is only an early confirmation.
        // A stale name here is expected while the commit is queued, so the
        // dispatch result decides success and a later read verifies it.
        return !hasNpgoAuthCookie(storedNpgoCookies()) || dispatched;
    }

    /**
     * Put a saved account's NPGo auth cookies back into the jar so a switch
     * reuses that session without a new Microsoft sign-in. Only allowlisted
     * names are written; everything else in the header is ignored. The server
     * still decides whether the session is valid. Values are never logged.
     */
    public static boolean restoreNpgoSessionCookies(String header) {
        if (header == null || header.trim().isEmpty()) {
            return false;
        }
        CookieManager jar = CookieManager.getInstance();
        boolean restored = false;
        for (String pair : header.split(";")) {
            String entry = pair.trim();
            int equals = entry.indexOf('=');
            if (equals <= 0) {
                continue;
            }
            String name = entry.substring(0, equals).trim();
            if (!isNpgoAuthCookie(name)) {
                continue;
            }
            try {
                // The path the server originally set is not known (the jar only
                // exposes name=value). Path=/ covers /NPGo/ and is one of the
                // variants clearNpgoSessionCookies() expires, so a restored
                // cookie is always removable.
                jar.setCookie(NPGO_ROOT, entry + "; Path=/; Secure; Max-Age=2592000");
                restored = true;
            } catch (RuntimeException ignored) {
                // Keep restoring the remaining names.
            }
        }
        flushInBackground(jar);
        return restored;
    }

    /**
     * Persist the jar off the calling thread: flush() does disk I/O and these
     * helpers are called from the native frame loop. In-memory reads already
     * see the changes, so nothing waits for it.
     */
    private static void flushInBackground(final CookieManager jar) {
        Thread flusher = new Thread(new Runnable() {
            @Override
            public void run() {
                try {
                    jar.flush();
                } catch (RuntimeException ignored) {
                    // Best effort; the jar also persists on its own schedule.
                }
            }
        }, "npgo-cookie-flush");
        flusher.setDaemon(true);
        flusher.start();
    }

    /**
     * Microsoft sign-in hosts whose cookies decide which account a silent
     * refresh signs in. Each saved account keeps its own snapshot of these.
     */
    private static final java.util.List<String> IDENTITY_URL_LIST = java.util.Arrays.asList(
            "https://login.microsoftonline.com/", "https://login.live.com/");
    private static final java.util.Set<String> IDENTITY_URLS =
            java.util.Collections.unmodifiableSet(
                    new java.util.LinkedHashSet<>(IDENTITY_URL_LIST));

    /**
     * Snapshot the Microsoft sign-in cookies as `url<TAB>header` lines. The
     * jar only exposes name=value pairs, so attributes are re-created on
     * restore. Values are never logged.
     */
    public static String exportIdentityCookies() {
        CookieManager jar = CookieManager.getInstance();
        StringBuilder snapshot = new StringBuilder();
        for (String url : IDENTITY_URLS) {
            String header = jar.getCookie(url);
            if (header == null || header.trim().isEmpty()) {
                continue;
            }
            snapshot.append(url).append('\t').append(header.trim()).append('\n');
        }
        return snapshot.toString();
    }

    /**
     * Replace the Microsoft sign-in cookies with a snapshot from
     * {@link #exportIdentityCookies()}. Existing cookies on those hosts are
     * expired first (host and domain variants), so an empty snapshot leaves
     * the identity provider asking who is signing in.
     */
    public static boolean restoreIdentityCookies(String snapshot) {
        CookieManager jar = CookieManager.getInstance();
        for (String url : IDENTITY_URLS) {
            expireAllCookies(jar, url);
        }
        // Early check only (deletions may still be committing): log the
        // NAMES of anything left so a missed domain/path variant shows up.
        for (String url : IDENTITY_URLS) {
            String left = cookieNames(jar.getCookie(url));
            if (!left.isEmpty()) {
                Log.w(STARTUP_TAG, "identity cookies still present on "
                        + android.net.Uri.parse(url).getHost() + ": " + left);
            }
        }
        boolean restored = false;
        if (snapshot != null) {
            for (String line : snapshot.split("\n")) {
                int tab = line.indexOf('\t');
                if (tab <= 0) {
                    continue;
                }
                String url = line.substring(0, tab).trim();
                if (!IDENTITY_URLS.contains(url)) {
                    continue;
                }
                for (String pair : line.substring(tab + 1).split(";")) {
                    String entry = pair.trim();
                    if (entry.indexOf('=') <= 0) {
                        continue;
                    }
                    try {
                        // Original attributes are not exposed by the jar.
                        // SameSite=None (which requires Secure) keeps them
                        // sent on the cross-site SSO redirects.
                        jar.setCookie(url, entry
                                + "; Path=/; Secure; SameSite=None; Max-Age=7776000");
                        restored = true;
                    } catch (RuntimeException ignored) {
                        // Keep restoring the remaining names.
                    }
                }
            }
        }
        flushInBackground(jar);
        return restored;
    }

    /** Expire every cookie visible at `url`, in host, domain and path variants. */
    private static void expireAllCookies(CookieManager jar, String url) {
        String host = android.net.Uri.parse(url).getHost();
        String parent = host.substring(host.indexOf('.') + 1);
        String current = jar.getCookie(url);
        if (current == null || current.trim().isEmpty()) {
            return;
        }
        for (String pair : current.split(";")) {
            String name = pair.trim();
            int equals = name.indexOf('=');
            if (equals > 0) {
                name = name.substring(0, equals).trim();
            }
            if (name.isEmpty()) {
                continue;
            }
            String base = name + "=; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT";
            String[] variants = {
                    base,
                    base + "; Domain=" + host,
                    base + "; Domain=." + host,
                    base + "; Domain=." + parent,
                    base + "; Path=/",
                    base + "; Path=/; Domain=" + host,
                    base + "; Path=/; Domain=." + host,
                    base + "; Path=/; Domain=." + parent
            };
            for (String variant : variants) {
                try {
                    jar.setCookie(url, variant);
                } catch (RuntimeException ignored) {
                    // A single rejected variant must not abandon the rest.
                }
            }
        }
    }

    /** Comma-separated cookie names of a header; values are dropped. */
    private static String cookieNames(String header) {
        if (header == null) {
            return "";
        }
        StringBuilder names = new StringBuilder();
        for (String pair : header.split(";")) {
            String entry = pair.trim();
            int equals = entry.indexOf('=');
            String name = equals > 0 ? entry.substring(0, equals).trim() : entry;
            if (name.isEmpty()) {
                continue;
            }
            if (names.length() > 0) {
                names.append(", ");
            }
            names.append(name);
        }
        return names.toString();
    }

    private static boolean hasNpgoAuthCookie(String header) {
        if (header == null || header.trim().isEmpty()) {
            return false;
        }
        for (String pair : header.split(";")) {
            String name = pair.trim();
            int equals = name.indexOf('=');
            if (equals > 0) {
                name = name.substring(0, equals).trim();
            }
            if (isNpgoAuthCookie(name)) {
                return true;
            }
        }
        return false;
    }

    private static boolean isNpgoAuthCookie(String name) {
        for (String allowed : NPGO_AUTH_COOKIES) {
            if (allowed.equalsIgnoreCase(name)) {
                return true;
            }
        }
        return false;
    }

    /** WebView closed without handing over a session (Back or close button). */
    public static void deliverSsoCancelled() {
        nativeOnSsoCancelled();
    }

    /**
     * Replace the IPL lesson alarms from Rust's JSON plan. Static on this
     * Activity because JNI must resolve the app class through a loader that can
     * see the package (FindClass on an attached native thread cannot).
     */
    public static void scheduleIplReminders(android.app.Activity activity, String payload) {
        IplNotificationScheduler.schedule(activity, payload);
    }

    /** Cancel every IPL lesson alarm (sign-out or a new live session). */
    public static void cancelIplReminders(android.app.Activity activity) {
        IplNotificationScheduler.cancelAll(activity);
    }

    /** Ask once for Android 13+ POST_NOTIFICATIONS. */
    public static void requestIplNotificationPermission(android.app.Activity activity) {
        IplNotificationScheduler.requestPermissionIfNeeded(activity);
    }

    /** Installed version code, or 0 when the package manager cannot answer. */
    public long appVersionCode() {
        try {
            android.content.pm.PackageInfo info =
                getPackageManager().getPackageInfo(getPackageName(), 0);
            if (android.os.Build.VERSION.SDK_INT >= 28) {
                return info.getLongVersionCode();
            }
            return info.versionCode;
        } catch (Exception err) {
            Log.w(STARTUP_TAG, "appVersionCode failed", err);
            return 0L;
        }
    }

    /**
     * Whether the user allows NPGo to install packages. PackageInstaller
     * sessions throw until this is enabled in the system settings.
     */
    public boolean canInstallPackages() {
        return getPackageManager().canRequestPackageInstalls();
    }

    public void openInstallPermissionSettings() {
        Intent intent =
            new Intent(android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES);
        intent.setData(android.net.Uri.parse("package:" + getPackageName()));
        startActivity(intent);
    }

    /**
     * Install a downloaded APK through PackageInstaller. Android keeps the
     * existing signing certificate: an APK signed by another key is rejected
     * before it can replace this app.
     */
    public void installUpdate(String path) throws Exception {
        File apk = new File(path);
        if (!apk.isFile() || apk.length() <= 0) {
            throw new IllegalArgumentException("missing update package");
        }
        android.content.pm.PackageInstaller installer =
            getPackageManager().getPackageInstaller();
        android.content.pm.PackageInstaller.SessionParams params =
            new android.content.pm.PackageInstaller.SessionParams(
                android.content.pm.PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setAppPackageName(getPackageName());
        int sessionId = installer.createSession(params);
        try (android.content.pm.PackageInstaller.Session session =
                 installer.openSession(sessionId)) {
            try (OutputStream out = session.openWrite("base.apk", 0, apk.length());
                 FileInputStream in = new FileInputStream(apk)) {
                byte[] buffer = new byte[64 * 1024];
                int read;
                while ((read = in.read(buffer)) > 0) {
                    out.write(buffer, 0, read);
                }
                out.flush();
                session.fsync(out);
            }
            Intent result = new Intent(this, InstallResultReceiver.class);
            result.setAction(InstallResultReceiver.ACTION_INSTALL_RESULT);
            result.putExtra(InstallResultReceiver.EXTRA_SESSION_ID, sessionId);
            int flags = PendingIntent.FLAG_UPDATE_CURRENT;
            if (android.os.Build.VERSION.SDK_INT >= 31) {
                flags |= PendingIntent.FLAG_MUTABLE;
            }
            PendingIntent pending =
                PendingIntent.getBroadcast(this, sessionId, result, flags);
            session.commit(pending.getIntentSender());
        } catch (Exception err) {
            Log.e(STARTUP_TAG, "installUpdate failed", err);
            installer.abandonSession(sessionId);
            throw err;
        }
    }

    /** Deep links stay on the original one-argument native entry point. */
    private static native void nativeOnCallback(String uri);

    /** Attendance QR link delivered by the system camera / browser. */
    private static native void nativeOnScannedLink(String uri);

    /** WebView callback with the authenticated cookie header. */
    private static native void nativeOnSsoCallback(String uri, String cookies);

    /** WebView web-session return leg (cookies + site URL + display name). */
    private static native void nativeOnWebSession(String cookies, String url, String name);

    /** WebView closed without a session hand-off. */
    private static native void nativeOnSsoCancelled();

    /** Android back/gesture; the Rust shell decides dismiss/back/stay. */
    private static native void nativeOnBackPressed();

    /** Activity resumed; the shell refreshes app-wide data. */
    private static native void nativeOnResumed();

    /** System configuration (including night mode) changed in-process. */
    private static native void nativeOnConfigurationChanged();

    /** Window insets (system bars, cutout or keyboard) changed. */
    private static native void nativeOnInsetsChanged();

    /** The custom Attendance splash was replaced or reset. */
    private static native void nativeOnSplashGifChanged();
    private static native void nativeOnMcPicked(long ticket, int status, String name, byte[] bytes);
    private static native void nativeOnMcSaved(long ticket, int status);
}
