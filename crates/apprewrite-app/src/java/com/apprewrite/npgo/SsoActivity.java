package com.apprewrite.npgo;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Insets;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.CookieManager;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * In-app Microsoft sign-in surface. The WebView loads the NPGo site root so
 * the user can complete "Login with email" (the same flow that works in
 * Chrome). Once the site returns under /NPGo/ with an `nr2Users` session
 * cookie, the cookie header is handed to Rust to be adopted as a native
 * session. The older authorize-URL/callback interception is kept for
 * compatibility, but no longer drives the primary sign-in. This activity
 * intercepts WebView callbacks before they can launch the original NPGo app;
 * it does not launch an external browser or Custom Tabs.
 */
public class SsoActivity extends Activity {
    private static final String EXTRA_AUTHORIZE_URL = "authorize_url";
    /** Set by the native auto-refresh path to click "Login with email" for the user. */
    private static final String EXTRA_AUTO_LOGIN = "auto_login";
    /** Hide the automatic refresh window and close it instead of waiting for input. */
    private static final String EXTRA_SILENT = "silent";
    /** Clear NPGo auth cookies after the WebView exists, before the site loads. */
    private static final String EXTRA_CLEAR_NPGO = "clear_npgo";
    /** Sign-in renderer: "auto" (default), "hardware" or "software". */
    private static final String EXTRA_RENDER_MODE = "render_mode";
    private static final String STATE_FORCE_SOFTWARE = "force_software";
    /** Settle after the first painted frame before the black-frame copy. */
    private static final long RENDER_PROBE_SETTLE_MS = 150;
    /** No painted frame this long after a page finish means the renderer hung. */
    private static final long RENDER_PROBE_TIMEOUT_MS = 3_000;
    /** Never keep the touch shield up longer than this, even on a slow load. */
    private static final long RENDER_PROBE_MAX_MS = 15_000;
    /** Live-verified site root; "Login with email" -> Microsoft -> dashboard. */
    static final String SITE_URL = "https://osapps.np.edu.sg/NPGo/";
    private static final String SITE_HOST = "osapps.np.edu.sg";
    /** External deep-link scheme owned by this port (manifest intent filter). */
    private static final String CALLBACK_PREFIX = "com.apprewrite.npgo://";
    /** Registered SSO callback scheme; the server appends the login code here. */
    private static final String ORIGINAL_CALLBACK_PREFIX = "sg.edu.np.npgo://";
    /**
     * Read the greeting and login-prompt state on the page. Only the name
     * following "Hello," and a boolean login flag are returned; the page text
     * is never logged or sent to Rust.
     */
    static final String NAME_SCRIPT =
            "(function(){"
            + "var t=document.body&&document.body.innerText?document.body.innerText:'';"
            + "var m=t.match(/Hello,\\s*([^\\n\\r]+)/i);"
            + "var n=m?m[1].trim():'';"
            + "var login=t.toLowerCase().indexOf('login with email')>=0;"
            + "return JSON.stringify({name:n,login:login});"
            + "})()";
    /** Clicks the first "Login with email" control; returns 'clicked' or 'waiting'. */
    static final String AUTO_CLICK_SCRIPT =
            "(function(){"
            + "var t='login with email';"
            + "var e=document.querySelectorAll('button,a,input[type=submit],[role=button]');"
            + "for(var i=0;i<e.length;i++){var x=e[i];"
            + "var s=((x.innerText||'')+' '+(x.value||'')+' '+(x.textContent||'')).toLowerCase();"
            + "if(s.indexOf(t)>=0){x.click();return 'clicked';}}"
            + "return 'waiting';})()";
    /** Bounded page-finish probes; several hundred ms apart while React renders. */
    static final int AUTH_PROBE_ATTEMPTS = 8;
    static final long AUTH_PROBE_DELAY_MS = 500;
    /**
     * Short settle before adopting on the session cookie alone. The jar is
     * cleared before load, so an `nr2Users` seen here is fresh; the greeting
     * merely supplies a name and may render later (or not at all) in WebView.
     */
    static final int AUTH_PROBE_SETTLE_ATTEMPTS = 2;
    /** Bounded WebView-side cookie-clear verification before loading the site. */
    private static final int CLEAR_ATTEMPTS = 3;
    private static final long CLEAR_DELAY_MS = 100;
    /** A silent refresh must never strand an invisible activity over the app. */
    static final long SILENT_TIMEOUT_MS = 30_000;

    private WebView webView;
    private TextView errorView;
    /** A completion path has claimed the hand-off; further probes are moot. */
    private boolean delivered;
    /** A native terminal result (session or cancellation) has been reported. */
    private boolean completed;
    /** Guards against a second finish() from page finish, button or Back. */
    private boolean finishing;
    /** Set before teardown so no queued callback can call native again. */
    private boolean destroyed;
    private boolean autoLogin;
    private boolean silent;
    private boolean clearNpgo;
    private String renderMode;
    private SsoRenderGuard renderGuard;
    /** True while Auto is testing the hardware path behind the touch shield. */
    private boolean renderProbing;
    private boolean renderProbeScheduled;
    private boolean forceSoftware;
    private boolean recreating;
    private View renderShield;
    private int autoClicks;
    /** Cancels callbacks from an earlier page when navigation starts again. */
    private int probeGeneration;
    private int probeAttempt;
    private int clearAttempt;
    /** Owns delayed work so onDestroy can cancel every pending probe at once. */
    private final Handler ui = new Handler(Looper.getMainLooper());

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        autoLogin = getIntent() != null
                && getIntent().getBooleanExtra(EXTRA_AUTO_LOGIN, false);
        silent = getIntent() != null
                && getIntent().getBooleanExtra(EXTRA_SILENT, false);
        clearNpgo = getIntent() != null
                && getIntent().getBooleanExtra(EXTRA_CLEAR_NPGO, false);
        String requestedMode = getIntent() == null
                ? null : getIntent().getStringExtra(EXTRA_RENDER_MODE);
        renderMode = "hardware".equals(requestedMode) || "software".equals(requestedMode)
                ? requestedMode : "auto";
        forceSoftware = savedInstanceState != null
                && savedInstanceState.getBoolean(STATE_FORCE_SOFTWARE, false);
        if (silent) {
            setTheme(android.R.style.Theme_Translucent_NoTitleBar);
        }
        super.onCreate(savedInstanceState);
        if (silent) {
            getWindow().setBackgroundDrawable(
                    new android.graphics.drawable.ColorDrawable(Color.TRANSPARENT));
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                    | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL);
            getWindow().clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND);
            getWindow().setDimAmount(0f);
            overridePendingTransition(0, 0);
        }

        // Cookies are deliberately NOT cleared here: the Microsoft session and
        // the NPGo session must survive across attempts, exactly as in Chrome.
        // Only explicit session import may use its own paths.
        CookieManager jar = CookieManager.getInstance();

        int pad = dp(12);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(silent ? Color.TRANSPARENT : Color.WHITE);
        root.setLayoutParams(new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setBackgroundColor(Color.rgb(0xEE, 0xEE, 0xEE));
        header.setPadding(pad, pad, pad, pad);

        TextView title = new TextView(this);
        title.setText("Microsoft sign-in");
        title.setTextColor(Color.BLACK);
        title.setTextSize(16f);
        header.addView(title, new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));

        // Manual fallback: send the current cookies even if page-finish
        // detection missed the return leg.
        Button finish = new Button(this);
        finish.setText("Finish sign-in");
        finish.setTextSize(13f);
        finish.setOnClickListener(v -> sendWebSession("manual button"));
        header.addView(finish, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        Button close = new Button(this);
        close.setText("✕");
        close.setTextSize(16f);
        close.setOnClickListener(v -> finishWithoutAnimation());
        header.addView(close, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        if (!silent) {
            root.addView(header, new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
        }

        boolean useHardware = chooseHardware();
        if (useHardware && !silent) {
            // SsoActivity disables hardware acceleration in the manifest so
            // software mode runs without HardwareRenderer; opt in at the window
            // level only when hardware rendering is actually selected.
            getWindow().setFlags(
                    WindowManager.LayoutParams.FLAG_HARDWARE_ACCELERATED,
                    WindowManager.LayoutParams.FLAG_HARDWARE_ACCELERATED);
        }
        webView = new WebView(this);
        // WebView 153+ can hang its hardware renderer on Android 16 (notably
        // ColorOS): the page DOM loads, but the view stays black and a touch
        // blocks the main thread in HardwareRenderer.nSyncAndDrawFrame until
        // Android raises an ANR. Auto tries the default hardware path once per
        // WebView build behind a touch shield and falls back to software.
        webView.setLayerType(useHardware
                ? View.LAYER_TYPE_NONE
                : View.LAYER_TYPE_SOFTWARE, null);
        if (silent) {
            webView.setAlpha(0f);
            webView.setFocusable(false);
            webView.setFocusableInTouchMode(false);
            webView.clearFocus();
        }
        WebSettings settings = webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setUseWideViewPort(true);
        settings.setLoadWithOverviewMode(true);
        settings.setBuiltInZoomControls(false);
        settings.setDisplayZoomControls(false);
        settings.setUserAgentString("Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Mobile Safari/537.36");
        jar.setAcceptCookie(true);
        jar.setAcceptThirdPartyCookies(webView, true);
        // Diagnosis only: which cookies are present at load time. Names only,
        // never values (these are authenticated session cookies).
        Log.i("NPGoSSO", "existing=" + cookieNames(jar.getCookie(SITE_URL)));
        webView.setWebViewClient(new SsoWebViewClient());
        android.widget.FrameLayout webFrame = new android.widget.FrameLayout(this);
        webFrame.addView(webView, new android.widget.FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        if (renderProbing) {
            // Transparent, so it never alters the copied frame, but it swallows
            // touches: a touch is what turns the black frame into an ANR.
            renderShield = new View(this);
            renderShield.setClickable(true);
            renderShield.setOnTouchListener((v, event) -> true);
            webFrame.addView(renderShield, new android.widget.FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        }
        root.addView(webFrame, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));

        errorView = new TextView(this);
        errorView.setTextColor(Color.rgb(0xB0, 0x00, 0x00));
        errorView.setPadding(pad, pad, pad, pad);
        errorView.setVisibility(View.GONE);
        root.addView(errorView, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        setContentView(root);
        if (!silent) {
            // The decor view exists only after setContentView; asking the
            // window for its insets controller earlier throws on Android 16.
            applySystemBarInsets(root);
            root.requestApplyInsets();
        }
        if (silent) {
            ui.postDelayed(() -> {
                if (!delivered && !destroyed) {
                    Log.i("NPGoSSO", "silent refresh timed out; closing");
                    finishWithoutAnimation();
                }
            }, SILENT_TIMEOUT_MS);
        }

        String url = getIntent() == null ? null : getIntent().getStringExtra(EXTRA_AUTHORIZE_URL);
        // Primary path: always open the site root so "Login with email" works
        // exactly as it does in Chrome. An explicit web URL (legacy authorize
        // URL) is still honoured for the compatibility callback path.
        String initial = isWebUrl(url) ? url : SITE_URL;
        Log.i("NPGoSSO", "initial=" + initial + " clearNpgo=" + clearNpgo
                + " renderMode=" + renderMode
                + " render=" + (renderProbing ? "hardware-probe"
                        : webView.getLayerType() == View.LAYER_TYPE_SOFTWARE
                                ? "software" : "hardware"));
        if (renderProbing) {
            renderGuard.beginProbe();
            renderGuard.startWatchdog();
            ui.postDelayed(() -> {
                if (renderProbing && !destroyed) {
                    // Slow load: stay safe for this window but do not cache a
                    // verdict the device never had a chance to earn.
                    Log.i("NPGoSSO", "render probe inconclusive (slow load); using software");
                    endRenderProbe(null);
                }
            }, RENDER_PROBE_MAX_MS);
        }
        if (clearNpgo) {
            // Clearing before this activity existed did not reliably affect the
            // jar the new WebView reads. The WebView is now constructed, so the
            // deletion is applied here and verified (names only) before load.
            clearNpgoThenLoad(initial);
        } else {
            webView.loadUrl(initial);
        }
    }

    /**
     * Dispatch the NPGo-only cookie clear from the activity (the authoritative
     * point: the WebView now exists), flush, then verify names before loading.
     * Bounded retries tolerate CookieManager's asynchronous commit without
     * blocking the UI thread; the site loads with whatever remains after them.
     */
    private void clearNpgoThenLoad(String url) {
        if (destroyed || webView == null) {
            return;
        }
        clearAttempt++;
        boolean dispatched = MainActivity.clearNpgoSessionCookies();
        CookieManager.getInstance().flush();
        String after = MainActivity.storedNpgoCookies();
        boolean stale = after.contains("nr1Users") || after.contains("nr2Users");
        Log.i("NPGoSSO", "clearNpgo attempt=" + clearAttempt
                + " dispatched=" + dispatched
                + " cookies=" + cookieNames(after));
        if (stale && clearAttempt < CLEAR_ATTEMPTS) {
            ui.postDelayed(() -> clearNpgoThenLoad(url), CLEAR_DELAY_MS);
            return;
        }
        webView.loadUrl(url);
    }

    /**
     * Pick the renderer for this window. Explicit modes are honoured; Auto
     * reuses the cached verdict for this WebView build, and otherwise probes
     * the default hardware path. A silent window is invisible (alpha 0) and
     * cannot be checked, so an unprobed device stays on software there.
     */
    private boolean chooseHardware() {
        if (forceSoftware || "software".equals(renderMode)) {
            return false;
        }
        if ("hardware".equals(renderMode)) {
            return true;
        }
        renderGuard = new SsoRenderGuard(this);
        String verdict = renderGuard.cachedVerdict();
        if (SsoRenderGuard.VERDICT_GOOD.equals(verdict)) {
            return true;
        }
        if (SsoRenderGuard.VERDICT_BAD.equals(verdict) || silent) {
            return false;
        }
        renderProbing = true;
        return true;
    }

    /**
     * After the first page finish, wait for the WebView to commit a frame, then
     * copy it. No frame within the timeout, or an all-black frame, means the
     * hardware renderer is hung and the window switches to software.
     */
    private void scheduleRenderProbe() {
        if (destroyed || !renderProbing || renderProbeScheduled || webView == null) {
            return;
        }
        renderProbeScheduled = true;
        final boolean[] answered = {false};
        ui.postDelayed(() -> {
            if (renderProbing && !answered[0] && !destroyed) {
                Log.i("NPGoSSO", "render probe: no frame committed; using software");
                endRenderProbe(false);
            }
        }, RENDER_PROBE_TIMEOUT_MS);
        webView.postVisualStateCallback(0, new WebView.VisualStateCallback() {
            @Override
            public void onComplete(long requestId) {
                answered[0] = true;
                if (destroyed || !renderProbing || webView == null) {
                    return;
                }
                ui.postDelayed(() -> {
                    if (destroyed || !renderProbing || webView == null) {
                        return;
                    }
                    SsoRenderGuard.checkPainted(getWindow(), webView, painted -> {
                        Log.i("NPGoSSO", "render probe painted=" + painted);
                        endRenderProbe(painted);
                    });
                }, RENDER_PROBE_SETTLE_MS);
            }
        });
    }

    /**
     * Finish an Auto probe. {@code painted} is true (keep hardware and cache
     * it), false (cache software) or null (software for this window only).
     */
    private void endRenderProbe(Boolean painted) {
        if (destroyed || !renderProbing) {
            return;
        }
        renderProbing = false;
        renderGuard.stopWatchdog();
        boolean good = Boolean.TRUE.equals(painted) && !renderGuard.stalled();
        if (good) {
            renderGuard.record(true);
        } else {
            if (painted == null && !renderGuard.stalled()) {
                renderGuard.abandonProbe();
            } else {
                renderGuard.record(false);
            }
            Log.i("NPGoSSO", "render probe result=software (recreating window)");
            forceSoftware = true;
            recreating = true;
            recreate();
            return;
        }
        Log.i("NPGoSSO", "render probe result=hardware");
        if (renderShield != null) {
            ViewGroup parent = (ViewGroup) renderShield.getParent();
            if (parent != null) {
                parent.removeView(renderShield);
            }
            renderShield = null;
        }
    }

    /**
     * Keep the custom header below the status bar on Android 15+ edge-to-edge
     * windows. The activity uses a no-action-bar theme, so the framework no
     * longer reserves that space for us. The page still fills the remaining
     * viewport; only the bar areas are excluded.
     */
    private void applySystemBarInsets(View root) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            root.setOnApplyWindowInsetsListener((view, insets) -> {
                Insets bars = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                return insets;
            });
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                int light = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                controller.setSystemBarsAppearance(light, light);
            }
        } else {
            getWindow().setStatusBarColor(Color.WHITE);
            getWindow().setNavigationBarColor(Color.WHITE);
            root.setOnApplyWindowInsetsListener((view, insets) -> {
                view.setPadding(insets.getSystemWindowInsetLeft(),
                        insets.getSystemWindowInsetTop(),
                        insets.getSystemWindowInsetRight(),
                        insets.getSystemWindowInsetBottom());
                return insets;
            });
            root.setSystemUiVisibility(View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
                    | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR);
        }
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    static boolean isWebUrl(String url) {
        return url != null && (url.startsWith("https://") || url.startsWith("http://"));
    }

    private static boolean isCallback(String url) {
        return url != null
                && (url.startsWith(CALLBACK_PREFIX) || url.startsWith(ORIGINAL_CALLBACK_PREFIX));
    }

    /** True when the WebView must not load the URL itself. */
    private boolean intercept(String url) {
        if (isCallback(url)) {
            deliver(url);
            finishWithoutAnimation();
            return true;
        }
        // Nothing but http(s) may load here: no external apps, no odd schemes.
        return !isWebUrl(url);
    }

    /**
     * Hand the callback to Rust with the cookies the WebView accumulated. The
     * SAML leg authenticates through this cookie jar, so the reqwest client
     * cannot see those cookies without an explicit hand-off (Cordova's WebView
     * and XHR shared one jar).
     */
    private void deliver(String url) {
        if (delivered || destroyed) {
            return;
        }
        delivered = true;
        Log.i("NPGoSSO", "callback_full=" + url);
        // This summary omits query values; the full URL logged above does not.
        Log.i("NPGoSSO", "callback=" + callbackShape(url));
        MainActivity.deliverCallback(url, webViewCookies());
        completed = true;
    }

    /** Scheme://authority plus a query-presence flag, with values redacted. */
    private static String callbackShape(String url) {
        try {
            android.net.Uri uri = android.net.Uri.parse(url);
            String query = uri.getQuery();
            return uri.getScheme() + "://" + uri.getAuthority()
                    + " hasQuery=" + (query != null && !query.isEmpty());
        } catch (RuntimeException error) {
            return "(unparseable callback) hasQuery=" + (url.contains("?") || url.contains("#"));
        }
    }

    /** Bracketed cookie names from a Cookie header, with all values removed. */
    static String cookieNames(String header) {
        if (header == null || header.trim().isEmpty()) {
            return "[]";
        }
        StringBuilder names = new StringBuilder();
        for (String pair : header.split(";")) {
            String name = pair.trim();
            int equals = name.indexOf('=');
            if (equals > 0) {
                name = name.substring(0, equals).trim();
            }
            if (!name.isEmpty()) {
                if (names.length() > 0) {
                    names.append(", ");
                }
                names.append(name);
            }
        }
        return names.length() == 0 ? "[]" : "[" + names + "]";
    }

    /** One cookie-jar reader for both activities; no cookie values are logged. */
    private static String webViewCookies() {
        return MainActivity.storedNpgoCookies();
    }

    /** True for the live NPGo site under /NPGo/ (the post-login dashboard). */
    static boolean isNpgoSite(String url) {
        if (url == null) {
            return false;
        }
        try {
            android.net.Uri uri = android.net.Uri.parse(url);
            if (!"https".equalsIgnoreCase(uri.getScheme())
                    || !SITE_HOST.equalsIgnoreCase(uri.getHost())) {
                return false;
            }
            String path = uri.getPath();
            return path != null && (path.equals("/NPGo") || path.startsWith("/NPGo/"));
        } catch (RuntimeException error) {
            return false;
        }
    }

    /**
     * The NPGo login URL is an authoritative unauthenticated signal even when
     * the SPA has not rendered "Login with email" yet. Any /NPGo/*Login* path
     * is treated the same way, case-insensitively.
     */
    static boolean isNpgoLoginUrl(String url) {
        if (url == null) {
            return false;
        }
        try {
            android.net.Uri uri = android.net.Uri.parse(url);
            if (!"https".equalsIgnoreCase(uri.getScheme())
                    || !SITE_HOST.equalsIgnoreCase(uri.getHost())) {
                return false;
            }
            String path = uri.getPath();
            if (path == null) {
                return false;
            }
            String lower = path.toLowerCase(java.util.Locale.ROOT);
            return lower.startsWith("/npgo/") && lower.contains("login");
        } catch (RuntimeException error) {
            return false;
        }
    }

    /**
     * Primary completion: after each page finish, when the WebView is back on
     * the NPGo site under /NPGo/ with an `nr2Users` cookie, verify the page is
     * actually the authenticated dashboard before handing anything to Rust.
     * A stale cookie on a page that still offers "Login with email" must keep
     * the WebView open so the user (or the refresh auto-click) can sign in.
     */
    private void tryAdoptWebSession(String url) {
        if (destroyed || delivered || !isNpgoSite(url)) {
            return;
        }
        String cookies = webViewCookies();
        boolean hasSessionCookie = cookies.contains("nr2Users");
        if (isNpgoLoginUrl(url)) {
            Log.i("NPGoSSO", "webSession loginUrl=true cookies=" + cookieNames(cookies));
            // Keep the window open. The refresh auto-click may re-authenticate;
            // manual mode waits for the user. The optional onPageFinished click
            // below still handles the no-cookie variant without duplicating it.
            if (autoLogin && hasSessionCookie && !delivered) {
                autoClickLogin();
            }
            return;
        }
        if (!hasSessionCookie) {
            Log.i("NPGoSSO", "webSession waiting cookies=" + cookieNames(cookies));
            return;
        }
        final int generation = ++probeGeneration;
        probeAttempt = 0;
        probeAuthentication(generation);
    }

    /**
     * Bounded greeting/login-prompt probe. The login URL and "Login with
     * email" prompt are hard gates: neither page is ever adopted. Otherwise a
     * fresh `nr2Users` cookie (the jar is cleared before load) is sufficient
     * after a short settle, with the greeting used only as the display name.
     * The budget still allows a late greeting to supply that name.
     */
    private void probeAuthentication(final int generation) {
        if (destroyed || delivered || generation != probeGeneration || webView == null) {
            return;
        }
        probeAttempt++;
        final int attempt = probeAttempt;
        try {
            webView.evaluateJavascript(NAME_SCRIPT, value -> {
                if (destroyed || delivered || generation != probeGeneration || webView == null) {
                    return;
                }
                AuthProbe probe = parseAuthProbe(value);
                String currentUrl = webView == null ? null : webView.getUrl();
                boolean urlIsLogin = isNpgoLoginUrl(currentUrl);
                String cookies = webViewCookies();
                boolean hasSessionCookie = cookies.contains("nr2Users");
                boolean hasGreeting = probe.name != null;
                Log.i("NPGoSSO", "webSession probe attempt=" + attempt
                        + " urlIsLogin=" + urlIsLogin
                        + " hasGreeting=" + hasGreeting
                        + " hasLoginPrompt=" + probe.loginPrompt
                        + " cookies=" + cookieNames(cookies));
                if (urlIsLogin) {
                    // Authoritative unauthenticated page: never adopt here.
                    if (autoLogin && !delivered) {
                        autoClickLogin();
                    }
                    return;
                }
                if (probe.loginPrompt) {
                    // Not authenticated. Keep the window open; auto-refresh
                    // reuses the existing click loop, manual mode waits for tap.
                    if (autoLogin && !delivered) {
                        autoClickLogin();
                    }
                    return;
                }
                if (hasSessionCookie && hasGreeting) {
                    adoptProbedName("page finish", probe.name,
                            urlIsLogin, true, false);
                    return;
                }
                if (hasSessionCookie && attempt >= AUTH_PROBE_SETTLE_ATTEMPTS) {
                    // Fresh session without a rendered greeting: adopt with
                    // the Rust fallback name instead of waiting out the budget.
                    adoptProbedName("session cookie", null,
                            urlIsLogin, false, false);
                    return;
                }
                if (attempt >= AUTH_PROBE_ATTEMPTS) {
                    // No fresh cookie (or no greeting at all): not
                    // demonstrably the authenticated dashboard. Manual mode
                    // keeps its fallback button; silent mode must close.
                    Log.i("NPGoSSO", "webSession probe exhausted; not adopting");
                    if (silent) {
                        finishWithoutAnimation();
                    }
                    return;
                }
                if (webView != null && !delivered && !destroyed) {
                    ui.postDelayed(() -> probeAuthentication(generation),
                            AUTH_PROBE_DELAY_MS);
                }
            });
        } catch (RuntimeException error) {
            // Keep the WebView open for the manual "Finish sign-in" button.
            Log.i("NPGoSSO", "webSession probe unavailable");
        }
    }

    /** Dashboard greeting and login-prompt flags parsed from NAME_SCRIPT. */
    static final class AuthProbe {
        final String name;
        final boolean loginPrompt;

        AuthProbe(String name, boolean loginPrompt) {
            this.name = name;
            this.loginPrompt = loginPrompt;
        }
    }

    static AuthProbe parseAuthProbe(String jsResult) {
        String payload = decodeJavascriptValue(jsResult);
        if (payload == null) {
            return new AuthProbe(null, false);
        }
        try {
            org.json.JSONObject object = new org.json.JSONObject(payload);
            return new AuthProbe(displayedName(object),
                    object.optBoolean("login", false));
        } catch (org.json.JSONException error) {
            return new AuthProbe(null, false);
        }
    }

    /**
     * Adopt from a probe result. The adoption log states the gates as
     * booleans and lists cookie names only, never values.
     */
    private void adoptProbedName(String trigger, String name,
            boolean urlIsLogin, boolean hasGreeting, boolean hasLoginPrompt) {
        if (destroyed || delivered) {
            return;
        }
        delivered = true;
        String cookies = webViewCookies();
        String url = webView == null ? null : webView.getUrl();
        String safeUrl = url == null ? "" : url;
        Log.i("NPGoSSO", "webSession adopt trigger=" + trigger
                + " urlIsLogin=" + urlIsLogin
                + " hasGreeting=" + hasGreeting
                + " hasLoginPrompt=" + hasLoginPrompt
                + " cookies=" + cookieNames(cookies));
        handoff(cookies, safeUrl, name);
    }

    /**
     * Read the dashboard greeting for the manual "Finish sign-in" button.
     * The JS probe is asynchronous so the WebView stays on the main thread;
     * the delivery (and close) happens in its callback. Only a nameFound flag
     * is logged: neither the page text nor the name nor cookie values are.
     */
    private void sendWebSession(String trigger) {
        if (destroyed || delivered) {
            return;
        }
        delivered = true;
        String cookies = webViewCookies();
        String url = webView == null ? null : webView.getUrl();
        String safeUrl = url == null ? "" : url;
        Log.i("NPGoSSO", "webSession trigger=" + trigger
                + " cookies=" + cookieNames(cookies)
                + " url=" + safeUrl);
        if (webView == null) {
            handoff(cookies, safeUrl, null);
            return;
        }
        try {
            webView.evaluateJavascript(NAME_SCRIPT, value -> {
                if (destroyed) {
                    return;
                }
                String name = displayedName(value);
                Log.i("NPGoSSO", "webSession nameFound=" + (name != null));
                handoff(cookies, safeUrl, name);
            });
        } catch (RuntimeException error) {
            // A destroyed WebView must not strand the user: deliver with no name
            // so Rust applies its clean fallback, and still close.
            handoff(cookies, safeUrl, null);
        }
    }

    /**
     * Decode a value delivered by {@code evaluateJavascript}. A JS string
     * arrives JSON-quoted and escaped (for example a script returning
     * {@code 'clicked'} delivers {@code "\"clicked\""}), so one JSON layer is
     * removed; non-string values are returned unchanged. Callers must not log
     * the decoded text without their own filtering.
     */
    static String decodeJavascriptValue(String jsResult) {
        if (jsResult == null) {
            return null;
        }
        String trimmed = jsResult.trim();
        if (trimmed.isEmpty()) {
            return null;
        }
        try {
            Object value = new org.json.JSONTokener(trimmed).nextValue();
            if (value instanceof String) {
                return (String) value;
            }
        } catch (org.json.JSONException error) {
            // Not JSON after all; treat it as the raw script result below.
        }
        return trimmed;
    }

    /** True when AUTO_CLICK_SCRIPT reported that it pressed the login control. */
    static boolean autoClickSucceeded(String jsResult) {
        return "clicked".equals(decodeJavascriptValue(jsResult));
    }

    /** Accept only a short, plain display name from the JS result. */
    static String displayedName(String jsResult) {
        String payload = decodeJavascriptValue(jsResult);
        if (payload == null) {
            return null;
        }
        try {
            return displayedName(new org.json.JSONObject(payload));
        } catch (org.json.JSONException error) {
            return null;
        }
    }

    private static String displayedName(org.json.JSONObject object) {
        String name = object.optString("name", "").trim();
        if (name.isEmpty() || name.length() > 80 || name.startsWith("<")
                || name.indexOf('\n') >= 0 || name.indexOf('\r') >= 0) {
            return null;
        }
        return name;
    }

    /**
     * Hand cookies, URL and optional name to Rust, then close immediately.
     * The JNI call is synchronous: nativeOnWebSession stores the header in the
     * process-wide WEB_SESSION slot before it returns, so finish() cannot race
     * the delivery. MainActivity resumes and its eframe loop consumes the slot,
     * adopts the session and issues the Home requests. Closing here is required
     * because eframe is paused while this activity is on top.
     */
    private void handoff(String cookies, String url, String name) {
        if (destroyed || completed) {
            return;
        }
        // Both completion paths (probe adoption and the manual "Finish
        // sign-in" button) converge here, so this is the one place that must
        // persist the freshly minted cookies before the activity closes.
        flushCookies("handoff");
        MainActivity.deliverWebSession(cookies, url, name == null ? "" : name);
        completed = true;
        finishWithoutAnimation();
    }

    /**
     * Chromium keeps new cookies in memory for a short window before writing
     * them to disk, so a cold relaunch soon after sign-in could read the stale
     * on-disk jar and have to re-run SAML. flush() is synchronous and safe on
     * the UI thread. A failure is a diagnostic only: it must never block the
     * hand-off or keep the WebView open. Names and a boolean are logged; cookie
     * values never are.
     */
    private void flushCookies(String trigger) {
        boolean flushed;
        try {
            CookieManager.getInstance().flush();
            flushed = true;
        } catch (RuntimeException error) {
            flushed = false;
        }
        Log.i("NPGoSSO", "flush trigger=" + trigger
                + " flushed=" + flushed
                + " cookies=" + cookieNames(webViewCookies()));
    }

    /**
     * React/OutSystems renders the "Login with email" button after load, so a
     * single evaluateJavascript can miss it. Retry on a short bounded budget;
     * after that the WebView stays open for manual action. No token is read or
     * logged.
     */
    private void autoClickLogin() {
        if (!autoLogin || destroyed || delivered || webView == null) {
            return;
        }
        if (autoClicks >= 15) {
            if (silent) {
                finishWithoutAnimation();
            }
            return;
        }
        autoClicks++;
        try {
            webView.evaluateJavascript(AUTO_CLICK_SCRIPT, result -> {
                if (destroyed) {
                    return;
                }
                if (autoClickSucceeded(result)) {
                    Log.i("NPGoSSO", "autoLogin=clicked");
                } else if (!delivered) {
                    ui.postDelayed(SsoActivity.this::autoClickLogin, 700);
                }
            });
        } catch (RuntimeException error) {
            // A destroyed WebView is a manual fallback, never a loop.
            Log.i("NPGoSSO", "autoLogin=unavailable");
        }
    }

    private void showError(String failingUrl) {
        if (silent) {
            finishWithoutAnimation();
            return;
        }
        if (errorView == null) {
            return;
        }
        errorView.setText("Could not load sign-in page: "
                + (failingUrl == null ? "(unknown URL)" : failingUrl));
        errorView.setVisibility(View.VISIBLE);
        if (webView != null) {
            webView.setVisibility(View.GONE);
        }
    }

    private void finishWithoutAnimation() {
        if (destroyed || finishing || isFinishing()) {
            return;
        }
        finishing = true;
        reportCancelled();
        finish();
        overridePendingTransition(0, 0);
    }

    /**
     * Report the single terminal native result for this window. A session
     * hand-off, a legacy callback and a cancellation are mutually exclusive:
     * whichever path completes first marks {@link #completed}, so onDestroy
     * cannot report a second one.
     */
    private void reportCancelled() {
        if (completed) {
            return;
        }
        completed = true;
        MainActivity.deliverSsoCancelled();
    }

    private final class SsoWebViewClient extends WebViewClient {
        @Override
        public boolean shouldOverrideUrlLoading(WebView view, String url) {
            Log.i("NPGoSSO", "nav=" + url);
            return intercept(url);
        }

        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            String url = request.getUrl() == null ? null : request.getUrl().toString();
            Log.i("NPGoSSO", "nav=" + url);
            return intercept(url);
        }

        @Override
        public void onPageStarted(WebView view, String url, Bitmap favicon) {
            Log.i("NPGoSSO", "nav=" + url);
            // Any new navigation invalidates delayed probes from the last page.
            probeGeneration++;
            if (isCallback(url)) {
                // Redirects do not always reach shouldOverrideUrlLoading; stop
                // the load here too so no custom scheme reaches Android.
                view.stopLoading();
                deliver(url);
                finishWithoutAnimation();
            }
            super.onPageStarted(view, url, favicon);
        }

        @Override
        public void onPageFinished(WebView view, String url) {
            super.onPageFinished(view, url);
            Log.i("NPGoSSO", "finished=" + url);
            scheduleRenderProbe();
            // Primary web-session completion; legacy callback interception
            // above remains for compatibility.
            tryAdoptWebSession(url);
            if (autoLogin && !delivered && isNpgoSite(url)
                    && !webViewCookies().contains("nr2Users")) {
                autoClickLogin();
            }
        }

        @Override
        public void onReceivedHttpError(WebView view, WebResourceRequest request, WebResourceResponse errorResponse) {
            if (request != null && request.isForMainFrame()) {
                Log.i("NPGoSSO", "httpError status="
                        + (errorResponse == null ? -1 : errorResponse.getStatusCode())
                        + " reason=" + (errorResponse == null ? null : errorResponse.getReasonPhrase())
                        + " url=" + (request.getUrl() == null ? null : request.getUrl().toString()));
            }
            super.onReceivedHttpError(view, request, errorResponse);
        }

        @Override
        public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
            if (request != null && request.isForMainFrame()) {
                Log.i("NPGoSSO", "error code=" + (error == null ? -1 : error.getErrorCode())
                        + " description=" + (error == null ? null : error.getDescription())
                        + " url=" + (request.getUrl() == null ? null : request.getUrl().toString()));
                showError(request.getUrl() == null ? null : request.getUrl().toString());
            }
        }

        @Override
        public void onReceivedError(WebView view, int errorCode, String description, String failingUrl) {
            // API 23+ uses the WebResourceRequest callback above; only act here
            // on older runtimes, where this callback is for the main frame.
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
                Log.i("NPGoSSO", "error code=" + errorCode + " description=" + description + " url=" + failingUrl);
                showError(failingUrl);
            }
        }

        @Override
        public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
            boolean crashed = detail != null && detail.didCrash();
            Log.w("NPGoSSO", "renderProcessGone didCrash=" + crashed);
            boolean wasHardware = view != null && view.getLayerType() != View.LAYER_TYPE_SOFTWARE;
            if (renderGuard != null && wasHardware) {
                renderGuard.record(false);
            }
            destroyWebView();
            if (!destroyed && !finishing && !completed) {
                if (!forceSoftware && !"software".equals(renderMode)) {
                    forceSoftware = true;
                    recreating = true;
                    recreate();
                } else {
                    showError(SITE_URL);
                }
            }
            return true;
        }
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putBoolean(STATE_FORCE_SOFTWARE, forceSoftware);
    }

    @Override
    public void onBackPressed() {
        finishWithoutAnimation();
    }

    @Override
    protected void onDestroy() {
        // Stop every asynchronous path first: a queued probe or JS callback
        // must not deliver into the process-wide session slots for a window
        // that is already gone.
        destroyed = true;
        probeGeneration++;
        ui.removeCallbacksAndMessages(null);
        if (renderProbing) {
            // Closed before a verdict: not evidence either way.
            renderProbing = false;
            renderGuard.stopWatchdog();
            if (!renderGuard.stalled()) {
                renderGuard.abandonProbe();
            }
        }
        // Every destruction path that did not hand off a session must release
        // the native pending flow exactly once. Skip a configuration-change
        // or software-fallback recreation so it does not cancel an in-progress sign-in.
        if (!completed && !isChangingConfigurations() && !recreating) {
            reportCancelled();
        }
        destroyWebView();
        super.onDestroy();
    }

    /**
     * Release the WebView: it must not keep loading, keep this (destroyed)
     * activity as its client, or stay attached while its Chromium instance is
     * torn down. Delayed work is already cancelled by onDestroy.
     */
    private void destroyWebView() {
        WebView view = webView;
        webView = null;
        renderShield = null;
        errorView = null;
        if (view == null) {
            return;
        }
        try {
            view.stopLoading();
        } catch (RuntimeException ignored) {
            // The delegate may already be gone; teardown continues.
        }
        try {
            view.setWebViewClient(new WebViewClient());
        } catch (RuntimeException ignored) {
            // A detached WebView still gets destroyed below.
        }
        android.view.ViewParent parent = view.getParent();
        if (parent instanceof ViewGroup) {
            ((ViewGroup) parent).removeView(view);
        }
        try {
            view.destroy();
        } catch (RuntimeException ignored) {
            // Teardown must not crash the activity that is already finishing.
        }
    }
}
