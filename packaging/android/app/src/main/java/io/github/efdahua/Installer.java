package io.github.efdahua;

import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.os.Build;
import java.io.File;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;

/**
 * Installs a new version of this app. The system asks the user first, and refuses a file
 * that was signed with another key. Not exported, so that only the system's answers come in.
 */
public class Installer extends BroadcastReceiver {
    private static final BlockingQueue<Intent> answers = new LinkedBlockingQueue<>();

    @Override
    public void onReceive(Context context, Intent answer) {
        answers.add(answer);
    }

    /** Waits for the user. Returns when they have refused; after a success, Android ends the app. */
    static void install(MainActivity activity, File file) throws IOException, InterruptedException {
        PackageInstaller installer = activity.getPackageManager().getPackageInstaller();
        for (PackageInstaller.SessionInfo old : installer.getMySessions()) {
            installer.abandonSession(old.getSessionId()); // was never answered
        }
        PackageInstaller.SessionParams kind =
                new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        kind.setAppPackageName(activity.getPackageName());
        kind.setSize(file.length());
        int id = installer.createSession(kind);
        try (PackageInstaller.Session session = installer.openSession(id)) {
            try (OutputStream out = session.openWrite("app", 0, file.length())) {
                Files.copy(file.toPath(), out);
                session.fsync(out);
            }
            // The question cannot be shown while another app is in front.
            activity.awaitVisible();
            answers.clear();
            // The system adds its answer, which it could not do otherwise.
            int change = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ? PendingIntent.FLAG_MUTABLE : 0;
            Intent back = new Intent(activity, Installer.class);
            session.commit(PendingIntent.getBroadcast(activity, id, back,
                    PendingIntent.FLAG_UPDATE_CURRENT | change).getIntentSender());
        }
        while (true) {
            Intent answer = answers.take();
            if (answer.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, id) != id) continue;
            switch (answer.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
                case PackageInstaller.STATUS_PENDING_USER_ACTION:
                    activity.startActivity(answer.<Intent>getParcelableExtra(Intent.EXTRA_INTENT));
                    break;
                case PackageInstaller.STATUS_SUCCESS:
                case PackageInstaller.STATUS_FAILURE_ABORTED:
                    return;
                case PackageInstaller.STATUS_FAILURE_CONFLICT:
                    throw new IOException("this copy of the app comes from somewhere else; remove it first");
                case PackageInstaller.STATUS_FAILURE_STORAGE:
                    throw new IOException("there is not enough free space");
                case PackageInstaller.STATUS_FAILURE_INCOMPATIBLE:
                    throw new IOException("it does not run on this device");
                case PackageInstaller.STATUS_FAILURE_BLOCKED:
                    throw new IOException("this device does not allow it");
                default:
                    throw new IOException("Android refused the file");
            }
        }
    }
}
