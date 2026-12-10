package com.apprewrite.npgo;

import android.app.Notification;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.Build;

/**
 * AlarmManager target for an IPL lesson reminder.
 *
 * <p>This receiver is declared in the manifest, so Android can deliver the
 * alarm when the app is backgrounded or its process was killed. It never reads
 * the schedule or the network: the notification text was fixed by Rust when the
 * schedule was loaded.
 */
public final class IplReminderReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        if (context == null || intent == null) {
            return;
        }
        int id = intent.getIntExtra(IplNotificationScheduler.EXTRA_ID, 0);
        String title = intent.getStringExtra(IplNotificationScheduler.EXTRA_TITLE);
        String body = intent.getStringExtra(IplNotificationScheduler.EXTRA_BODY);
        if (id <= 0 || title == null || title.isEmpty() || body == null || body.isEmpty()) {
            return;
        }
        // The permission can be revoked after the alarm was scheduled.
        if (!IplNotificationScheduler.canPostNotifications(context)) {
            return;
        }
        IplNotificationScheduler.ensureChannel(context);

        Intent openApp = new Intent(context, MainActivity.class);
        openApp.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent contentIntent = PendingIntent.getActivity(
                context,
                id,
                openApp,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        Notification.Builder builder;
        if (Build.VERSION.SDK_INT >= 26) {
            builder = new Notification.Builder(context, IplNotificationScheduler.CHANNEL_ID);
        } else {
            builder = new Notification.Builder(context);
        }
        builder.setSmallIcon(android.R.drawable.ic_dialog_info)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(new Notification.BigTextStyle().bigText(body))
                .setCategory(Notification.CATEGORY_REMINDER)
                .setAutoCancel(true)
                .setContentIntent(contentIntent);

        NotificationManager manager =
                (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager != null) {
            manager.notify(id, builder.build());
        }
    }
}
