package com.apprewrite.npgo;

import android.app.Activity;
import android.graphics.Bitmap;
import android.util.Log;
import android.view.View;
import android.webkit.CookieManager;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

/**
 * Automatic session refresh without leaving the app screen. The WebView is
 * never attached to a window, so nothing covers (or pauses) the native UI and
 * the hardware-renderer hang cannot occur. It runs the same flow as the silent
 * SsoActivity: clear NPGo auth cookies, load the site, auto-click "Login with
 * email" and adopt the fresh dashboard session.
 *
 * If the headless attempt cannot finish (for example the page never offers
 * the button while hidden), it falls back once to the silent SsoActivity.
 * Network failures do not fall back: they would fail there as well.
 *
 * The site sets {@code nr2Users} for anonymous visitors too, so the cookie
 * alone is not proof. A dashboard reached after the Microsoft round trip is
 * adopted as soon as it commits or finishes; before that, the page is probed
 * until the SPA either shows the login prompt (auto-click) or the signed-in
 * greeting.
 */
final class BackgroundSsoRefresh {
    private static final String TAG = "NPGoSSO";
    /** Off-screen layout size; some pages skip work for a zero-sized viewport. */
    private static final int VIEWPORT_WIDTH = 1080;
    private static final int VIEWPORT_HEIGHT = 1920;
    private static final int AUTO_CLICK_LIMIT = 30;
    /** Short retry so a late-rendering button is clicked without a long stall. */
    private static final long AUTO_CLICK_DELAY_MS = 350;
    /**
     * Probes of an unproven NPGo page, AUTO_CLICK_DELAY_MS apart: covers the
     * SPA boot (about 2 s) to its login prompt or greeting with ample margin.
     */
    private static final int AUTH_PROBE_LIMIT = 30;
    private static final int CLEAR_ATTEMPTS = 3;
    private static final long CLEAR_DELAY_MS = 100;
    /** How long a Microsoft page may sit unchanged before checking for input. */
    private static final long USER_INPUT_CHECK_MS = 4000;
    /** True when the page shows an account picker, email or password field. */
    private static final String NEEDS_USER_SCRIPT = "(function(){"
            + "var s='input[type=password],input[name=loginfmt],input[type=email],"
            + "#tilesHolder,[data-test-id=accountTile],#otc,input[name=otc]';"
            + "var n=document.querySelectorAll(s);"
            + "for(var i=0;i<n.length;i++){var e=n[i];"
            + "if(e.offsetWidth>0||e.offsetHeight>0||e.getClientRects().length>0)return true;}"
            + "return false;})()";

    /** Only one refresh at a time; touched on the main thread only. */
    private static BackgroundSsoRefresh active;

    private final Activity activity;
    private final String url;
    private final String renderMode;
    /** The WebView is never attached, so View.postDelayed would never run. */
    private final android.os.Handler handler =
            new android.os.Handler(android.os.Looper.getMainLooper());
    private WebView webView;
    private boolean done;
    private int probeGeneration;
    /** Bumped on every page start; a delayed check for an older page is stale. */
    private int pageGeneration;
    private int autoClicks;
    /** One click loop at a time; a page finishing twice must not start two. */
    private boolean autoClickLoop;
    private int clearAttempt;
    /**
     * Set once a page off the NPGo site (Microsoft) has loaded. Only after
     * that round trip can the NPGo cookie belong to a signed-in session.
     */
    private boolean leftSite;
    /** Refresh start on the monotonic clock; timing lines only. */
    private final long startedAtMs = android.os.SystemClock.elapsedRealtime();

    private BackgroundSsoRefresh(Activity activity, String url, String renderMode) {
        this.activity = activity;
        this.url = SsoActivity.isWebUrl(url) ? url : SsoActivity.SITE_URL;
        this.renderMode = renderMode == null ? "auto" : renderMode;
    }

    /** Start on the main thread; a refresh already running is replaced. */
    static void start(Activity activity, String url, String renderMode) {
        activity.runOnUiThread(() -> {
            if (active != null) {
                active.dispose();
            }
            active = new BackgroundSsoRefresh(activity, url, renderMode);
            try {
                active.begin();
            } catch (RuntimeException error) {
                // Never leave Rust waiting on a refresh that did not start.
                Log.i(TAG, "background refresh could not start; using window");
                active.fallBack();
            }
        });
    }

    /** Drop any running refresh without reporting (activity teardown). */
    static void cancel() {
        if (active != null) {
            active.dispose();
        }
    }

    private void begin() {
        try {
            webView = new WebView(activity);
        } catch (RuntimeException error) {
            Log.i(TAG, "background refresh: WebView unavailable; using window");
            fallBack();
            return;
        }
        // Never drawn on screen; software keeps it off the hardware renderer.
        webView.setLayerType(View.LAYER_TYPE_SOFTWARE, null);
        webView.measure(
                View.MeasureSpec.makeMeasureSpec(VIEWPORT_WIDTH, View.MeasureSpec.EXACTLY),
                View.MeasureSpec.makeMeasureSpec(VIEWPORT_HEIGHT, View.MeasureSpec.EXACTLY));
        webView.layout(0, 0, VIEWPORT_WIDTH, VIEWPORT_HEIGHT);
        WebSettings settings = webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setUseWideViewPort(true);
        settings.setLoadWithOverviewMode(true);
        settings.setUserAgentString("Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Mobile Safari/537.36");
        CookieManager jar = CookieManager.getInstance();
        jar.setAcceptCookie(true);
        jar.setAcceptThirdPartyCookies(webView, true);
        webView.setWebViewClient(new Client());
        webView.onResume();
        webView.resumeTimers();
        handler.postDelayed(() -> {
            if (!done) {
                Log.i(TAG, "background refresh timed out t=" + elapsedMs() + "ms");
                fallBack();
            }
        }, SsoActivity.SILENT_TIMEOUT_MS);
        Log.i(TAG, "background refresh start initial=" + briefUrl(url)
                + " t=" + elapsedMs() + "ms");
        clearThenLoad();
    }

    /** Milliseconds since this refresh began; for the timing log lines only. */
    private long elapsedMs() {
        return android.os.SystemClock.elapsedRealtime() - startedAtMs;
    }

    /** Scheme, host and path only: the SAML entry URL's query carries an encrypted return target that must not reach logcat. */
    private static String briefUrl(String url) {
        if (url == null) {
            return "";
        }
        int end = url.length();
        int query = url.indexOf('?');
        if (query >= 0) {
            end = Math.min(end, query);
        }
        int fragment = url.indexOf('#');
        if (fragment >= 0) {
            end = Math.min(end, fragment);
        }
        return url.substring(0, end);
    }

    /** Same NPGo-only cookie clear as SsoActivity, verified by name before load. */
    private void clearThenLoad() {
        if (done || webView == null) {
            return;
        }
        clearAttempt++;
        MainActivity.clearNpgoSessionCookies();
        CookieManager.getInstance().flush();
        String after = MainActivity.storedNpgoCookies();
        boolean stale = after.contains("nr1Users") || after.contains("nr2Users");
        Log.i(TAG, "background refresh clear attempt=" + clearAttempt
                + " cookies=" + SsoActivity.cookieNames(after)
                + " t=" + elapsedMs() + "ms");
        if (stale && clearAttempt < CLEAR_ATTEMPTS) {
            handler.postDelayed(this::clearThenLoad, CLEAR_DELAY_MS);
            return;
        }
        webView.loadUrl(url);
    }

    private void onPageFinished(String pageUrl) {
        if (done) {
            return;
        }
        if (!SsoActivity.isNpgoSite(pageUrl)) {
            leftSite = true;
            final int generation = pageGeneration;
            handler.postDelayed(() -> checkNeedsUser(generation), USER_INPUT_CHECK_MS);
            return;
        }
        tryAdopt(pageUrl);
    }

    /**
     * Adopt once a page proves the session: the dashboard URL, a fresh
     * {@code nr2Users} cookie, and the Microsoft round trip or the signed-in
     * greeting. Called at first paint and at page finish, so the SPA splash
     * does not delay a returning dashboard. A page without that proof is the
     * anonymous SPA still booting: it is probed until it shows the login
     * prompt (auto-click) or the greeting. A missing name is fine.
     */
    private void tryAdopt(String pageUrl) {
        if (done || webView == null) {
            return;
        }
        if (!SsoActivity.isNpgoSite(pageUrl)) {
            return;
        }
        if (SsoActivity.isNpgoLoginUrl(pageUrl)
                || !MainActivity.storedNpgoCookies().contains("nr2Users")) {
            autoClickLogin();
            return;
        }
        probeAuthentication(++probeGeneration, 1);
    }

    /** Bounded probe of one NPGo page; a page start or a newer probe stops it. */
    private void probeAuthentication(final int generation, final int attempt) {
        if (done || generation != probeGeneration || webView == null) {
            return;
        }
        try {
            webView.evaluateJavascript(SsoActivity.NAME_SCRIPT, value -> {
                if (done || generation != probeGeneration || webView == null) {
                    return;
                }
                SsoActivity.AuthProbe probe = SsoActivity.parseAuthProbe(value);
                boolean urlIsLogin = SsoActivity.isNpgoLoginUrl(webView.getUrl());
                boolean fresh = MainActivity.storedNpgoCookies().contains("nr2Users");
                boolean proven = fresh && (leftSite || probe.name != null);
                if (attempt == 1 || urlIsLogin || probe.loginPrompt || proven) {
                    Log.i(TAG, "background refresh adopt page hasGreeting="
                            + (probe.name != null)
                            + " urlIsLogin=" + urlIsLogin
                            + " leftSite=" + leftSite
                            + " attempt=" + attempt
                            + " t=" + elapsedMs() + "ms");
                }
                if (urlIsLogin || probe.loginPrompt) {
                    autoClickLogin();
                    return;
                }
                if (proven) {
                    handoff(probe.name);
                    return;
                }
                if (attempt >= AUTH_PROBE_LIMIT) {
                    Log.i(TAG, "background refresh: page never signed in");
                    fallBack();
                    return;
                }
                handler.postDelayed(() -> probeAuthentication(generation, attempt + 1),
                        AUTO_CLICK_DELAY_MS);
            });
        } catch (RuntimeException error) {
            // No JavaScript bridge: the cookie is proof only after Microsoft.
            if (leftSite) {
                handoff(null);
            } else {
                fallBack();
            }
        }
    }

    /**
     * Microsoft is still showing the same page: if it asks for an account,
     * email or password, only the user can continue. The silent window is
     * invisible too, so report instead of waiting out both timeouts.
     */
    private void checkNeedsUser(final int generation) {
        if (done || webView == null || generation != pageGeneration) {
            return;
        }
        webView.evaluateJavascript(NEEDS_USER_SCRIPT, value -> {
            if (done || generation != pageGeneration) {
                return;
            }
            if ("true".equals(value)) {
                fail("Microsoft sign-in needs the user");
            }
        });
    }

    private void autoClickLogin() {
        if (done || webView == null || autoClickLoop) {
            return;
        }
        autoClickLoop = true;
        clickLogin();
    }

    /** One retry loop; a stale retry for a previous page stops at the page change. */
    private void clickLogin() {
        if (done || webView == null) {
            autoClickLoop = false;
            return;
        }
        final int generation = pageGeneration;
        if (autoClicks >= AUTO_CLICK_LIMIT) {
            Log.i(TAG, "background refresh: login button not found");
            fallBack();
            return;
        }
        autoClicks++;
        webView.evaluateJavascript(SsoActivity.AUTO_CLICK_SCRIPT, result -> {
            if (done) {
                return;
            }
            if (SsoActivity.autoClickSucceeded(result)) {
                autoClickLoop = false;
                Log.i(TAG, "background refresh autoLogin=clicked t=" + elapsedMs() + "ms");
            } else if (webView != null && generation == pageGeneration) {
                handler.postDelayed(this::clickLogin, AUTO_CLICK_DELAY_MS);
            } else {
                // The next page owns the attempt; onPageStarted cleared the flag.
                autoClickLoop = false;
            }
        });
    }

    private void handoff(String name) {
        if (done) {
            return;
        }
        done = true;
        CookieManager.getInstance().flush();
        String cookies = MainActivity.storedNpgoCookies();
        String pageUrl = webView == null || webView.getUrl() == null ? "" : webView.getUrl();
        Log.i(TAG, "background refresh adopt cookies=" + SsoActivity.cookieNames(cookies)
                + " elapsedMs=" + elapsedMs());
        MainActivity.deliverWebSession(cookies, pageUrl, name == null ? "" : name);
        dispose();
    }

    /** Network failure: report a cancelled refresh; the window would fail too. */
    private void fail(String reason) {
        if (done) {
            return;
        }
        done = true;
        Log.i(TAG, "background refresh failed: " + reason
                + " elapsedMs=" + elapsedMs());
        MainActivity.deliverSsoCancelled();
        dispose();
    }

    /** Hand the one refresh attempt to the silent SsoActivity. */
    private void fallBack() {
        if (done) {
            return;
        }
        done = true;
        dispose();
        Log.i(TAG, "background refresh: falling back to silent window t="
                + elapsedMs() + "ms");
        try {
            android.content.Intent intent = new android.content.Intent(activity, SsoActivity.class);
            intent.putExtra("authorize_url", url);
            intent.putExtra("auto_login", true);
            intent.putExtra("silent", true);
            intent.putExtra("clear_npgo", true);
            intent.putExtra("render_mode", renderMode);
            activity.startActivity(intent);
        } catch (RuntimeException error) {
            MainActivity.deliverSsoCancelled();
        }
    }

    private void dispose() {
        done = true;
        handler.removeCallbacksAndMessages(null);
        if (active == this) {
            active = null;
        }
        WebView view = webView;
        webView = null;
        if (view != null) {
            view.stopLoading();
            view.setWebViewClient(new WebViewClient());
            view.destroy();
        }
    }

    private final class Client extends WebViewClient {
        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            String target = request.getUrl() == null ? null : request.getUrl().toString();
            // Only web pages load here; callback schemes and other apps never do.
            return !SsoActivity.isWebUrl(target);
        }

        @Override
        public void onPageStarted(WebView view, String pageUrl, Bitmap favicon) {
            probeGeneration++;
            pageGeneration++;
            autoClickLoop = false;
            if (SsoActivity.isWebUrl(pageUrl) && !SsoActivity.isNpgoSite(pageUrl)) {
                leftSite = true;
            }
            super.onPageStarted(view, pageUrl, favicon);
        }

        @Override
        public void onPageCommitVisible(WebView view, String pageUrl) {
            super.onPageCommitVisible(view, pageUrl);
            // First paint of a proven NPGo page: adopt now so a long SPA boot
            // does not hold a returning dashboard open. The login page is left
            // to onPageFinished so its click loop starts exactly once.
            if (SsoActivity.isNpgoSite(pageUrl)
                    && !SsoActivity.isNpgoLoginUrl(pageUrl)
                    && MainActivity.storedNpgoCookies().contains("nr2Users")) {
                BackgroundSsoRefresh.this.tryAdopt(pageUrl);
            }
        }

        @Override
        public void onPageFinished(WebView view, String pageUrl) {
            super.onPageFinished(view, pageUrl);
            Log.i(TAG, "background refresh finished=" + briefUrl(pageUrl)
                    + " t=" + elapsedMs() + "ms");
            BackgroundSsoRefresh.this.onPageFinished(pageUrl);
        }

        @Override
        public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
            if (request != null && request.isForMainFrame()) {
                fail("load error " + (error == null ? -1 : error.getErrorCode()));
            }
        }

        @Override
        public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
            Log.w(TAG, "background refresh renderProcessGone didCrash="
                    + (detail != null && detail.didCrash()));
            fallBack();
            return true;
        }
    }
}
