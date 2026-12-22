package io.github.efdahua;

import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.provider.MediaStore;
import android.system.ErrnoException;
import android.system.Os;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.Toast;
import java.io.File;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.Arrays;

/** The window. What it shows is in the Rust crate dh-android. */
public class MainActivity extends NativeActivity {
    private boolean visible;

    @Override
    protected void onCreate(Bundle state) {
        if (BuildConfig.DEBUG) {
            pass("SIMULATOR_PORT");
            pass("SIMULATOR_PASSWORD");
            pass("UPDATE_SERVER");
        }
        super.onCreate(state);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            // Beside the camera too. Slint says where it is, and the app keeps controls away.
            WindowManager.LayoutParams window = getWindow().getAttributes();
            window.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            getWindow().setAttributes(window);
        }
        // NativeActivity has just set its own choice, which opens the keyboard of a TV
        // at the start.
        getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN
                | WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        // Slint's own view always looks like a text field. While it has the focus, the
        // keyboard of a TV opens at the press of a button, so that this view has it
        // until there is something to type.
        View content = this.<ViewGroup>findViewById(android.R.id.content).getChildAt(0);
        content.setFocusable(true);
        content.setFocusableInTouchMode(true);
        content.requestFocus();
    }

    @Override
    protected void onStart() {
        super.onStart();
        noteVisible(true);
    }

    @Override
    protected void onStop() {
        super.onStop();
        noteVisible(false);
    }

    // The methods from here to the next comment are called from activity.rs, on any thread.

    /** Show a web page, or a picture or video of the gallery. */
    void open(String what) {
        Uri uri = Uri.parse(what);
        Intent intent;
        if ("http".equals(uri.getScheme())) {
            // The page of a device. While another app is in front, Android may halt this
            // one, and with it the way to the device.
            intent = new Intent(this, WebActivity.class).setData(uri);
        } else {
            intent = new Intent(Intent.ACTION_VIEW, uri).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        }
        try {
            startActivity(intent);
        } catch (ActivityNotFoundException e) {
            // Many TVs have no browser.
            runOnUiThread(() -> Toast.makeText(this, "No app on this device can open this", Toast.LENGTH_LONG).show());
        }
    }

    /** Move a file to the gallery. Returns its address there, or nothing if it has none. */
    String publish(String path) throws IOException {
        File file = new File(path);
        boolean video = path.endsWith(".mp4");
        String folder = video ? Environment.DIRECTORY_MOVIES : Environment.DIRECTORY_PICTURES;
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            // The gallery would need a permission there, so it stays in the app's own folder.
            File own = new File(getExternalFilesDir(folder), file.getName());
            Files.copy(file.toPath(), own.toPath(), StandardCopyOption.REPLACE_EXISTING);
            Files.delete(file.toPath());
            return "";
        }
        ContentValues about = new ContentValues();
        about.put(MediaStore.MediaColumns.DISPLAY_NAME, file.getName());
        about.put(MediaStore.MediaColumns.MIME_TYPE, video ? "video/mp4" : "image/png");
        about.put(MediaStore.MediaColumns.RELATIVE_PATH, folder + "/ef-dahua");
        about.put(MediaStore.MediaColumns.IS_PENDING, 1);
        ContentResolver gallery = getContentResolver();
        Uri uri = gallery.insert(video ? MediaStore.Video.Media.EXTERNAL_CONTENT_URI
                : MediaStore.Images.Media.EXTERNAL_CONTENT_URI, about);
        if (uri == null) throw new IOException("the gallery is not available");
        try (OutputStream out = gallery.openOutputStream(uri)) {
            Files.copy(file.toPath(), out);
        } catch (IOException | RuntimeException e) {
            gallery.delete(uri, null, null);
            throw e;
        }
        about.clear();
        about.put(MediaStore.MediaColumns.IS_PENDING, 0);
        gallery.update(uri, about, null, null);
        Files.delete(file.toPath());
        return uri.toString();
    }

    void keepAwake(boolean on) {
        int flag = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON;
        runOnUiThread(() -> getWindow().setFlags(on ? flag : 0, flag));
    }

    void hideBars(boolean on) {
        runOnUiThread(() -> {
            View view = getWindow().getDecorView();
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                WindowInsetsController bars = view.getWindowInsetsController();
                bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                if (on) bars.hide(WindowInsets.Type.systemBars());
                else bars.show(WindowInsets.Type.systemBars());
                return;
            }
            int hidden = View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY;
            int now = view.getSystemUiVisibility();
            view.setSystemUiVisibility(on ? now | hidden : now & ~hidden);
        });
    }

    boolean isTelevision() {
        return getPackageManager().hasSystemFeature(PackageManager.FEATURE_LEANBACK);
    }

    /** The hardware decoder for a kind of video, or nothing. */
    String decoder(String kind) {
        for (MediaCodecInfo codec : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            String name = codec.getName();
            boolean hardware = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q ? codec.isHardwareAccelerated()
                    : !name.startsWith("OMX.google.") && !name.startsWith("c2.android.");
            // The secure ones are for protected films only.
            if (codec.isEncoder() || !hardware || name.endsWith(".secure")) continue;
            if (Arrays.asList(codec.getSupportedTypes()).contains(kind)) return name;
        }
        return "";
    }

    /** Install a new version of the app. Returns nothing, also when the user refuses. */
    String install(String path) throws IOException, InterruptedException {
        Installer.install(this, new File(path));
        return "";
    }

    void putAway() {
        runOnUiThread(() -> moveTaskToBack(true));
    }

    private synchronized void noteVisible(boolean on) {
        visible = on;
        notifyAll();
    }

    synchronized void awaitVisible() throws InterruptedException {
        while (!visible) wait();
    }

    /** Hand an option of the start to the Rust side. */
    private void pass(String name) {
        String value = getIntent().getStringExtra(name);
        if (value == null) return;
        try {
            Os.setenv(name, value, true);
        } catch (ErrnoException e) {
            throw new IllegalStateException(e);
        }
    }
}
