package com.apprewrite.npgo;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ImageFormat;
import android.graphics.Insets;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.Rect;
import android.graphics.drawable.GradientDrawable;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CameraMetadata;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.MeteringRectangle;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.Log;
import android.util.Range;
import android.util.Size;
import android.util.SizeF;
import android.view.GestureDetector;
import android.view.ScaleGestureDetector;
import android.view.Surface;
import android.view.TextureView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Camera frame source for attendance QR scanning.
 *
 * <p>This activity owns only what Rust cannot: the Camera2 preview surface,
 * the CAMERA runtime permission, zoom/lens control, and the Y-plane hand-off
 * to the native decoder. Decoding (rxing), link parsing, token validation and
 * submission all live in {@code platform::scan} and
 * {@code screens::attendance}; the decoded text is parked in the Rust
 * take-once slot by {@code nativeScanFrame} itself, so this file never
 * inspects the text.
 *
 * <p>Frame pipeline: the frame thread takes the latest camera image and, if
 * the decode thread is idle, hands it over without copying (Rust reads the
 * direct Y-plane buffer); otherwise the image is dropped at once, so the
 * decoder always works on the newest frame and never builds a backlog. Each
 * analysed frame reads one view: either the centred square 1x region of
 * interest around the on-screen target or its central 1.5x magnified crop,
 * alternating between frames. If that view locates a code it cannot read,
 * Rust magnifies and scans a targeted square crop around the code before
 * returning its geometry. The scanner can then zoom toward the code on its
 * own (see {@link #onScanFeedback}); it never zooms blindly. On devices that
 * expose a separate telephoto camera it switches lenses once the zoom
 * reaches that lens.
 *
 * <p>Launched explicitly (not exported, no intent filters) from the Attendance
 * or Timetable screens. The activity is modal: a scan, Cancel, a permission
 * denial or a camera failure all end with finish().
 */
public class QrScanActivity extends Activity {
    /** Holds the apprewrite_app cdylib with the JNI entry point below. */
    static {
        System.loadLibrary("apprewrite_app");
    }

    /**
     * One camera frame, decoded in Rust straight from the direct Y-plane
     * buffer, reading only the given region. Returns the decoded text
     * (already stored in the Rust take-once slot) or null when the frame held
     * no readable code. {@code location} (at least {@link #LOCATION_SLOTS}
     * floats) receives [found, centreX, centreY, side, module] in frame
     * pixels for a code that was located but not decoded; found is 0 otherwise.
     * The caller must keep the owning Image open for the whole call.
     * {@code enhanced} additionally runs the on-device neural locator when the
     * classic scan finds neither text nor finder geometry.
     */
    private static native String nativeScanFrame(ByteBuffer yPlane, int width, int height,
            int rowStride, int roiLeft, int roiTop, int roiWidth, int roiHeight,
            boolean thorough, boolean magnified, boolean enhanced, float[] location);

    private static final String LOG_TAG = "AppRewriteScan";
    private static final String SCANNER_PREFS = "apprewrite_scanner";
    /** Intent extra set by Rust when Settings has Enhanced QR detection on. */
    private static final String EXTRA_ENHANCED_DETECTION = "com.apprewrite.npgo.EXTRA_QR_ENHANCED";
    private static final String ROTATION_KEY = "preview_rotation_";
    private static final int PERMISSION_REQUEST = 1;
    /** Analysis budget: only YUV outputs at or below this many pixels qualify. */
    private static final int MAX_ANALYSIS_PIXELS = 1920 * 1080;
    /** Minimum 4:3 pixel count (1440x1080) when speedup-cam avoids <1080p downscale. */
    private static final int MIN_SPEEDUP_4_3_PIXELS = 1440 * 1080;
    /** Long/short side ratio the scanner prefers, for a square QR in frame. */
    private static final double PREFERRED_ASPECT = 4.0 / 3.0;
    /** Relative tolerance when matching {@link #PREFERRED_ASPECT}. */
    private static final double PREFERRED_ASPECT_TOLERANCE = 0.06;
    /** Fallback when the camera reports no usable YUV sizes. */
    private static final Size FALLBACK_SIZE = new Size(1280, 720);
    /**
     * Analysis reader depth: one image with the decoder, one being acquired,
     * one free for the camera, so a long decode never stalls the preview.
     */
    private static final int READER_IMAGES = 3;
    /**
     * Side of the decoded square as a fraction of the frame's short side. The
     * on-screen target is 70% of the preview's short side, so this keeps a
     * margin around it while skipping the frame edges.
     */
    private static final float ROI_FRACTION = 0.85f;
    /** Every n-th decode also runs the slower try-harder/legacy passes. */
    private static final int THOROUGH_INTERVAL = 3;
    private static final int LOCATION_SLOTS = 5;
    /** Module pitch (frame px) at or above which a located code is big enough. */
    private static final float COMFORT_MODULE_PX = 4.5f;
    /** Auto zoom aims for a located code this fraction of the ROI side. */
    private static final float TARGET_FILL = 0.62f;
    /** The located code must stay inside this fraction of the ROI after zooming. */
    private static final float KEEP_INSIDE = 0.85f;
    /** Ignore zoom steps smaller than this ratio. */
    private static final float MIN_ZOOM_STEP = 1.06f;
    /** Highest zoom the scanner picks on its own (further zoom stays manual). */
    private static final float AUTO_ZOOM_CAP = 6f;
    /** An auto zoom with nothing located for this long eases back out. */
    private static final long LOST_CODE_DELAY_MS = 1000;
    /** The first located-code step settles faster; refinements stay smooth. */
    private static final long FIRST_ZOOM_ANIMATION_MS = 120;
    private static final long ZOOM_ANIMATION_MS = 180;
    /** Hints from frames captured before a zoom change (and its refocus) are ignored. */
    private static final long ZOOM_SETTLE_MS = 220;
    /** A separate back camera counts as telephoto from this field-of-view ratio. */
    private static final float MIN_TELE_RATIO = 1.8f;
    /** Hysteresis: leave the telephoto lens below this fraction of its ratio. */
    private static final float TELE_EXIT_FRACTION = 0.9f;
    /** How long the focus ring stays up after a tap. */
    private static final long FOCUS_RING_MS = 1000;
    /** How long a failure explanation stays up before the activity closes. */
    private static final long FAILURE_CLOSE_MS = 3000;
    /** Base margins of the rotate control, before the live top/end insets. */
    private static final int ROTATION_TOP_DP = 36;
    private static final int ROTATION_END_DP = 16;
    /** Base top offset of the zoom badge, before the live top inset. */
    private static final int ZOOM_TOP_DP = 48;
    /** Base padding of the bottom panel; the extra 8dp sits below its button. */
    private static final int PANEL_PAD_DP = 16;
    private static final int PANEL_BOTTOM_EXTRA_DP = 8;

    private TextureView preview;
    private ScanOverlay overlay;
    private TextView statusText;
    private TextView errorText;
    private TextView zoomText;
    private Button cancelButton;
    /** Overlay chrome whose margins/padding follow the system-bar insets. */
    private View insetRoot;
    private View rotationControl;
    private LinearLayout controlPanel;
    private ScaleGestureDetector scaleDetector;
    private GestureDetector tapDetector;

    private HandlerThread frameThread;
    private Handler frameHandler;
    /** Runs the native decoder, so camera control on the frame thread never waits on it. */
    private HandlerThread decodeThread;
    private volatile Handler decodeHandler;
    /** True while the decode thread owns an image; new frames are dropped meanwhile. */
    private final AtomicBoolean decoding = new AtomicBoolean();
    /**
     * Held while Rust reads an image's buffer and while the reader is closed,
     * so the reader can never free a buffer that is being decoded.
     */
    private final Object imageLock = new Object();
    /** Decode-thread scratch for the located-code geometry. */
    private final float[] locationOut = new float[LOCATION_SLOTS];
    private int decodeCount;
    /** Written on the UI thread, read by the frame pump for its identity check. */
    private volatile ImageReader frameReader;
    private CameraDevice camera;
    private CameraCaptureSession captureSession;
    private CaptureRequest.Builder requestBuilder;
    private String cameraId;
    private Size frameSize;
    /** Sensor active-array bounds; the crop region is expressed in these. */
    private Rect activeArray;
    /**
     * Zoom limits shown to the user, in main-lens units: the zoom-ratio range
     * in ratio mode, [1, {@link #cropMaxZoom}] in crop mode, extended to the
     * telephoto lens's reach when the scanner can switch to one. UI-thread state.
     */
    private float minZoom = 1f;
    private float maxZoom = 1f;
    /** Native zoom range of the open camera, in its own units. */
    private volatile float cameraMinZoom = 1f;
    private volatile float cameraMaxZoom = 1f;
    /** Native zoom range of the main camera, kept while the tele lens is open. */
    private float mainMinZoom = 1f;
    private float mainMaxZoom = 1f;
    /** Highest digital zoom the sensor-crop path allows (1.0 when unsupported). */
    /** Read on the frame thread by the crop math; written on the UI thread. */
    private volatile float cropMaxZoom = 1f;
    /**
     * True when zoom goes through CONTROL_ZOOM_RATIO (API 30+) instead of a
     * sensor crop. On a logical multi-camera only the ratio lets the HAL hand
     * over to the tele (or ultrawide) lens; a raw crop pins the request to the
     * active physical lens. Set per camera open on the UI thread; cleared on
     * whichever thread sees the camera reject the key.
     */
    private volatile boolean zoomRatioMode;
    /**
     * Current zoom in main-lens units (what the badge shows); every camera
     * open starts at 1x (or the ratio minimum). Read on the frame thread.
     */
    private volatile float zoomFactor = 1f;
    /** Main-lens zoom that the open camera's native 1x equals (tele ratio on the tele lens). */
    private volatile float lensBase = 1f;
    /** Main back camera, chosen once per resume by {@link #chooseScanCamera}. */
    private String mainCameraId;
    /**
     * Separate telephoto back camera, or null. Only used when the main camera
     * cannot hand over lenses itself (no logical multi-camera zoom ratio).
     */
    private String teleCameraId;
    /** Field-of-view ratio of {@link #teleCameraId} against the main camera. */
    private float teleRatio = 1f;
    /** Zoom reach of the tele camera, in main-lens units. */
    private float teleMaxZoom = 1f;
    /** True when the next open should use the tele camera. */
    private boolean useTele;
    /** True while a lens switch reopens the camera; the zoom carries over. */
    private boolean lensSwitching;
    /** True when Settings asked for the on-device neural locator. */
    private boolean enhancedDetection;
    /** False once the user pinches: the scanner then leaves the zoom alone. */
    private boolean autoZoomEnabled = true;
    /** True while the current zoom was chosen by the scanner, not the user. */
    private boolean autoZoomed;
    private long lastLocatedAt;
    private long lastZoomChangeAt;
    private long zoomSettleUntil;
    private boolean zoomAnimating;
    private float zoomAnimationFrom;
    private float zoomAnimationTo;
    private long zoomAnimationStart;
    /** Duration of the current step; the first one is deliberately shorter. */
    private long zoomAnimationMs = ZOOM_ANIMATION_MS;
    private final Runnable zoomAnimationStep = this::stepZoomAnimation;
    /** Zoom at the start of a pinch, so the gesture does not accumulate drift. */
    private float zoomAtGestureStart = 1f;
    /** Finger span at the start of a pinch; the zoom follows the ratio to it. */
    private float spanAtGestureStart = 1f;
    private boolean continuousAf;
    private boolean opticalStabilization;
    /** Frame-rate range that keeps exposures short, or null for the template default. */
    private Range<Integer> aeFpsRange;
    private final Runnable applyZoom = this::applyZoomToCamera;
    private final Runnable applyFocus = this::applyFocusToCamera;
    /** Region-metering support; zero means a tap cannot set focus regions. */
    private int maxAfRegions;
    private int maxAeRegions;
    /** Last focus tap in sensor-normalized coordinates (0..1), if any. */
    private boolean hasFocusPoint;
    private float focusSensorX;
    private float focusSensorY;
    /** Last preview centre-crop transform; inverted to map a tap into buffer space. */
    private final Matrix previewMatrix = new Matrix();
    private boolean previewTransformReady;
    private Surface previewSurface;
    /**
     * The current capture attempt. Every open (including a retry) takes a
     * fresh value, and pause/release invalidates it, so a callback from an
     * abandoned attempt can never install a device, session or frame into the
     * live pipeline.
     */
    private volatile int captureGeneration;
    private boolean permissionRequested;
    /** True between the permission prompt and the user's answer. */
    private boolean permissionPending;
    private boolean opening;
    /** True between onResume and onPause; stale callbacks are rejected while false. */
    private volatile boolean resumed;
    private volatile boolean closing;
    private volatile boolean failed;
    private boolean speedupCam;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        speedupCam = getIntent() != null && getIntent().getBooleanExtra("speedup_cam", false);
        if (getActionBar() != null) {
            getActionBar().hide();
        }
        // Settings stores this in the Rust profile; the launch intent carries it
        // across because the activity cannot read that file.
        enhancedDetection = getIntent().getBooleanExtra(EXTRA_ENHANCED_DETECTION, false);

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        root.setLayoutParams(new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        preview = new PreviewTextureView(this);
        preview.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT,
                android.view.Gravity.CENTER));
        preview.setSurfaceTextureListener(new PreviewListener());
        preview.addOnLayoutChangeListener((view, left, top, right, bottom,
                oldLeft, oldTop, oldRight, oldBottom) -> {
            if (right - left != oldRight - oldLeft || bottom - top != oldBottom - oldTop) {
                updatePreviewTransform();
            }
        });
        root.addView(preview);

        overlay = new ScanOverlay(this);
        overlay.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        root.addView(overlay);

        // Rotation control: some camera HALs hand the preview over rotated.
        // Cycling is persisted per display orientation so a correction made in
        // one orientation does not disturb the other.
        TextView rotationButton = new TextView(this);
        rotationButton.setText("\u2699");
        rotationButton.setTextSize(24);
        rotationButton.setTextColor(Color.WHITE);
        rotationButton.setGravity(android.view.Gravity.CENTER);
        rotationButton.setContentDescription("Camera rotation");
        GradientDrawable rotationBackground = new GradientDrawable();
        rotationBackground.setColor(Color.argb(0x99, 0, 0, 0));
        rotationBackground.setCornerRadius(dp(22));
        rotationBackground.setStroke(dp(1), Color.argb(0x33, 0xff, 0xff, 0xff));
        rotationButton.setBackground(rotationBackground);
        rotationButton.setOnClickListener(view -> cyclePreviewRotation());
        rotationControl = rotationButton;
        FrameLayout.LayoutParams rotationParams = new FrameLayout.LayoutParams(
                dp(44), dp(44), android.view.Gravity.TOP | android.view.Gravity.END);
        rotationParams.topMargin = dp(ROTATION_TOP_DP);
        rotationParams.rightMargin = dp(ROTATION_END_DP);
        root.addView(rotationButton, rotationParams);

        LinearLayout panel = new LinearLayout(this);
        panel.setOrientation(LinearLayout.VERTICAL);
        panel.setBackgroundColor(Color.argb(0xaa, 0, 0, 0));
        int pad = dp(PANEL_PAD_DP);
        panel.setPadding(pad, pad, pad, pad + dp(PANEL_BOTTOM_EXTRA_DP));
        controlPanel = panel;
        FrameLayout.LayoutParams panelParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT,
                android.view.Gravity.BOTTOM);
        root.addView(panel, panelParams);

        statusText = new TextView(this);
        statusText.setText("Point the camera at the class QR code");
        statusText.setTextColor(Color.WHITE);
        statusText.setTextSize(15f);
        statusText.setGravity(android.view.Gravity.CENTER);
        panel.addView(statusText, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        errorText = new TextView(this);
        errorText.setTextColor(Color.rgb(0xff, 0x8a, 0x80));
        errorText.setTextSize(15f);
        errorText.setGravity(android.view.Gravity.CENTER);
        errorText.setPadding(0, dp(4), 0, dp(4));
        errorText.setVisibility(View.GONE);
        panel.addView(errorText, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        cancelButton = new Button(this);
        cancelButton.setText("Cancel");
        cancelButton.setTextSize(14f);
        cancelButton.setOnClickListener(v -> closeScanner());
        panel.addView(cancelButton, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        zoomText = new TextView(this);
        zoomText.setTextSize(13f);
        zoomText.setTextColor(Color.WHITE);
        zoomText.setGravity(android.view.Gravity.CENTER);
        zoomText.setPadding(dp(10), dp(4), dp(10), dp(4));
        zoomText.setBackgroundColor(Color.argb(0x99, 0, 0, 0));
        zoomText.setVisibility(View.GONE);
        zoomText.setClickable(false);
        zoomText.setFocusable(false);
        FrameLayout.LayoutParams zoomParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT,
                android.view.Gravity.TOP | android.view.Gravity.CENTER_HORIZONTAL);
        zoomParams.topMargin = dp(ZOOM_TOP_DP);
        root.addView(zoomText, zoomParams);

        scaleDetector = new ScaleGestureDetector(this, new ZoomGesture());
        // Double-tap resets the zoom; quick scale (double-tap-and-drag) would
        // fire on the same second tap and fight that reset.
        scaleDetector.setQuickScaleEnabled(false);
        tapDetector = new GestureDetector(this, new GestureDetector.SimpleOnGestureListener() {
            @Override
            public boolean onSingleTapConfirmed(android.view.MotionEvent event) {
                focusAt(event.getX(), event.getY());
                return true;
            }

            @Override
            public boolean onDoubleTap(android.view.MotionEvent event) {
                // A reset hands the zoom back to the scanner.
                cancelZoomAnimation();
                autoZoomEnabled = true;
                autoZoomed = false;
                markZoomChanged();
                setZoom(defaultZoom());
                maybeSwitchLens();
                return true;
            }
        });
        // The overlay spans the whole window (the preview is letterboxed), so a
        // pinch that starts in the black bars still zooms. Both detectors see
        // every event, including ACTION_POINTER_DOWN/UP; the tap detector
        // cancels its taps itself once a second pointer lands.
        overlay.setOnTouchListener((view, event) -> {
            scaleDetector.onTouchEvent(event);
            tapDetector.onTouchEvent(event);
            return true;
        });

        setContentView(root);
        // The decor view exists only after setContentView. The first inset
        // dispatch arrives with the first layout, and the listener recomputes
        // the control offsets every time, so ask for that pass now.
        applySystemBarInsets(root);
        root.requestApplyInsets();
        requestCameraAccess();
    }

    @Override
    protected void onResume() {
        super.onResume();
        resumed = true;
        // onPause released the camera; the scanner always comes back at 1x on
        // the main lens, with the automatic zoom in charge again.
        mainCameraId = null;
        teleCameraId = null;
        useTele = false;
        lensSwitching = false;
        lensBase = 1f;
        autoZoomEnabled = true;
        autoZoomed = false;
        cancelZoomAnimation();
        resetZoom();
        if (insetRoot != null) {
            // Resume after a translucent/system window may carry new insets;
            // recomputing from the current insets never doubles the offsets.
            insetRoot.requestApplyInsets();
        }
        requestCameraAccess();
        openCameraIfReady();
    }

    @Override
    protected void onPause() {
        // The camera is released whenever the activity leaves the foreground;
        // onResume (or a fresh surface) reopens it. Mark not-resumed first so
        // an in-flight open/session callback closes what it is handed.
        resumed = false;
        cancelZoomAnimation();
        releaseCamera();
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        resumed = false;
        releaseCamera();
        super.onDestroy();
    }

    @Override
    public void onBackPressed() {
        closeScanner();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (preview != null) {
            preview.post(this::updatePreviewTransform);
        }
        if (insetRoot != null) {
            // Handled in-process (manifest configChanges), so the window keeps
            // its listener; ask for the new orientation's cutout/bar insets.
            insetRoot.requestApplyInsets();
        }
    }

    // --------------------------------------------------------------- insets

    /**
     * Keep the overlay chrome clear of the status bar, display cutout and
     * navigation bar. Only the controls move: the TextureView stays on the
     * full window bounds, and {@link ScanOverlay} still spans them, so its
     * square stays centred on the edge-to-edge preview.
     *
     * <p>Every dispatch rebuilds the margins and padding from the base values
     * plus the live insets, so rotation, resume or a changed cutout replaces
     * the previous offsets instead of stacking another copy of them.
     */
    private void applySystemBarInsets(View root) {
        insetRoot = root;
        root.setOnApplyWindowInsetsListener((view, insets) -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Insets bars = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                applyControlInsets(bars.left, bars.top, bars.right, bars.bottom);
            } else {
                applyControlInsets(insets.getSystemWindowInsetLeft(),
                        insets.getSystemWindowInsetTop(),
                        insets.getSystemWindowInsetRight(),
                        insets.getSystemWindowInsetBottom());
            }
            // Left unconsumed: the preview must keep the whole window.
            return insets;
        });
    }

    /** Position each overlay control from the base offsets plus these insets. */
    private void applyControlInsets(int left, int top, int right, int bottom) {
        if (rotationControl != null) {
            FrameLayout.LayoutParams params =
                    (FrameLayout.LayoutParams) rotationControl.getLayoutParams();
            params.topMargin = dp(ROTATION_TOP_DP) + top;
            params.rightMargin = dp(ROTATION_END_DP) + right;
            rotationControl.setLayoutParams(params);
        }
        if (zoomText != null) {
            FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) zoomText.getLayoutParams();
            params.topMargin = dp(ZOOM_TOP_DP) + top;
            zoomText.setLayoutParams(params);
        }
        if (controlPanel != null) {
            controlPanel.setPadding(dp(PANEL_PAD_DP) + left, dp(PANEL_PAD_DP),
                    dp(PANEL_PAD_DP) + right,
                    dp(PANEL_PAD_DP) + dp(PANEL_BOTTOM_EXTRA_DP) + bottom);
        }
    }

    // ---------------------------------------------------------------- camera

    private boolean hasCameraPermission() {
        return checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED;
    }

    /** Ask once; a denial is reported by the failure UI, never re-prompted. */
    private void requestCameraAccess() {
        if (hasCameraPermission() || permissionRequested) {
            return;
        }
        permissionRequested = true;
        permissionPending = true;
        requestPermissions(new String[] {Manifest.permission.CAMERA}, PERMISSION_REQUEST);
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode != PERMISSION_REQUEST) {
            return;
        }
        permissionPending = false;
        boolean granted = grantResults.length > 0
                && grantResults[0] == PackageManager.PERMISSION_GRANTED;
        if (granted) {
            openCameraIfReady();
        } else {
            failScanner("Camera permission is required to scan a class QR code.");
        }
    }

    /**
     * Opens the camera once permission is granted. The device is opened
     * without waiting for the preview surface: opening takes a few hundred
     * milliseconds on many devices, so it overlaps the first layout, and the
     * session starts when both the device and the surface exist.
     */
    private boolean openCameraIfReady() {
        if (closing || failed || !resumed || opening || camera != null || preview == null) {
            return false;
        }
        if (!hasCameraPermission()) {
            // Asked, answered and still missing (denied, or revoked in Settings):
            // say so once instead of leaving a black preview.
            if (permissionRequested && !permissionPending) {
                failScanner("Camera permission is required to scan a class QR code.");
            }
            return false;
        }
        startFrameThread();
        opening = true;
        // Claim a new attempt before anything asynchronous is requested. A
        // retry therefore invalidates the callbacks of the attempt it replaces.
        final int generation = beginCaptureAttempt();
        try {
            CameraManager manager = (CameraManager) getSystemService(Context.CAMERA_SERVICE);
            if (mainCameraId == null) {
                mainCameraId = chooseScanCamera(manager);
                teleCameraId = null;
                if (mainCameraId != null) {
                    findTeleCamera(manager);
                }
            }
            if (!lensSwitching) {
                // Any open that is not a lens switch restarts on the main lens.
                useTele = false;
            }
            boolean tele = useTele && teleCameraId != null;
            cameraId = tele ? teleCameraId : mainCameraId;
            if (cameraId == null) {
                opening = false;
                failScanner("This device has no camera to scan with.");
                return false;
            }
            CameraCharacteristics characteristics = manager.getCameraCharacteristics(cameraId);
            readCameraLimits(characteristics, tele);
            frameSize = chooseFrameSize(characteristics, speedupCam);
            frameReader = ImageReader.newInstance(frameSize.getWidth(), frameSize.getHeight(),
                    ImageFormat.YUV_420_888, READER_IMAGES);
            frameReader.setOnImageAvailableListener(reader -> onFrame(reader, generation),
                    frameHandler);
            // Device callbacks run on the main looper: quitting the frame
            // thread in onPause must not drop an in-flight onOpened, or the
            // arriving device would never be closed.
            manager.openCamera(cameraId, new CameraOpenCallback(generation),
                    new Handler(getMainLooper()));
            return true;
        } catch (CameraAccessException | SecurityException | IllegalArgumentException error) {
            opening = false;
            Log.i(LOG_TAG, "camera open failed: " + error.getClass().getSimpleName());
            if (recoverFromTeleFailure()) {
                return false;
            }
            failScanner("Could not open the camera.");
            return false;
        }
    }

    /**
     * Per-camera limits the request and gestures depend on. A fresh open
     * restarts the zoom at its default; a lens switch keeps the current zoom.
     */
    private void readCameraLimits(CameraCharacteristics characteristics, boolean tele) {
        activeArray = characteristics.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE);
        Integer afRegions = characteristics.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AF);
        maxAfRegions = afRegions == null ? 0 : afRegions;
        Integer aeRegions = characteristics.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AE);
        maxAeRegions = aeRegions == null ? 0 : aeRegions;
        cropMaxZoom = digitalZoomLimit(characteristics);
        Range<Float> ratioRange = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? zoomRatioRange(characteristics)
                : null;
        Float ratioLower = ratioRange == null ? null : ratioRange.getLower();
        Float ratioUpper = ratioRange == null ? null : ratioRange.getUpper();
        if (ratioLower != null && ratioUpper != null && ratioUpper > 1f && ratioLower > 0f) {
            zoomRatioMode = true;
            cameraMinZoom = Math.min(ratioLower, ratioUpper);
            cameraMaxZoom = ratioUpper;
        } else {
            zoomRatioMode = false;
            cameraMinZoom = 1f;
            cameraMaxZoom = cropMaxZoom;
        }
        lensBase = tele ? teleRatio : 1f;
        if (!tele) {
            mainMinZoom = cameraMinZoom;
            mainMaxZoom = cameraMaxZoom;
        }
        updateZoomLimits();
        Log.i(LOG_TAG, "zoom control=" + (zoomRatioMode ? "ratio" : "crop")
                + " lens=" + (tele ? "tele x" + teleRatio : "main")
                + " route=" + lensRoute()
                + " detector=" + (enhancedDetection ? "enhanced" : "classic")
                + " range=[" + minZoom + ", " + maxZoom + "]");
        int[] afModes = characteristics.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
        continuousAf = contains(afModes, CameraCharacteristics.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
        int[] stabilization = characteristics.get(
                CameraCharacteristics.LENS_INFO_AVAILABLE_OPTICAL_STABILIZATION);
        opticalStabilization = contains(stabilization,
                CameraCharacteristics.LENS_OPTICAL_STABILIZATION_MODE_ON);
        aeFpsRange = chooseFpsRange(characteristics);
        if (speedupCam && maxAfRegions > 0 && maxAeRegions > 0) {
            hasFocusPoint = true;
            focusSensorX = 0.5f;
            focusSensorY = 0.5f;
        }
        if (lensSwitching) {
            lensSwitching = false;
            setZoom(zoomFactor);
            updateZoomLabel();
        } else {
            resetZoom();
        }
        markZoomChanged();
        updateZoomHint();
    }

    /**
     * User-facing zoom limits in main-lens units: the main camera's own range,
     * extended to the tele lens's reach when the scanner can switch to it.
     */
    private void updateZoomLimits() {
        minZoom = mainMinZoom;
        maxZoom = Math.max(mainMaxZoom, teleCameraId != null ? teleMaxZoom : 1f);
        if (lensBase > 1f) {
            // On the tele lens its own range (times its ratio) is what is reachable
            // without switching back; the main range below it is reached by
            // switching back.
            maxZoom = Math.max(maxZoom, lensBase * cameraMaxZoom);
        }
    }

    /**
     * The fastest range up to 30 fps whose floor is high enough to stop the
     * auto-exposure from stretching each frame (and blurring a hand-held
     * code) in dim rooms; a floor above 24 is not preferred, so a lit room
     * keeps some exposure headroom. Null keeps the template's range.
     */
    private static Range<Integer> chooseFpsRange(CameraCharacteristics characteristics) {
        Range<Integer>[] ranges =
                characteristics.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES);
        if (ranges == null) {
            return null;
        }
        Range<Integer> best = null;
        for (Range<Integer> range : ranges) {
            int upper = range.getUpper();
            int lower = range.getLower();
            if (upper > 30 || lower < 15) {
                continue;
            }
            if (best == null || upper > best.getUpper()
                    || (upper == best.getUpper().intValue()
                            && Math.min(lower, 24) > Math.min(best.getLower(), 24))
                    || (upper == best.getUpper().intValue()
                            && Math.min(lower, 24) == Math.min(best.getLower(), 24)
                            && lower < best.getLower())) {
                best = range;
            }
        }
        return best;
    }

    private static float digitalZoomLimit(CameraCharacteristics characteristics) {
        Float advertisedZoom =
                characteristics.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM);
        return advertisedZoom == null ? 1f : Math.max(1f, advertisedZoom);
    }

    /** API 30+ only: the class field does not exist on older devices. */
    private static Range<Float> zoomRatioRange(CameraCharacteristics characteristics) {
        return characteristics.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE);
    }

    private void updateZoomHint() {
        if (statusText != null) {
            statusText.setText(zoomAvailable() && maxZoom > minZoom
                    ? "Point the camera at the class QR code - pinch to zoom"
                    : "Point the camera at the class QR code");
        }
    }

    /**
     * The best camera to scan with, or null when the device lists none.
     * Cameras are ranked by {@link #rankCamera}; on a tie the first listed
     * wins. An id that disappears between listing and querying is skipped.
     */
    private static String chooseScanCamera(CameraManager manager) throws CameraAccessException {
        String best = null;
        long[] bestRank = null;
        for (String id : manager.getCameraIdList()) {
            long[] rank;
            try {
                rank = rankCamera(manager, id);
            } catch (IllegalArgumentException gone) {
                continue;
            }
            if (bestRank == null || compareRanks(rank, bestRank) > 0) {
                best = id;
                bestRank = rank;
            }
        }
        return best;
    }

    /**
     * Lexicographic camera score, most significant first: can stream a
     * preview (BACKWARD_COMPATIBLE, which excludes depth-only sensors), faces
     * back, is a logical multi-camera over physical back lenses (so the zoom
     * ratio can hand over to a tele lens), has autofocus (which demotes
     * fixed-focus ultrawides), pixel-array area, then max digital zoom.
     */
    private static long[] rankCamera(CameraManager manager, String id)
            throws CameraAccessException {
        CameraCharacteristics characteristics = manager.getCameraCharacteristics(id);
        Integer facing = characteristics.get(CameraCharacteristics.LENS_FACING);
        boolean back = facing != null && facing == CameraCharacteristics.LENS_FACING_BACK;
        int[] capabilities =
                characteristics.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES);
        boolean streams = capabilities == null || contains(capabilities,
                CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_BACKWARD_COMPATIBLE);
        boolean multiLens = back && contains(capabilities,
                CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_LOGICAL_MULTI_CAMERA)
                && hasPhysicalBackCamera(manager, characteristics);
        int[] afModes = characteristics.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
        boolean autofocus = contains(afModes, CameraCharacteristics.CONTROL_AF_MODE_AUTO)
                || contains(afModes, CameraCharacteristics.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
        Size pixels = characteristics.get(CameraCharacteristics.SENSOR_INFO_PIXEL_ARRAY_SIZE);
        Float zoom = characteristics.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM);
        return new long[] {
            streams ? 1 : 0,
            back ? 1 : 0,
            multiLens ? 1 : 0,
            autofocus ? 1 : 0,
            pixels == null ? 0 : area(pixels),
            zoom == null ? 0 : Math.round(zoom * 100f),
        };
    }

    /**
     * True when a logical camera lists a back-facing physical lens. A physical
     * id that cannot be queried (API 28 may hide them) inherits the logical
     * camera's facing, which the caller has already checked.
     */
    private static boolean hasPhysicalBackCamera(CameraManager manager,
            CameraCharacteristics logical) throws CameraAccessException {
        for (String physicalId : logical.getPhysicalCameraIds()) {
            try {
                Integer facing = manager.getCameraCharacteristics(physicalId)
                        .get(CameraCharacteristics.LENS_FACING);
                if (facing == null || facing == CameraCharacteristics.LENS_FACING_BACK) {
                    return true;
                }
            } catch (IllegalArgumentException hidden) {
                return true;
            }
        }
        return false;
    }

    /**
     * Route 2: look for a separate telephoto back camera the scanner can
     * switch to by reopening the camera.
     *
     * <p>Route 1 is CONTROL_ZOOM_RATIO on a logical multi-camera: it hands over
     * to its tele lens inside the HAL as the ratio grows, with no reopen and no
     * preview blip. That route is checked first here, and when it exists
     * nothing is done, so a separate camera is never preferred over ratio mode.
     * Otherwise a listed back camera whose field of view is at least
     * {@link #MIN_TELE_RATIO} times narrower than the main one (focal length
     * over sensor diagonal) qualifies; the closest such ratio wins, so a
     * 2-3x lens is preferred over a 10x periscope. Cameras without autofocus,
     * or mounted at a different sensor orientation (the saved preview rotation
     * would no longer fit), are skipped.
     */
    private void findTeleCamera(CameraManager manager) throws CameraAccessException {
        teleCameraId = null;
        teleRatio = 1f;
        teleMaxZoom = 1f;
        CameraCharacteristics main = manager.getCameraCharacteristics(mainCameraId);
        int[] mainCapabilities = main.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                && contains(mainCapabilities,
                        CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_LOGICAL_MULTI_CAMERA)) {
            Range<Float> range = zoomRatioRange(main);
            if (range != null && range.getUpper() != null && range.getUpper() > 1f) {
                Log.i(LOG_TAG, "lens switching: logical multi-camera zoom ratio");
                return;
            }
        }
        float mainScale = focalScale(main);
        Integer mainOrientation = main.get(CameraCharacteristics.SENSOR_ORIENTATION);
        if (mainScale <= 0f) {
            return;
        }
        CameraCharacteristics best = null;
        for (String id : manager.getCameraIdList()) {
            if (id.equals(mainCameraId)) {
                continue;
            }
            CameraCharacteristics candidate;
            try {
                candidate = manager.getCameraCharacteristics(id);
            } catch (IllegalArgumentException gone) {
                continue;
            }
            Integer facing = candidate.get(CameraCharacteristics.LENS_FACING);
            int[] capabilities =
                    candidate.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES);
            int[] afModes = candidate.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES);
            Integer orientation = candidate.get(CameraCharacteristics.SENSOR_ORIENTATION);
            boolean usable = facing != null && facing == CameraCharacteristics.LENS_FACING_BACK
                    && (capabilities == null || contains(capabilities,
                            CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_BACKWARD_COMPATIBLE))
                    && (contains(afModes, CameraCharacteristics.CONTROL_AF_MODE_AUTO)
                            || contains(afModes,
                                    CameraCharacteristics.CONTROL_AF_MODE_CONTINUOUS_PICTURE))
                    && (mainOrientation == null || mainOrientation.equals(orientation));
            if (!usable) {
                continue;
            }
            float ratio = focalScale(candidate) / mainScale;
            if (ratio >= MIN_TELE_RATIO && (teleCameraId == null || ratio < teleRatio)) {
                teleCameraId = id;
                teleRatio = ratio;
                best = candidate;
            }
        }
        if (best == null) {
            return;
        }
        float reach = digitalZoomLimit(best);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Range<Float> range = zoomRatioRange(best);
            if (range != null && range.getUpper() != null) {
                reach = Math.max(reach, range.getUpper());
            }
        }
        teleMaxZoom = teleRatio * reach;
        Log.i(LOG_TAG, "lens switching: tele camera x" + teleRatio);
    }

    /** Longest focal length over the sensor diagonal; 0 when unknown. */
    private static float focalScale(CameraCharacteristics characteristics) {
        float[] focalLengths =
                characteristics.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS);
        SizeF sensor = characteristics.get(CameraCharacteristics.SENSOR_INFO_PHYSICAL_SIZE);
        if (focalLengths == null || focalLengths.length == 0 || sensor == null) {
            return 0f;
        }
        float focal = 0f;
        for (float length : focalLengths) {
            focal = Math.max(focal, length);
        }
        double diagonal = Math.hypot(sensor.getWidth(), sensor.getHeight());
        return diagonal > 0 ? (float) (focal / diagonal) : 0f;
    }

    private static int compareRanks(long[] left, long[] right) {
        for (int i = 0; i < left.length; i++) {
            if (left[i] != right[i]) {
                return left[i] > right[i] ? 1 : -1;
            }
        }
        return 0;
    }

    private static boolean contains(int[] values, int wanted) {
        if (values == null) {
            return false;
        }
        for (int value : values) {
            if (value == wanted) {
                return true;
            }
        }
        return false;
    }

    /**
     * YUV analysis size within the budget, preferring 4:3.
     *
     * <p>The scan target is a square QR shown in a square or portrait
     * viewfinder, so a 4:3 sensor mode beats a 16:9 one at the same pixel
     * budget: 16:9 spends pixels on the sides that the square framing then
     * crops away, while 4:3 delivers more vertical pixels per QR module and
     * needs less sensor crop for the same field of view. Among 4:3 outputs
     * the largest is chosen. A camera with no 4:3 YUV output falls back to the
     * largest output within the budget, and one whose every output exceeds the
     * budget to its smallest output, so analysis never allocates a huge buffer.
     * The sizes come from the camera actually being opened.
     */
    private static Size chooseFrameSize(CameraCharacteristics characteristics, boolean speedupCam) {
        StreamConfigurationMap map =
                characteristics.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        Size[] sizes = map == null ? null : map.getOutputSizes(ImageFormat.YUV_420_888);
        if (sizes == null || sizes.length == 0) {
            return FALLBACK_SIZE;
        }
        Size preferred = null;
        Size bounded = null;
        Size smallest = null;
        for (Size size : sizes) {
            long pixels = area(size);
            boolean withinBudget = pixels <= MAX_ANALYSIS_PIXELS;
            boolean meetsPreferredFloor = !speedupCam || pixels >= MIN_SPEEDUP_4_3_PIXELS;
            if (withinBudget && meetsPreferredFloor && isFourByThree(size)
                    && (preferred == null || pixels > area(preferred))) {
                preferred = size;
            }
            if (withinBudget && (bounded == null || pixels > area(bounded))) {
                bounded = size;
            }
            if (smallest == null || pixels < area(smallest)) {
                smallest = size;
            }
        }
        if (preferred != null) {
            return preferred;
        }
        return bounded != null ? bounded : smallest;
    }

    /** True when the long/short side ratio is 4:3 within tolerance (either orientation). */
    private static boolean isFourByThree(Size size) {
        int longSide = Math.max(size.getWidth(), size.getHeight());
        int shortSide = Math.min(size.getWidth(), size.getHeight());
        if (shortSide <= 0) {
            return false;
        }
        double ratio = (double) longSide / shortSide;
        return Math.abs(ratio - PREFERRED_ASPECT) <= PREFERRED_ASPECT * PREFERRED_ASPECT_TOLERANCE;
    }

    private static long area(Size size) {
        return (long) size.getWidth() * size.getHeight();
    }

    private void startFrameThread() {
        if (frameThread == null) {
            frameThread = new HandlerThread("apprewrite-qr-scan");
            frameThread.start();
            frameHandler = new Handler(frameThread.getLooper());
        }
        if (decodeThread == null) {
            decodeThread = new HandlerThread("apprewrite-qr-decode");
            decodeThread.start();
            decodeHandler = new Handler(decodeThread.getLooper());
            // A decode dropped by the previous thread's quit never cleared it.
            decoding.set(false);
        }
    }

    /** Start a capture attempt, invalidating every callback of the previous one. */
    private synchronized int beginCaptureAttempt() {
        return ++captureGeneration;
    }

    /**
     * True while {@code generation} is still the foreground capture attempt.
     * A paused activity, a close, or a failure invalidates every callback that
     * was handed out before it.
     */
    private boolean isCurrentCapture(int generation) {
        return generation == captureGeneration && resumed && !closing && !failed;
    }

    private final class CameraOpenCallback extends CameraDevice.StateCallback {
        private final int generation;

        CameraOpenCallback(int generation) {
            this.generation = generation;
        }

        @Override
        public void onOpened(CameraDevice device) {
            synchronized (QrScanActivity.this) {
                if (!isCurrentCapture(generation)) {
                    // Paused, closing or superseded between request and reply:
                    // recycle the device instead of adopting it.
                    device.close();
                    return;
                }
                if (camera != null) {
                    // A live handle already owns the camera; never replace it.
                    device.close();
                    return;
                }
                opening = false;
                camera = device;
            }
            startSession(generation);
        }

        @Override
        public void onDisconnected(CameraDevice device) {
            boolean current;
            synchronized (QrScanActivity.this) {
                current = generation == captureGeneration;
                if (current) {
                    if (camera == device) {
                        camera = null;
                    }
                    opening = false;
                    // Drop the rest of the pipeline and invalidate the callbacks
                    // of this attempt before the failure UI runs.
                    releaseCamera();
                }
            }
            device.close();
            if (current && !recoverFromTeleFailure()) {
                failScanner("The camera was taken over by another app.");
            }
        }

        @Override
        public void onError(CameraDevice device, int error) {
            boolean current;
            synchronized (QrScanActivity.this) {
                current = generation == captureGeneration;
                if (current) {
                    if (camera == device) {
                        camera = null;
                    }
                    opening = false;
                    releaseCamera();
                }
            }
            device.close();
            if (current) {
                Log.i(LOG_TAG, "camera device error=" + error);
                if (!recoverFromTeleFailure()) {
                    failScanner("Could not start the camera.");
                }
            }
        }
    }

    /**
     * Configure the session once both the device and the preview surface
     * exist; whichever arrives last calls this. UI thread only.
     */
    private void startSession(int generation) {
        if (!isCurrentCapture(generation)) {
            return;
        }
        CameraDevice device = camera;
        if (device == null || frameReader == null || requestBuilder != null
                || preview == null || !preview.isAvailable()) {
            // No device yet, already started, or the surface is still coming:
            // onSurfaceTextureAvailable retries.
            return;
        }
        try {
            android.graphics.SurfaceTexture texture = preview.getSurfaceTexture();
            texture.setDefaultBufferSize(frameSize.getWidth(), frameSize.getHeight());
            preview.post(this::updatePreviewTransform);
            if (previewSurface == null) {
                previewSurface = new Surface(texture);
            }
            Surface frameSurface = frameReader.getSurface();
            // Fully configured before it is published: the frame thread's zoom
            // and focus updates may touch requestBuilder as soon as it is set.
            CaptureRequest.Builder builder = newPreviewRequest(device, frameSurface);
            requestBuilder = builder;
            List<Surface> surfaces = Arrays.asList(previewSurface, frameSurface);
            device.createCaptureSession(surfaces, new SessionCallback(generation), frameHandler);
        } catch (CameraAccessException | IllegalStateException | NullPointerException error) {
            Log.i(LOG_TAG, "session start failed: " + error.getClass().getSimpleName());
            if (isCurrentCapture(generation)) {
                failCamera("Could not start the camera preview.");
            }
        }
    }

    /**
     * A preview request targeting both outputs, with AF mode and the current
     * zoom already set, so the caller can publish it as requestBuilder in one
     * step.
     */
    private CaptureRequest.Builder newPreviewRequest(CameraDevice device, Surface frameSurface)
            throws CameraAccessException {
        CaptureRequest.Builder builder = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
        builder.addTarget(previewSurface);
        builder.addTarget(frameSurface);
        // Continuous focus when offered: class QR codes are read at hand
        // distance. A fixed-focus camera keeps the template's AF mode.
        if (continuousAf) {
            builder.set(CaptureRequest.CONTROL_AF_MODE,
                    CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE);
        }
        // Zoomed-in frames magnify hand shake; optical stabilization keeps
        // the modules sharp without the lag and crop of video stabilization.
        if (opticalStabilization) {
            builder.set(CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE,
                    CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE_ON);
        }
        if (aeFpsRange != null) {
            builder.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, aeFpsRange);
        }
        putZoom(builder);
        if (speedupCam) {
            Rect frame = meteringFrame();
            if (frame != null) {
                updateMeteringRegions(builder, frame);
            }
        }
        return builder;
    }

    private final class SessionCallback extends CameraCaptureSession.StateCallback {
        private final int generation;

        SessionCallback(int generation) {
            this.generation = generation;
        }

        @Override
        public void onConfigured(CameraCaptureSession session) {
            CaptureRequest.Builder builder;
            synchronized (QrScanActivity.this) {
                if (!isCurrentCapture(generation) || camera == null) {
                    // A stale or orphaned session: close it, never install it.
                    session.close();
                    return;
                }
                if (captureSession != null) {
                    // Exactly one live session owns the camera.
                    session.close();
                    return;
                }
                captureSession = session;
                builder = requestBuilder;
            }
            if (builder == null) {
                dropConfiguredSession(session);
                if (isCurrentCapture(generation)) {
                    failCamera("Could not start the camera preview.");
                }
                return;
            }
            try {
                submitRepeating(session, builder);
            } catch (CameraAccessException | IllegalStateException
                    | IllegalArgumentException error) {
                Log.i(LOG_TAG, "repeating request failed: " + error.getClass().getSimpleName());
                dropConfiguredSession(session);
                if (isCurrentCapture(generation)) {
                    failCamera("Could not start the camera preview.");
                }
            }
        }

        @Override
        public void onConfigureFailed(CameraCaptureSession session) {
            session.close();
            synchronized (QrScanActivity.this) {
                if (!isCurrentCapture(generation)) {
                    return;
                }
                if (captureSession == session) {
                    captureSession = null;
                }
            }
            failCamera("Could not start the camera preview.");
        }

        /** Close the session this callback installed, if it is still the owned one. */
        private void dropConfiguredSession(CameraCaptureSession session) {
            synchronized (QrScanActivity.this) {
                if (captureSession == session) {
                    captureSession = null;
                }
            }
            session.close();
        }
    }

    // ---------------------------------------------------------------- frames

    /**
     * Frame thread: take the newest image and give it to the decode thread if
     * that is idle, else drop it straight away. Holding at most one image in
     * the decoder keeps a free reader buffer for the camera, so a slow decode
     * never stalls the preview, and every decode starts on the latest frame.
     */
    private void onFrame(ImageReader reader, int generation) {
        if (!isCurrentCapture(generation) || reader != frameReader) {
            // A reader released while this frame was in flight.
            return;
        }
        Image image;
        try {
            image = reader.acquireLatestImage();
        } catch (RuntimeException error) {
            // IllegalStateException when every buffer is already acquired.
            return;
        }
        if (image == null) {
            return;
        }
        Handler decoder = decodeHandler;
        if (decoder == null || !isCurrentCapture(generation) || reader != frameReader
                || !decoding.compareAndSet(false, true)) {
            image.close();
            return;
        }
        if (!decoder.post(() -> decodeFrame(image, reader, generation))) {
            image.close();
            decoding.set(false);
        }
    }

    /**
     * Decode thread: Rust reads the centred region of interest straight from
     * the Y-plane buffer. A non-null result means the Rust slot already holds
     * the text, so the scanner only has to close; otherwise the located-code
     * geometry drives the automatic zoom.
     */
    private void decodeFrame(Image image, ImageReader reader, int generation) {
        String text = null;
        boolean located = false;
        float centreX = 0f;
        float centreY = 0f;
        float side = 0f;
        float module = 0f;
        int width = 0;
        int height = 0;
        int roiSide = 0;
        try {
            synchronized (imageLock) {
                if (reader != frameReader || !isCurrentCapture(generation)) {
                    return;
                }
                Image.Plane plane = image.getPlanes()[0];
                ByteBuffer buffer = plane.getBuffer();
                if (plane.getPixelStride() != 1 || !buffer.isDirect()) {
                    return;
                }
                width = image.getWidth();
                height = image.getHeight();
                roiSide = Math.max(1, Math.round(Math.min(width, height) * ROI_FRACTION));
                int left = (width - roiSide) / 2;
                int top = (height - roiSide) / 2;
                int decode = ++decodeCount;
                boolean magnified = (decode & 1) == 1;
                boolean thorough = decode % THOROUGH_INTERVAL == 0;
                long started = SystemClock.uptimeMillis();
                text = nativeScanFrame(buffer, width, height, plane.getRowStride(),
                        left, top, roiSide, roiSide, thorough, magnified, enhancedDetection,
                        locationOut);
                long took = SystemClock.uptimeMillis() - started;
                located = text == null && locationOut[0] > 0f;
                // Paired samples include both views; every 10th frame alone
                // would always be 1x because the views alternate on odd/even.
                if (decode % 20 == 0 || decode % 20 == 1) {
                    Log.i(LOG_TAG, "decode view=" + (magnified ? "1.5x" : "1x")
                            + " ms=" + took + " located=" + located);
                }
                centreX = locationOut[1];
                centreY = locationOut[2];
                side = locationOut[3];
                module = locationOut[4];
            }
        } catch (RuntimeException error) {
            // A malformed frame must never take the activity down.
            Log.i(LOG_TAG, "frame unavailable: " + error.getClass().getSimpleName());
            return;
        } finally {
            image.close();
            decoding.set(false);
        }
        if (text != null) {
            // The decoded text is a credential-bearing URL: log length only.
            Log.i(LOG_TAG, "frame decoded chars=" + text.length());
            runOnUiThread(this::closeScanner);
            return;
        }
        final boolean found = located;
        final float x = centreX - width / 2f;
        final float y = centreY - height / 2f;
        final float codeSide = side;
        final float pitch = module;
        final float roi = roiSide;
        runOnUiThread(() -> {
            if (isCurrentCapture(generation)) {
                onScanFeedback(found, x, y, codeSide, pitch, roi);
            }
        });
    }

    // ------------------------------------------------------------ auto zoom

    /**
     * Automatic zoom, run on the UI thread after every frame that did not
     * decode. Offsets and sizes are frame pixels relative to the frame
     * centre, measured at the zoom the frame was captured with.
     *
     * <p>A located code whose modules are too small to read is zoomed toward
     * (the zoom is centred, so the step is capped to keep the code inside the
     * decoded region); one that is spilling out of that region while zoomed
     * is zoomed back out. Nothing is zoomed until a code has been located:
     * the wide view is the best chance of finding it, and a blind zoom would
     * only narrow that view. A pinch hands the zoom to the user for the rest
     * of the session; a double-tap gives it back.
     */
    private void onScanFeedback(boolean located, float offsetX, float offsetY,
            float side, float module, float roiSide) {
        if (!autoZoomEnabled || zoomAnimating || !zoomAvailable() || roiSide <= 0f) {
            return;
        }
        float floor = defaultZoom();
        float ceiling = Math.min(maxZoom, Math.max(floor, AUTO_ZOOM_CAP));
        if (ceiling <= floor * 1.05f) {
            return;
        }
        long now = SystemClock.uptimeMillis();
        if (located) {
            lastLocatedAt = now;
            if (now < zoomSettleUntil) {
                // Probably captured before the last zoom step landed.
                return;
            }
            float half = roiSide / 2f;
            float extent = Math.max(Math.abs(offsetX), Math.abs(offsetY)) + side / 2f;
            float fit = half * KEEP_INSIDE / Math.max(extent, 1f);
            float step;
            if (module < COMFORT_MODULE_PX) {
                float grow = roiSide * TARGET_FILL / Math.max(side, 1f);
                step = Math.min(grow, fit);
                if (step < MIN_ZOOM_STEP) {
                    return;
                }
            } else if (fit < 1f && autoZoomed) {
                step = Math.max(fit, 0.6f);
            } else {
                return;
            }
            animateZoomTo(clampZoom(zoomFactor * step, floor, ceiling));
            return;
        }
        long quiet = now - Math.max(lastLocatedAt, lastZoomChangeAt);
        if (autoZoomed && quiet >= LOST_CODE_DELAY_MS) {
            // Nothing located for a while: go back to the widest view instead
            // of guessing a zoom. A centred blind zoom halves the field of
            // view and can push an off-centre code out of the analysed
            // region, so it prevents the located-code zoom below from ever
            // running on that code.
            animateZoomTo(floor);
        }
    }

    private static float clampZoom(float zoom, float low, float high) {
        return Math.max(low, Math.min(zoom, high));
    }

    /** Ease the zoom to {@code target} over {@link #ZOOM_ANIMATION_MS}. UI thread. */
    private void animateZoomTo(float target) {
        if (Math.abs(target - zoomFactor) < 0.01f || overlay == null) {
            return;
        }
        // The step off 1x is the one that decides whether the code becomes
        // readable, so it runs noticeably shorter than a later refinement.
        boolean firstStep = !autoZoomed;
        autoZoomed = target > defaultZoom() * 1.01f;
        zoomAnimationMs = firstStep ? FIRST_ZOOM_ANIMATION_MS : ZOOM_ANIMATION_MS;
        zoomAnimationFrom = zoomFactor;
        zoomAnimationTo = target;
        zoomAnimationStart = SystemClock.uptimeMillis();
        zoomAnimating = true;
        markZoomChanged();
        overlay.removeCallbacks(zoomAnimationStep);
        overlay.postOnAnimation(zoomAnimationStep);
    }

    /** One animation frame: geometric interpolation reads as an even zoom speed. */
    private void stepZoomAnimation() {
        if (!zoomAnimating) {
            return;
        }
        float t = (SystemClock.uptimeMillis() - zoomAnimationStart) / (float) zoomAnimationMs;
        if (t >= 1f) {
            zoomAnimating = false;
            setZoom(zoomAnimationTo);
            markZoomChanged();
            maybeSwitchLens();
            return;
        }
        float eased = 1f - (1f - t) * (1f - t) * (1f - t);
        float ratio = zoomAnimationTo / zoomAnimationFrom;
        setZoom(zoomAnimationFrom * (float) Math.pow(ratio, eased));
        overlay.postOnAnimation(zoomAnimationStep);
    }

    private void cancelZoomAnimation() {
        zoomAnimating = false;
        if (overlay != null) {
            overlay.removeCallbacks(zoomAnimationStep);
        }
    }

    /** Restart the quiet timer and drop location hints until the new zoom has landed. */
    private void markZoomChanged() {
        long now = SystemClock.uptimeMillis();
        lastZoomChangeAt = now;
        zoomSettleUntil = now + (zoomAnimating ? zoomAnimationMs : 0) + ZOOM_SETTLE_MS;
    }

    // ----------------------------------------------------------- lens switch

    /**
     * How lens selection is served, in priority order.
     *
     * <p>Route 1 is always preferred: a logical multi-camera with a zoom-ratio
     * range hands over lenses inside the HAL. Route 2 reopens a separate
     * telephoto camera and is only available when the main camera has no
     * ratio-driven handover. There is deliberately no third route that opens
     * two physical cameras at once: that pairing is device-specific, runs both
     * sensors continuously, and is not guaranteed for our stream combination.
     */
    private enum LensRoute {
        /** Route 1: CONTROL_ZOOM_RATIO on the logical camera. */
        RATIO,
        /** Route 2: reopen a separate telephoto camera by id. */
        REOPEN,
        /** No lens beyond the main camera. */
        MAIN_ONLY,
    }

    /** The active route, resolved from the open camera's capabilities. */
    private LensRoute lensRoute() {
        if (teleCameraId == null) {
            // findTeleCamera clears the id when ratio mode owns the handover,
            // so this covers both "ratio" and "main camera only".
            return zoomRatioMode ? LensRoute.RATIO : LensRoute.MAIN_ONLY;
        }
        return LensRoute.REOPEN;
    }

    /**
     * Route 2 only: move to the separate telephoto camera once the zoom
     * reaches its ratio, and back to the main camera below
     * {@link #TELE_EXIT_FRACTION} of it. Runs only when a zoom settles (pinch
     * end, animation end, reset), because a switch reopens the camera.
     *
     * <p>If route 1 is active, this does nothing: the HAL owns the handover and
     * reopening a camera would only add a visible blip.
     */
    private void maybeSwitchLens() {
        if (lensRoute() != LensRoute.REOPEN || closing || failed || !resumed || camera == null
                || captureSession == null) {
            return;
        }
        boolean onTele = useTele;
        boolean wantTele = onTele
                ? zoomFactor >= teleRatio * TELE_EXIT_FRACTION
                : zoomFactor >= teleRatio;
        if (wantTele == onTele) {
            return;
        }
        Log.i(LOG_TAG, "switching to " + (wantTele ? "tele" : "main") + " camera");
        useTele = wantTele;
        lensSwitching = true;
        releaseCamera();
        openCameraIfReady();
    }

    /**
     * The tele camera failed to open or stream: forget it, go back to the
     * main camera at the current (clamped) zoom, and report success so the
     * caller does not close the scanner. UI thread only.
     */
    private boolean recoverFromTeleFailure() {
        if (!useTele || closing || failed || !resumed) {
            return false;
        }
        Log.i(LOG_TAG, "tele camera failed; back to the main camera");
        teleCameraId = null;
        useTele = false;
        lensSwitching = true;
        releaseCamera();
        lensBase = 1f;
        cameraMinZoom = mainMinZoom;
        cameraMaxZoom = mainMaxZoom;
        updateZoomLimits();
        zoomFactor = clampZoom(zoomFactor, minZoom, maxZoom);
        openCameraIfReady();
        return true;
    }

    /** Report a camera failure from any thread, trying the main camera first if on tele. */
    private void failCamera(String message) {
        runOnUiThread(() -> {
            if (!recoverFromTeleFailure()) {
                failScanner(message);
            }
        });
    }

    /**
     * Zero-allocation copy of the Y plane into a reusable direct ByteBuffer.
     */
    private static boolean lumaPlaneIntoBuffer(Image image, ByteBuffer dst) {
        Image.Plane plane = image.getPlanes()[0];
        ByteBuffer buffer = plane.getBuffer();
        int width = image.getWidth();
        int height = image.getHeight();
        int pixels = width * height;
        if (dst.capacity() < pixels) {
            return false;
        }
        int rowStride = plane.getRowStride();
        int pixelStride = plane.getPixelStride();
        int capacity = buffer.capacity();
        dst.clear();
        for (int y = 0; y < height; y++) {
            int rowStart = y * rowStride;
            if (rowStart >= capacity) {
                return false;
            }
            if (pixelStride == 1) {
                int count = Math.min(width, capacity - rowStart);
                if (count < width) {
                    return false;
                }
                ByteBuffer slice = buffer.duplicate();
                slice.position(rowStart);
                slice.limit(rowStart + count);
                dst.put(slice);
            } else {
                for (int x = 0; x < width; x++) {
                    int index = rowStart + x * pixelStride;
                    if (index >= capacity) {
                        return false;
                    }
                    dst.put(buffer.get(index));
                }
            }
        }
        return dst.position() == pixels;
    }

    // -------------------------------------------------------------- closing

    private void closeScanner() {
        if (closing) {
            return;
        }
        closing = true;
        releaseCamera();
        finish();
        overridePendingTransition(0, 0);
    }

    /**
     * Explain the failure in place, keep Cancel usable, and close after a
     * short delay so the user cannot get stranded on a dead camera.
     */
    private void failScanner(String message) {
        if (closing || failed) {
            return;
        }
        failed = true;
        Log.i(LOG_TAG, "failure=" + message);
        if (errorText != null) {
            errorText.setText(message);
            errorText.setVisibility(View.VISIBLE);
        }
        if (statusText != null) {
            statusText.setVisibility(View.GONE);
        }
        if (cancelButton != null) {
            cancelButton.setText("Close");
        }
        findViewById(android.R.id.content).postDelayed(this::closeScanner, FAILURE_CLOSE_MS);
    }

    /**
     * Drops the whole capture pipeline, newest generation first, so no open,
     * session or frame callback can install a handle after its attempt ended.
     * Idempotent; safe from onPause, onDestroy and every close path.
     */
    private synchronized void releaseCamera() {
        captureGeneration++;
        if (frameHandler != null) {
            frameHandler.removeCallbacks(applyZoom);
            frameHandler.removeCallbacks(applyFocus);
        }
        hasFocusPoint = false;
        previewTransformReady = false;
        if (overlay != null) {
            overlay.clearFocusRing();
        }
        requestBuilder = null;
        if (captureSession != null) {
            captureSession.close();
            captureSession = null;
        }
        if (camera != null) {
            camera.close();
            camera = null;
        }
        if (frameReader != null) {
            // Stop callbacks before the thread that runs them can be quit.
            frameReader.setOnImageAvailableListener(null, null);
        }
        if (frameThread != null) {
            frameThread.quitSafely();
            frameThread = null;
            frameHandler = null;
        }
        if (decodeThread != null) {
            decodeThread.quitSafely();
            decodeThread = null;
            decodeHandler = null;
        }
        // Closing the reader frees every image it handed out, so wait for a
        // decode that is reading one; a queued decode then sees the reader
        // gone and only closes its image.
        synchronized (imageLock) {
            if (frameReader != null) {
                frameReader.close();
                frameReader = null;
            }
        }
        if (previewSurface != null) {
            // The session and device are closed first, so no capture still
            // targets this surface; releasing here keeps a rotation from
            // leaking one native surface per reopen.
            previewSurface.release();
            previewSurface = null;
        }
        opening = false;
    }

    private final class PreviewListener implements TextureView.SurfaceTextureListener {
        @Override
        public void onSurfaceTextureAvailable(android.graphics.SurfaceTexture texture,
                int width, int height) {
            updatePreviewTransform();
            if (!openCameraIfReady()) {
                // The device may have opened before the surface existed.
                startSession(captureGeneration);
            }
        }

        @Override
        public boolean onSurfaceTextureDestroyed(android.graphics.SurfaceTexture texture) {
            releaseCamera();
            return true;
        }

        @Override
        public void onSurfaceTextureSizeChanged(android.graphics.SurfaceTexture texture,
                int width, int height) {
            updatePreviewTransform();
        }

        @Override
        public void onSurfaceTextureUpdated(android.graphics.SurfaceTexture texture) {
        }
    }

    /**
     * Rotate the camera buffer upright and fit the whole frame inside the
     * preview view, letterboxing the unused edges in black instead of cropping
     * or letting TextureView stretch it to the view bounds. A square QR then
     * stays square and remains fully visible.
     *
     * <p>Rotation direction: the buffer must turn clockwise by the display
     * angle minus the sensor mounting angle. Front cameras would also need a
     * horizontal mirror, which this activity does not apply: it prefers a back
     * camera ({@link #chooseScanCamera}) and opens another only as a last resort.
     */
    private void updatePreviewTransform() {
        if (preview == null || frameSize == null) {
            return;
        }
        int viewWidth = preview.getWidth();
        int viewHeight = preview.getHeight();
        if (viewWidth <= 0 || viewHeight <= 0) {
            return;
        }
        float bufferWidth = frameSize.getWidth();
        float bufferHeight = frameSize.getHeight();
        float centerX = bufferWidth / 2f;
        float centerY = bufferHeight / 2f;
        // The camera surface's natural orientation varies by device/HAL, so
        // use the saved rotation for the current display orientation. The
        // defaults cover this device; the gear button lets the user adjust.
        int rotation = previewRotation();
        float rotatedWidth = rotation % 180 == 0 ? bufferWidth : bufferHeight;
        float rotatedHeight = rotation % 180 == 0 ? bufferHeight : bufferWidth;
        // Fit (not fill): the limiting dimension fits exactly and the other
        // dimension is centred with black bars, so no part of the feed is
        // cropped away.
        float scale = Math.min(viewWidth / rotatedWidth, viewHeight / rotatedHeight);

        // Both operations preserve the buffer centre. Move that centre to the
        // view centre afterwards; using the unrotated buffer dimensions here
        // avoids the quarter-turn bounding-box offset.
        Matrix matrix = new Matrix();
        if (rotation == 0) {
            // The view is sized to the upright content's 4:3 / 3:4 shape
            // (PreviewTextureView), so the default texture mapping is
            // undistorted and centred. Keep a separate view->buffer scale for
            // tap-to-focus; it must not be applied to the TextureView on top
            // of the default mapping.
            Matrix logical = new Matrix();
            logical.setScale(viewWidth / bufferWidth, viewHeight / bufferHeight);
            previewMatrix.set(logical);
        } else {
            matrix.setRotate(rotation, centerX, centerY);
            matrix.postScale(scale, scale, centerX, centerY);
            matrix.postTranslate((viewWidth - bufferWidth) / 2f,
                    (viewHeight - bufferHeight) / 2f);
            previewMatrix.set(matrix);
        }
        previewTransformReady = true;
        preview.setTransform(matrix);
    }

    /**
     * Pinch to zoom. The zoom ratio (or crop region) applies to both the
     * preview and the analysis ImageReader, so zooming also gives the decoder
     * more pixels per QR module.
     *
     * <p>The zoom is the zoom at gesture start times the finger span relative
     * to the span at gesture start. {@link ScaleGestureDetector#getScaleFactor}
     * is not usable for that: once onScale returns true it is only the change
     * since the previous event (about 1.0 every time).
     */
    private final class ZoomGesture extends ScaleGestureDetector.SimpleOnScaleGestureListener {
        @Override
        public boolean onScaleBegin(ScaleGestureDetector detector) {
            if (!zoomAvailable() || maxZoom <= minZoom || detector.getCurrentSpan() <= 0f) {
                // No zoom control: zooming would only enlarge the preview while
                // the decoder kept seeing the unzoomed frame.
                return false;
            }
            zoomAtGestureStart = zoomFactor;
            spanAtGestureStart = detector.getCurrentSpan();
            // The user has taken the zoom over for this session.
            cancelZoomAnimation();
            autoZoomEnabled = false;
            autoZoomed = false;
            return true;
        }

        @Override
        public boolean onScale(ScaleGestureDetector detector) {
            setZoom(zoomAtGestureStart * detector.getCurrentSpan() / spanAtGestureStart);
            return true;
        }

        @Override
        public void onScaleEnd(ScaleGestureDetector detector) {
            updateZoomLabel();
            markZoomChanged();
            maybeSwitchLens();
        }
    }

    /** Clamp, show the current factor, and queue one zoom update on the camera thread. */
    private void setZoom(float zoom) {
        float clamped = clampZoom(zoom, minZoom, maxZoom);
        if (Math.abs(clamped - zoomFactor) < 0.001f) {
            return;
        }
        zoomFactor = clamped;
        updateZoomLabel();
        if (frameHandler != null) {
            frameHandler.removeCallbacks(applyZoom);
            frameHandler.post(applyZoom);
        }
    }

    /** The zoom to request from the open camera, in its own units and range. */
    private float cameraZoom() {
        return clampZoom(zoomFactor / lensBase, cameraMinZoom, cameraMaxZoom);
    }

    /**
     * Where every open (resume, retry or another camera) and a double-tap
     * land: 1x, or the ratio minimum if a camera's range starts above 1x.
     * A range below 1x (ultrawide handover) is reachable by pinching only.
     */
    private float defaultZoom() {
        return Math.max(1f, minZoom);
    }

    private void resetZoom() {
        zoomFactor = defaultZoom();
        zoomAtGestureStart = zoomFactor;
        updateZoomLabel();
    }

    private void updateZoomLabel() {
        if (zoomText == null) {
            return;
        }
        if (Math.abs(zoomFactor - 1f) <= 0.01f) {
            zoomText.setVisibility(View.GONE);
            return;
        }
        zoomText.setText(String.format(java.util.Locale.US,
                autoZoomed ? "%.1fx auto" : "%.1fx", zoomFactor));
        zoomText.setVisibility(View.VISIBLE);
    }

    /** True when the open camera has some zoom control the decoder also sees. */
    private boolean zoomAvailable() {
        return zoomRatioMode || (cropMaxZoom > 1f && activeArray != null);
    }

    /**
     * Put the current zoom on the builder. In ratio mode only CONTROL_ZOOM_RATIO
     * is set: if a request carries a crop region too, the crop wins and pins a
     * logical multi-camera to its current lens. A builder that rejects the key
     * drops this camera to the crop path for the rest of the session.
     *
     * @return false when the camera has no zoom control to apply
     */
    private boolean putZoom(CaptureRequest.Builder builder) {
        if (zoomRatioMode && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                setZoomRatio(builder, cameraZoom());
                return true;
            } catch (IllegalArgumentException rejected) {
                disableZoomRatio(captureGeneration, "zoom ratio rejected by the request builder");
            }
        }
        Rect crop = zoomCrop();
        if (crop == null || cropMaxZoom <= 1f) {
            return false;
        }
        builder.set(CaptureRequest.SCALER_CROP_REGION, crop);
        return true;
    }

    /** API 30+ only: the request key does not exist on older devices. */
    private static void setZoomRatio(CaptureRequest.Builder builder, float ratio) {
        builder.set(CaptureRequest.CONTROL_ZOOM_RATIO, ratio);
    }

    /**
     * Switch this camera to sensor-crop zoom for the rest of the session. Safe
     * from any thread; the UI-thread limits follow on the UI thread, and the
     * next open re-reads ratio support.
     */
    private void disableZoomRatio(int generation, String reason) {
        if (!zoomRatioMode || generation != captureGeneration) {
            // A stale frame thread must not switch off a newer camera's mode.
            return;
        }
        zoomRatioMode = false;
        Log.i(LOG_TAG, reason + "; falling back to sensor crop zoom");
        runOnUiThread(() -> applyCropZoomLimits(generation));
    }

    private void applyCropZoomLimits(int generation) {
        if (generation != captureGeneration || zoomRatioMode) {
            // A newer camera open re-enabled ratio mode; its limits stand.
            return;
        }
        cameraMinZoom = 1f;
        cameraMaxZoom = cropMaxZoom;
        if (lensBase <= 1f) {
            mainMinZoom = cameraMinZoom;
            mainMaxZoom = cameraMaxZoom;
        }
        updateZoomLimits();
        updateZoomHint();
        // Re-clamp into the crop range; a change re-issues the request.
        setZoom(zoomFactor);
        updateZoomLabel();
    }

    /**
     * Sensor crop for the current zoom, centred in the active array. The crop
     * region (like the metering regions in crop mode) is expressed relative
     * to the active array, whose own top-left is (0, 0), not the array's
     * left/top offset.
     */
    private Rect zoomCrop() {
        Rect array = activeArray;
        if (array == null) {
            return null;
        }
        int arrayWidth = array.width();
        int arrayHeight = array.height();
        float zoom = Math.max(1f, Math.min(zoomFactor / lensBase, cropMaxZoom));
        int width = clamp(Math.round(arrayWidth / zoom), 1, arrayWidth);
        int height = clamp(Math.round(arrayHeight / zoom), 1, arrayHeight);
        int left = (arrayWidth - width) / 2;
        int top = (arrayHeight - height) / 2;
        return new Rect(left, top, left + width, top + height);
    }

    /**
     * The box a focus tap is mapped into. With a crop, metering regions are in
     * pre-zoom active-array coordinates, so they follow the crop. With
     * CONTROL_ZOOM_RATIO the active array already stands for the zoomed field
     * of view, so the box is the whole array; using the crop there would pull
     * the focus point toward the centre a second time.
     */
    private Rect meteringFrame() {
        if (zoomRatioMode) {
            Rect array = activeArray;
            return array == null ? null : new Rect(0, 0, array.width(), array.height());
        }
        return zoomCrop();
    }

    /**
     * Put the latest zoom (and re-mapped focus regions) on the request builder
     * and re-issue the repeating request. Runs on the frame thread, as does
     * onConfigured, so a zoom that lands before the session is configured is
     * still on the builder when the first repeating request is built.
     */
    private void applyZoomToCamera() {
        CaptureRequest.Builder builder = requestBuilder;
        if (builder == null || frameHandler == null) {
            return;
        }
        if (!putZoom(builder)) {
            return;
        }
        // The stored point is a fraction of the last tapped view, so re-map it
        // into the frame the current zoom mode meters against.
        Rect frame = meteringFrame();
        if (frame != null) {
            updateMeteringRegions(builder, frame);
        }
        CameraCaptureSession session = captureSession;
        if (session != null) {
            reissueRequest(builder, session);
        }
    }

    /** Apply the last focus tap to the current zoom and re-issue the request. */
    private void applyFocusToCamera() {
        CaptureRequest.Builder builder = requestBuilder;
        CameraCaptureSession session = captureSession;
        if (builder == null || session == null || frameHandler == null) {
            return;
        }
        Rect frame = meteringFrame();
        if (frame == null || !updateMeteringRegions(builder, frame)) {
            return;
        }
        reissueRequest(builder, session);
        if (speedupCam && maxAfRegions > 0) {
            try {
                builder.set(CaptureRequest.CONTROL_AF_TRIGGER,
                        CameraMetadata.CONTROL_AF_TRIGGER_START);
                session.capture(builder.build(), null, frameHandler);
            } catch (CameraAccessException | IllegalStateException
                    | IllegalArgumentException error) {
                Log.i(LOG_TAG, "AF trigger failed: " + error.getClass().getSimpleName());
            } finally {
                builder.set(CaptureRequest.CONTROL_AF_TRIGGER,
                        CameraMetadata.CONTROL_AF_TRIGGER_IDLE);
            }
        }
    }

    /**
     * Focus where the user tapped: undo the complete preview transform to get
     * a point in the sensor-oriented buffer, then turn it into an AF/AE region.
     * The inversion already covers the preview rotation, so no rotation is
     * applied here.
     *
     * @param overlayX tap position in overlay (window-filling) coordinates
     */
    private void focusAt(float overlayX, float overlayY) {
        if (maxAfRegions <= 0 || maxAeRegions <= 0
                || frameSize == null || preview == null || !previewTransformReady) {
            return;
        }
        float viewX = overlayX - preview.getLeft();
        float viewY = overlayY - preview.getTop();
        if (viewX < 0 || viewY < 0 || viewX > preview.getWidth() || viewY > preview.getHeight()) {
            // A tap in the letterbox bars shows no camera content to focus on.
            return;
        }
        Matrix inverse = new Matrix();
        if (!previewMatrix.invert(inverse)) {
            return;
        }
        float[] point = {viewX, viewY};
        inverse.mapPoints(point);
        focusSensorX = clamp01(point[0] / frameSize.getWidth());
        focusSensorY = clamp01(point[1] / frameSize.getHeight());
        hasFocusPoint = true;
        if (overlay != null) {
            overlay.showFocusRing(overlayX, overlayY);
        }
        if (frameHandler != null) {
            frameHandler.removeCallbacks(applyFocus);
            frameHandler.post(applyFocus);
        }
    }

    /**
     * Preview rotation for the current display orientation. The default is
     * stored per display rotation because the camera surface's natural
     * orientation is device-specific; the gear control overrides it.
     */
    private int previewRotation() {
        int display = displayDegrees();
        int fallback = display == 90 ? 270 : display == 270 ? 90 : display;
        return getSharedPreferences(SCANNER_PREFS, MODE_PRIVATE)
                .getInt(ROTATION_KEY + display, fallback);
    }

    /** Cycle the preview by 90° and remember the choice for this orientation. */
    private void cyclePreviewRotation() {
        int display = displayDegrees();
        int next = (previewRotation() + 90) % 360;
        getSharedPreferences(SCANNER_PREFS, MODE_PRIVATE)
                .edit()
                .putInt(ROTATION_KEY + display, next)
                .apply();
        updatePreviewTransform();
        Toast.makeText(this, "Camera rotation " + next + " deg", Toast.LENGTH_SHORT).show();
    }

    private int displayDegrees() {
        switch (getWindowManager().getDefaultDisplay().getRotation()) {
            case Surface.ROTATION_90:
                return 90;
            case Surface.ROTATION_180:
                return 180;
            case Surface.ROTATION_270:
                return 270;
            default:
                return 0;
        }
    }

    /**
     * Set the AF/AE metering regions from the stored sensor point: about 10%
     * of the crop's shorter side, clamped inside the crop.
     *
     * @return false when no region can be set (no tap, or no region support)
     */
    private boolean updateMeteringRegions(CaptureRequest.Builder builder, Rect crop) {
        if (!hasFocusPoint || maxAfRegions <= 0 || maxAeRegions <= 0) {
            return false;
        }
        int side = Math.max(1, Math.round(Math.min(crop.width(), crop.height()) * 0.1f));
        int centerX = crop.left + Math.round(focusSensorX * crop.width());
        int centerY = crop.top + Math.round(focusSensorY * crop.height());
        int left = clamp(centerX - side / 2, crop.left, crop.right - side);
        int top = clamp(centerY - side / 2, crop.top, crop.bottom - side);
        MeteringRectangle region = new MeteringRectangle(
                left, top, side, side, MeteringRectangle.METERING_WEIGHT_MAX);
        builder.set(CaptureRequest.CONTROL_AF_REGIONS, new MeteringRectangle[] {region});
        builder.set(CaptureRequest.CONTROL_AE_REGIONS, new MeteringRectangle[] {region});
        return true;
    }

    private void reissueRequest(CaptureRequest.Builder builder, CameraCaptureSession session) {
        try {
            submitRepeating(session, builder);
        } catch (CameraAccessException | IllegalStateException
                | IllegalArgumentException error) {
            Log.i(LOG_TAG, "camera request update failed: "
                    + error.getClass().getSimpleName());
        }
    }

    /**
     * setRepeatingRequest, retried once on the crop path when the camera
     * advertises a zoom-ratio range but rejects the request carrying it.
     */
    private void submitRepeating(CameraCaptureSession session, CaptureRequest.Builder builder)
            throws CameraAccessException {
        try {
            session.setRepeatingRequest(builder.build(), null, frameHandler);
        } catch (IllegalArgumentException rejected) {
            CaptureRequest.Builder fallback = dropZoomRatio(builder);
            if (fallback == null) {
                throw rejected;
            }
            session.setRepeatingRequest(fallback.build(), null, frameHandler);
        }
    }

    /**
     * Replace a builder whose request was rejected while it carried
     * CONTROL_ZOOM_RATIO. A key cannot be removed from a builder, so a fresh
     * crop-path builder is published in its place. Frame thread only.
     *
     * @return the replacement, or null when ratio mode was not in play or the
     *     pipeline moved on (released or replaced) meanwhile
     */
    private CaptureRequest.Builder dropZoomRatio(CaptureRequest.Builder rejected) {
        if (!zoomRatioMode) {
            return null;
        }
        CameraDevice device;
        ImageReader reader;
        int generation;
        synchronized (this) {
            if (requestBuilder != rejected) {
                // The pipeline already moved on; leave the newer mode alone.
                return null;
            }
            generation = captureGeneration;
            device = camera;
            reader = frameReader;
        }
        disableZoomRatio(generation, "zoom ratio request rejected by the camera");
        if (device == null || reader == null || previewSurface == null) {
            return null;
        }
        try {
            CaptureRequest.Builder builder = newPreviewRequest(device, reader.getSurface());
            Rect frame = meteringFrame();
            if (frame != null) {
                updateMeteringRegions(builder, frame);
            }
            synchronized (this) {
                if (requestBuilder != rejected) {
                    return null;
                }
                requestBuilder = builder;
            }
            return builder;
        } catch (CameraAccessException | IllegalStateException error) {
            Log.i(LOG_TAG, "crop fallback request failed: " + error.getClass().getSimpleName());
            return null;
        }
    }

    private static float clamp01(float value) {
        return Math.max(0f, Math.min(value, 1f));
    }

    private static int clamp(int value, int min, int max) {
        return Math.max(min, Math.min(value, max));
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    /**
     * Scan target: a dimmed frame around a clear centre square. Pure chrome —
     * no decoded value is ever drawn or echoed here.
     */
    private static final class ScanOverlay extends View {
        private final Paint dim = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint border = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint bracket = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint focusRing = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Rect frame = new Rect();
        private final float focusRingRadius;
        private final Runnable hideFocusRing = () -> {
            focusVisible = false;
            invalidate();
        };
        private boolean focusVisible;
        private float focusCenterX;
        private float focusCenterY;

        ScanOverlay(Context context) {
            super(context);
            float density = context.getResources().getDisplayMetrics().density;
            float stroke = 3f * density;
            dim.setColor(Color.argb(0xaa, 0, 0, 0));
            border.setColor(Color.argb(0x55, 0xff, 0xff, 0xff));
            border.setStyle(Paint.Style.STROKE);
            border.setStrokeWidth(stroke);
            bracket.setColor(Color.WHITE);
            bracket.setStyle(Paint.Style.STROKE);
            bracket.setStrokeWidth(stroke * 1.5f);
            focusRing.setColor(Color.WHITE);
            focusRing.setStyle(Paint.Style.STROKE);
            focusRing.setStrokeWidth(2f * density);
            focusRingRadius = 48f * density;
        }

        /** Show the tap ring, then hide it after the short feedback delay. */
        void showFocusRing(float x, float y) {
            focusCenterX = x;
            focusCenterY = y;
            focusVisible = true;
            removeCallbacks(hideFocusRing);
            postDelayed(hideFocusRing, FOCUS_RING_MS);
            invalidate();
        }

        void clearFocusRing() {
            removeCallbacks(hideFocusRing);
            focusVisible = false;
            invalidate();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            int width = getWidth();
            int height = getHeight();
            int side = Math.round(Math.min(width, height) * 0.7f);
            int left = (width - side) / 2;
            int top = (height - side) / 2;
            frame.set(left, top, left + side, top + side);
            canvas.drawRect(0, 0, width, frame.top, dim);
            canvas.drawRect(0, frame.top, frame.left, frame.bottom, dim);
            canvas.drawRect(frame.right, frame.top, width, frame.bottom, dim);
            canvas.drawRect(0, frame.bottom, width, height, dim);
            canvas.drawRect(frame, border);
            int arm = side / 6;
            for (int corner = 0; corner < 4; corner++) {
                int x = (corner == 0 || corner == 3) ? frame.left : frame.right;
                int y = (corner < 2) ? frame.top : frame.bottom;
                int xDir = (x == frame.left) ? 1 : -1;
                int yDir = (y == frame.top) ? 1 : -1;
                canvas.drawLine(x, y, x + xDir * arm, y, bracket);
                canvas.drawLine(x, y, x, y + yDir * arm, bracket);
            }
            if (focusVisible) {
                canvas.drawCircle(focusCenterX, focusCenterY, focusRingRadius, focusRing);
            }
        }
    }

    /**
     * Preview view locked to the camera's 4:3 aspect so it cannot stretch.
     *
     * <p>The camera pipeline already turns the 4:3 sensor buffer upright for
     * the device's natural (portrait) orientation, so in portrait the content
     * reaching the TextureView is 3:4. A landscape 4:3 view would squash it
     * horizontally (a square showing as a wide rectangle), so the view's
     * shape follows the display orientation and is capped to the space
     * available.
     */
    private static final class PreviewTextureView extends TextureView {
        PreviewTextureView(android.content.Context context) {
            super(context);
        }

        @Override
        protected void onMeasure(int widthSpec, int heightSpec) {
            boolean portrait = getResources().getConfiguration().orientation
                    != Configuration.ORIENTATION_LANDSCAPE;
            // Height per unit width: 4:3 portrait content is taller than wide.
            float heightPerWidth = portrait ? 4f / 3f : 3f / 4f;
            int width = MeasureSpec.getSize(widthSpec);
            int height = Math.round(width * heightPerWidth);
            int maxHeight = MeasureSpec.getSize(heightSpec);
            if (MeasureSpec.getMode(heightSpec) != MeasureSpec.UNSPECIFIED
                    && maxHeight > 0 && height > maxHeight) {
                height = maxHeight;
                width = Math.round(height / heightPerWidth);
            }
            setMeasuredDimension(width, height);
        }
    }
}