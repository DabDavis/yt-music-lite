package io.github.dabdavis.ytm;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.drawable.Icon;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;

/**
 * Keeps ytm playing in the background (a foreground service) and shows the
 * media notification: the song, its art, previous / play-pause / next, on
 * the lock screen too. The music itself is Rust's; this asks it what is
 * playing (Native.state) every second and passes the buttons on.
 */
public class PlaybackService extends Service {
    private static final String CHANNEL = "playback";
    private static final int ID = 1;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private MediaSession session;
    private String shown = null;
    private String artUrl = "";
    private Bitmap art;

    private final Runnable tick = new Runnable() {
        @Override
        public void run() {
            update();
            handler.postDelayed(this, 1000);
        }
    };

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        NotificationChannel ch = new NotificationChannel(CHANNEL, "Playing", NotificationManager.IMPORTANCE_LOW);
        ch.setShowBadge(false);
        nm.createNotificationChannel(ch);
        session = new MediaSession(this, "ytm");
        session.setCallback(new MediaSession.Callback() {
            @Override public void onPlay() { Native.command(3); update(); }
            @Override public void onPause() { Native.command(4); update(); }
            @Override public void onSkipToNext() { Native.command(1); }
            @Override public void onSkipToPrevious() { Native.command(2); }
            @Override public void onSeekTo(long pos) { Native.seek(pos); }
        });
        session.setActive(true);
        Notification n = build("ytm", "", false);
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } else {
            startForeground(ID, n);
        }
        handler.post(tick);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String a = intent != null ? intent.getAction() : null;
        if ("toggle".equals(a)) Native.command(0);
        else if ("next".equals(a)) Native.command(1);
        else if ("prev".equals(a)) Native.command(2);
        if (a != null) handler.postDelayed(this::update, 150);
        return START_NOT_STICKY;
    }

    private PendingIntent action(String name, int code) {
        Intent i = new Intent(this, PlaybackService.class).setAction(name);
        return PendingIntent.getService(this, code, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    private int drawable(String name) {
        return getResources().getIdentifier(name, "drawable", getPackageName());
    }

    private Notification build(String title, String artist, boolean playing) {
        Intent open = new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent content = PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder b = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(drawable("ic_note"))
                .setContentTitle(title)
                .setContentText(artist)
                .setContentIntent(content)
                .setOngoing(playing)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setStyle(new Notification.MediaStyle().setMediaSession(session.getSessionToken()).setShowActionsInCompactView(0, 1, 2))
                .addAction(new Notification.Action.Builder(Icon.createWithResource(this, drawable("ic_prev")), "Previous", action("prev", 1)).build())
                .addAction(new Notification.Action.Builder(Icon.createWithResource(this, drawable(playing ? "ic_pause" : "ic_play")), playing ? "Pause" : "Play", action("toggle", 2)).build())
                .addAction(new Notification.Action.Builder(Icon.createWithResource(this, drawable("ic_next")), "Next", action("next", 3)).build());
        if (art != null) b.setLargeIcon(art);
        return b.build();
    }

    private void update() {
        String s = Native.state();
        if (s.isEmpty()) {
            if (shown != null && !shown.isEmpty()) stopSelf();
            shown = s;
            return;
        }
        String[] f = s.split("\t", -1);
        if (f.length < 6) return;
        String title = f[0], artist = f[1], url = f[5];
        boolean playing = f[2].equals("1");
        long pos = Long.parseLong(f[3]), dur = Long.parseLong(f[4]);
        if (!url.equals(artUrl)) {
            artUrl = url;
            art = null;
            loadArt(url);
        }
        session.setPlaybackState(new PlaybackState.Builder()
                .setActions(PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE | PlaybackState.ACTION_PLAY_PAUSE
                        | PlaybackState.ACTION_SKIP_TO_NEXT | PlaybackState.ACTION_SKIP_TO_PREVIOUS | PlaybackState.ACTION_SEEK_TO)
                .setState(playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED, pos, playing ? 1f : 0f)
                .build());
        // The notification itself only when the song, its art or play/pause changes.
        String key = title + "\t" + artist + "\t" + playing + "\t" + (art != null) + "\t" + dur;
        if (key.equals(shown)) return;
        shown = key;
        MediaMetadata.Builder m = new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, dur);
        if (art != null) m.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, art);
        session.setMetadata(m.build());
        getSystemService(NotificationManager.class).notify(ID, build(title, artist, playing));
    }

    private void loadArt(String url) {
        if (url.isEmpty()) return;
        // Music thumbnails (googleusercontent) take a size suffix.
        int i = url.lastIndexOf("=w");
        String u = (i > 0 && url.contains("googleusercontent.com")) ? url.substring(0, i) + "=w512-h512-l90-rj" : url;
        new Thread(() -> {
            try {
                HttpURLConnection c = (HttpURLConnection) new URL(u).openConnection();
                c.setConnectTimeout(10000);
                c.setReadTimeout(10000);
                try (InputStream in = c.getInputStream()) {
                    Bitmap b = BitmapFactory.decodeStream(in);
                    handler.post(() -> {
                        if (url.equals(artUrl)) {
                            art = b;
                            update();
                        }
                    });
                }
            } catch (Exception e) {
                // No art: the notification goes on without it.
            }
        }).start();
    }

    @Override
    public void onDestroy() {
        handler.removeCallbacks(tick);
        session.release();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
