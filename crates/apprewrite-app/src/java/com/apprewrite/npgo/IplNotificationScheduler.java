package com.apprewrite.npgo;

import android.Manifest;
import android.app.Activity;
import android.app.AlarmManager;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.HashSet;
import java.util.Set;

/**
 * Replaces the pending IPL lesson alarms with the plan Rust computed.
 *
 * <p>Rust owns which lessons qualify, the reminder time and the notification
 * text; this class only translates that plan to Android. The alarm set is
 * replaced atomically: every previously scheduled id is cancelled first, so a
 * shorter schedule, a refresh or an empty reply can never leave a duplicate
 * or stale notification.
 *
 * <p>Exact alarms use {@link AlarmManager#setExactAndAllowWhileIdle} when the
 * app has the special access; without it {@link AlarmManager#setAndAllowWhileIdle}
 * may delay the alarm (Doze, batching, low battery), so a reminder can arrive
 * after the lesson starts. That limitation is deliberate; no exact-alarm
 * access is assumed.
 */
final class IplNotificationScheduler {
    static final String CHANNEL_ID = "ipl_lessons";
    static final String EXTRA_ID = "com.apprewrite.npgo.extra.IPL_ID";
    static final String EXTRA_TITLE = "com.apprewrite.npgo.extra.IPL_TITLE";
    static final String EXTRA_BODY = "com.apprewrite.npgo.extra.IPL_BODY";

    private static final String ACTION_REMINDER = "com.apprewrite.npgo.IPL_REMINDER";
    private static final String ALARM_URI_PREFIX = "apprewrite-ipl://reminder/";
    private static final String PREFS = "apprewrite_ipl_reminders";
    private static final String KEY_IDS = "scheduled_ids";
    private static final String KEY_PERMISSION_ASKED = "permission_asked";
    private static final int PERMISSION_REQUEST = 4107;

    private IplNotificationScheduler() {}

    /** Parse Rust's JSON plan and install it, cancelling the previous set. */
    static void schedule(Activity activity, String payload) {
        Context context = activity.getApplicationContext();
        ensureChannel(context);
        AlarmManager alarms =
                (AlarmManager) context.getSystemService(Context.ALARM_SERVICE);
        if (alarms == null) {
            // Nothing can be scheduled; keep the previous ids so a later call
            // can still cancel them instead of leaking alarms.
            return;
        }

        Set<Integer> previous = loadIds(context);
        for (int id : previous) {
            cancelPendingIntent(context, alarms, id);
        }

        Set<Integer> next = new HashSet<>();
        boolean exact = canScheduleExact(alarms);
        try {
            JSONArray rows = new JSONArray(payload == null ? "[]" : payload);
            for (int index = 0; index < rows.length(); index++) {
                JSONObject row = rows.optJSONObject(index);
                if (row == null) {
                    continue;
                }
                int id = row.optInt("requestCode", 0);
                long triggerAtMillis = row.optLong("triggerAtMillis", 0L);
                String title = row.optString("title", "");
                String body = row.optString("body", "");
                if (id <= 0 || triggerAtMillis <= 0L
                        || title.isEmpty() || body.isEmpty()) {
                    continue;
                }
                if (!next.add(id)) {
                    continue;
                }
                scheduleAlarm(
                        alarms,
                        triggerAtMillis,
                        reminderIntent(context, id, title, body),
                        exact);
            }
        } catch (JSONException ignored) {
            // A malformed replacement must not undo the cancellation above;
            // the ids actually installed are stored below for the next call.
        }
        saveIds(context, next);
    }

    /** Cancel every alarm and posted IPL notification installed by this app. */
    static void cancelAll(Activity activity) {
        Context context = activity.getApplicationContext();
        AlarmManager alarms =
                (AlarmManager) context.getSystemService(Context.ALARM_SERVICE);
        NotificationManager notifications =
                (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        for (int id : loadIds(context)) {
            if (alarms != null) {
                cancelPendingIntent(context, alarms, id);
            }
            if (notifications != null) {
                // A reminder may already be in the shade. Sign-out must not
                // let the next student see the previous student's lesson.
                notifications.cancel(id);
            }
        }
        saveIds(context, new HashSet<Integer>());
    }

    /**
     * Request POST_NOTIFICATIONS at most once per install. A denial is not
     * re-prompted on every schedule refresh; the user can grant it later in
     * system settings, after which the already-installed alarms start posting.
     */
    static void requestPermissionIfNeeded(Activity activity) {
        if (Build.VERSION.SDK_INT < 33 || activity == null || activity.isFinishing()) {
            return;
        }
        if (activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                == PackageManager.PERMISSION_GRANTED) {
            return;
        }
        SharedPreferences preferences = preferences(activity);
        if (preferences.getBoolean(KEY_PERMISSION_ASKED, false)) {
            return;
        }
        preferences.edit().putBoolean(KEY_PERMISSION_ASKED, true).apply();
        // NativeActivity's Rust loop runs off the Android UI thread; request
        // from the Activity's own thread so the system dialog is legal.
        activity.runOnUiThread(() -> {
            if (!activity.isFinishing() && !activity.isDestroyed()) {
                activity.requestPermissions(
                        new String[] {Manifest.permission.POST_NOTIFICATIONS},
                        PERMISSION_REQUEST);
            }
        });
    }

    /** The receiver checks this immediately before posting. */
    static boolean canPostNotifications(Context context) {
        return Build.VERSION.SDK_INT < 33
                || context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        == PackageManager.PERMISSION_GRANTED;
    }

    /** NotificationChannel is required on O+; creating it twice is a no-op. */
    static void ensureChannel(Context context) {
        if (Build.VERSION.SDK_INT < 26) {
            return;
        }
        NotificationManager manager =
                (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager == null || manager.getNotificationChannel(CHANNEL_ID) != null) {
            return;
        }
        NotificationChannel channel = new NotificationChannel(
                CHANNEL_ID,
                "IPL lesson reminders",
                NotificationManager.IMPORTANCE_DEFAULT);
        channel.setDescription("Reminds you 30 minutes before an upcoming IPL lesson.");
        manager.createNotificationChannel(channel);
    }

    private static boolean canScheduleExact(AlarmManager alarms) {
        return Build.VERSION.SDK_INT < 31 || alarms.canScheduleExactAlarms();
    }

    private static void scheduleAlarm(
            AlarmManager alarms,
            long triggerAtMillis,
            PendingIntent pending,
            boolean exact) {
        if (exact) {
            try {
                alarms.setExactAndAllowWhileIdle(
                        AlarmManager.RTC_WAKEUP, triggerAtMillis, pending);
                return;
            } catch (SecurityException ignored) {
                // Access can be revoked between canScheduleExactAlarms() and
                // this call. Use the documented inexact path below.
            }
        }
        alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, triggerAtMillis, pending);
    }

    private static PendingIntent reminderIntent(
            Context context, int id, String title, String body) {
        Intent intent = new Intent(context, IplReminderReceiver.class);
        intent.setAction(ACTION_REMINDER);
        intent.setData(Uri.parse(ALARM_URI_PREFIX + id));
        intent.putExtra(EXTRA_ID, id);
        intent.putExtra(EXTRA_TITLE, title);
        intent.putExtra(EXTRA_BODY, body);
        return PendingIntent.getBroadcast(
                context,
                id,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private static void cancelPendingIntent(Context context, AlarmManager alarms, int id) {
        Intent intent = new Intent(context, IplReminderReceiver.class);
        intent.setAction(ACTION_REMINDER);
        intent.setData(Uri.parse(ALARM_URI_PREFIX + id));
        PendingIntent pending = PendingIntent.getBroadcast(
                context,
                id,
                intent,
                PendingIntent.FLAG_NO_CREATE | PendingIntent.FLAG_IMMUTABLE);
        if (pending != null) {
            alarms.cancel(pending);
            pending.cancel();
        }
    }

    private static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    private static Set<Integer> loadIds(Context context) {
        Set<Integer> ids = new HashSet<>();
        String stored = preferences(context).getString(KEY_IDS, "");
        if (stored == null || stored.isEmpty()) {
            return ids;
        }
        for (String piece : stored.split(",")) {
            try {
                int id = Integer.parseInt(piece.trim());
                if (id > 0) {
                    ids.add(id);
                }
            } catch (NumberFormatException ignored) {
                // A corrupted entry is dropped; the rest still cancel.
            }
        }
        return ids;
    }

    private static void saveIds(Context context, Set<Integer> ids) {
        StringBuilder stored = new StringBuilder();
        for (int id : ids) {
            if (stored.length() > 0) {
                stored.append(',');
            }
            stored.append(id);
        }
        preferences(context).edit().putString(KEY_IDS, stored.toString()).apply();
    }
}
