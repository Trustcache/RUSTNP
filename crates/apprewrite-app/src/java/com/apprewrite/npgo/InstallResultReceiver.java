package com.apprewrite.npgo;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.util.Log;

/**
 * Receives the PackageInstaller result for an in-app update. The system
 * delivers the install-confirmation activity through this receiver instead of
 * showing it, so it must be launched here or the session waits forever.
 */
public final class InstallResultReceiver extends BroadcastReceiver {
    public static final String ACTION_INSTALL_RESULT =
        "com.apprewrite.npgo.INSTALL_RESULT";
    public static final String EXTRA_SESSION_ID = "session_id";
    private static final String TAG = "AppRewriteStartup";

    @Override
    public void onReceive(Context context, Intent intent) {
        int status = intent.getIntExtra(
            PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        String message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
        int session = intent.getIntExtra(EXTRA_SESSION_ID, -1);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Log.i(TAG, "update install awaiting user confirmation, session " + session);
            Intent confirm = intent.getParcelableExtra(Intent.EXTRA_INTENT);
            if (confirm != null) {
                confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                context.startActivity(confirm);
            } else {
                Log.w(TAG, "no confirmation intent for session " + session);
            }
        } else if (status == PackageInstaller.STATUS_SUCCESS) {
            Log.i(TAG, "update install succeeded, session " + session);
        } else {
            Log.w(TAG, "update install failed, status " + status
                + ", session " + session + ", message " + message);
        }
    }
}
