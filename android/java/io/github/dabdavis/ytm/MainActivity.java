package io.github.dabdavis.ytm;

import android.Manifest;
import android.app.AlertDialog;
import android.app.NativeActivity;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.Settings;
import android.text.InputType;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.Toast;
import java.io.FileInputStream;
import java.io.InputStream;
import java.io.OutputStream;

/**
 * The window: Rust's (libytm_android.so) in a NativeActivity. Rust calls
 * the public methods here (through JNI, from its own threads).
 */
public class MainActivity extends NativeActivity {
    static {
        // Loaded here too (NativeActivity loads it its own way) so Native's
        // methods are found.
        System.loadLibrary("ytm_android");
    }

    private String pendingUpdate;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (Build.VERSION.SDK_INT >= 30) {
            // Draw under the system bars and tell Rust how tall they are.
            getWindow().setDecorFitsSystemWindows(false);
            getWindow().getDecorView().setOnApplyWindowInsetsListener((v, insets) -> {
                Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                float d = getResources().getDisplayMetrics().density;
                Native.insets(bars.top / d, bars.bottom / d);
                return v.onApplyWindowInsets(insets);
            });
        }
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            // For the media notification (play/pause on the lock screen).
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        // Back from "Install unknown apps": install the update now.
        if (pendingUpdate != null && Build.VERSION.SDK_INT >= 26 && getPackageManager().canRequestPackageInstalls()) {
            String p = pendingUpdate;
            pendingUpdate = null;
            installUpdate(p);
        }
    }

    /** Google's sign-in page in a web view (LoginActivity). */
    public void signIn() {
        runOnUiThread(() -> startActivity(new Intent(this, LoginActivity.class)));
    }

    /** A search box with the system keyboard; the answer goes to Native.search. */
    public void askSearch(String current) {
        runOnUiThread(() -> {
            EditText field = new EditText(this);
            field.setSingleLine(true);
            field.setInputType(InputType.TYPE_CLASS_TEXT);
            field.setImeOptions(EditorInfo.IME_ACTION_SEARCH);
            field.setText(current);
            field.selectAll();
            AlertDialog dialog = new AlertDialog.Builder(this)
                    .setTitle("Search songs")
                    .setView(field)
                    .setPositiveButton("Search", (d, w) -> Native.search(field.getText().toString()))
                    .setNegativeButton("Cancel", null)
                    .create();
            field.setOnEditorActionListener((v, action, ev) -> {
                if (action == EditorInfo.IME_ACTION_SEARCH) {
                    Native.search(field.getText().toString());
                    dialog.dismiss();
                    return true;
                }
                return false;
            });
            dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
            dialog.show();
            field.requestFocus();
        });
    }

    /** Something is playing: the media service keeps it going in the background. */
    public void setPlaying(boolean on) {
        Intent i = new Intent(this, PlaybackService.class);
        try {
            if (on) {
                startForegroundService(i);
            } else {
                stopService(i);
            }
        } catch (RuntimeException e) {
            // Not allowed from the background (Android 12+); the next start tries again.
        }
    }

    /** Hands a downloaded update to Android's installer, which asks the user. */
    public void installUpdate(String path) {
        runOnUiThread(() -> {
            if (!getPackageManager().canRequestPackageInstalls()) {
                // Once: allow ytm to install apps (its own updates).
                pendingUpdate = path;
                Toast.makeText(this, "Allow ytm to install its updates", Toast.LENGTH_LONG).show();
                startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + getPackageName())));
                return;
            }
            try {
                PackageInstaller pi = getPackageManager().getPackageInstaller();
                PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
                int id = pi.createSession(params);
                try (PackageInstaller.Session s = pi.openSession(id)) {
                    try (InputStream in = new FileInputStream(path); OutputStream out = s.openWrite("ytm.apk", 0, -1)) {
                        byte[] buf = new byte[1 << 16];
                        int n;
                        while ((n = in.read(buf)) > 0) {
                            out.write(buf, 0, n);
                        }
                        s.fsync(out);
                    }
                    Intent done = new Intent(this, InstallReceiver.class);
                    int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
                    s.commit(PendingIntent.getBroadcast(this, id, done, flags).getIntentSender());
                }
            } catch (Exception e) {
                Native.installStatus("Update failed: " + e.getMessage());
            }
        });
    }
}
