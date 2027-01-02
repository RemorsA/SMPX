package io.github.remorsa.smpx;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.drawable.Icon;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;

import java.util.Locale;

/**
 * Плеер (Rust) и система: MediaSession - шторка, экран блокировки, гарнитура; уведомление
 * службы PlaybackService; фокус звука (звонки, другие плееры); вынутые наушники; сон
 * процессора, пока звучит музыка.
 *
 * Rust зовёт start, update, position и shutdown из своего потока. Всё, кроме shutdown,
 * делается по порядку в потоке "player-bridge": Rust не ждёт Java. Окно выбора папки -
 * pickFolder, его ответ (FolderActivity) - команда FOLDER и takeFolder. Нажатия уходят в Rust
 * через command, её регистрирует Rust (RegisterNatives) до start. Номера команд, состояний и
 * флагов - те же, что в app/src/platform/android.rs.
 */
public final class Bridge {
    static final int PLAY = 1;
    static final int PAUSE = 2;
    static final int NEXT = 3;
    static final int PREVIOUS = 4;
    static final int STOP = 5;
    static final int SEEK_TO = 6;
    /** Открыть экран «Сейчас играет» (нажали на уведомление, NowActivity). */
    static final int OPEN_NOW = 7;
    /** Ответ окна выбора папки (FolderActivity), аргумент - FOLDER_*. */
    static final int FOLDER = 8;

    static final int FOLDER_CANCELLED = 0;
    static final int FOLDER_PICKED = 1;
    static final int FOLDER_UNSUPPORTED = 2;
    static final int FOLDER_OPENED = 3;
    /** Окна выбора папки в системе нет: папку выбирает своё окно плеера. */
    static final int FOLDER_MISSING = 4;

    static final int STOPPED = 0;
    static final int PLAYING = 1;
    static final int PAUSED = 2;

    static final int CAN_PLAY = 1;
    static final int CAN_PAUSE = 2;
    static final int CAN_STEP = 4;
    static final int CAN_SEEK = 8;

    static final int NOTIFICATION_ID = 1;
    private static final String CHANNEL = "playback";
    private static final String TAG = "smpx";
    /** Наибольшая сторона обложки для панели: крупнее системе не нужно, а картинка идёт через binder. */
    private static final int ART_SIDE = 512;

    private static native void command(int code, long arg);

    /** Rust зарегистрировал command и позвал start: нажатия есть куда отправить. */
    private static volatile boolean ready;
    /** Поток "player-bridge"; после shutdown туда ничего не ставится. */
    private static volatile Handler handler;
    private static volatile boolean closed;
    /** Служба должна быть в переднем плане (играет). Читает PlaybackService. */
    private static volatile boolean foreground;
    /** Уведомление должно быть видно (трек есть, играет или на паузе). Читает PlaybackService. */
    private static volatile boolean shown;
    /** Последнее построенное уведомление: с ним служба зовёт startForeground. */
    private static volatile Notification notification;

    // Дальше - только под замком Bridge.class (поток "player-bridge" и shutdown).
    private static Context context;
    private static MediaSession session;
    private static NotificationManager notifications;
    private static AudioManager audio;
    private static AudioFocusRequest focusRequest;
    private static PowerManager.WakeLock wakeLock;
    private static PendingIntent openApp;
    private static int smallIcon;
    private static Notification.Action previousAction;
    private static Notification.Action playAction;
    private static Notification.Action pauseAction;
    private static Notification.Action nextAction;
    private static State current;
    private static String artPath = "";
    private static Bitmap art;
    private static boolean hasFocus;
    /** Звук отдали на время (звонок): когда вернут, играть дальше. */
    private static boolean resumeOnGain;
    private static boolean noisyRegistered;

    /** Что показывать: снимок плеера из update. */
    private static final class State {
        int status;
        /** Звук правда идёт: не пауза и звук не выключен. */
        boolean sounding;
        String title;
        String artist;
        String album;
        /** Файл обложки, "" - нет. */
        String art;
        /** Миллисекунды, -1 - неизвестна. */
        long duration;
        long position;
        /** SystemClock.elapsedRealtime() в миг, когда место было верным. */
        long at;
        int flags;

        boolean sameTrack(State other) {
            return title.equals(other.title) && artist.equals(other.artist) && album.equals(other.album)
                    && art.equals(other.art) && duration == other.duration;
        }
    }

    private Bridge() {}

    /** Из Rust, один раз. Возвращает папку кэша приложения: туда Rust пишет обложки. */
    static String start(Context app) {
        HandlerThread thread = new HandlerThread("player-bridge");
        thread.start();
        synchronized (Bridge.class) {
            context = app.getApplicationContext();
            handler = new Handler(thread.getLooper());
            ready = true;
        }
        handler.post(Bridge::init);
        return context.getCacheDir().getAbsolutePath();
    }

    /** Из Rust: новый снимок. Строки не null: нет значения - "". */
    static void update(int status, boolean sounding, String title, String artist, String album, String artFile,
            long duration, long position, int flags) {
        State state = new State();
        state.status = status;
        state.sounding = sounding;
        state.title = title;
        state.artist = artist;
        state.album = album;
        state.art = artFile;
        state.duration = duration;
        state.position = position;
        state.at = SystemClock.elapsedRealtime();
        state.flags = flags;
        post(() -> apply(state));
    }

    /** Из Rust: место прыгнуло (перемотка). */
    static void position(long position) {
        long at = SystemClock.elapsedRealtime();
        post(() -> moved(position, at));
    }

    /**
     * Из Rust при выходе: убрать уведомление, службу и сессию сразу, в этом же потоке.
     * Поток Java UI в это время может ждать выхода Rust (onDestroy), сюда он не нужен.
     */
    static synchronized void shutdown() {
        if (closed) {
            return;
        }
        closed = true;
        ready = false;
        foreground = false;
        shown = false;
        if (context == null) {
            return;
        }
        try {
            if (notifications != null) {
                notifications.cancel(NOTIFICATION_ID);
            }
            context.stopService(new Intent(context, PlaybackService.class));
            if (session != null) {
                session.release();
            }
            if (wakeLock != null && wakeLock.isHeld()) {
                wakeLock.release();
            }
            if (noisyRegistered) {
                context.unregisterReceiver(NOISY);
            }
            if (audio != null && (hasFocus || resumeOnGain)) {
                audio.abandonAudioFocusRequest(focusRequest);
            }
        } catch (RuntimeException e) {
            Log.w(TAG, "панель закрыта не до конца: " + e);
        }
        handler.getLooper().quitSafely();
    }

    /** Нажатие пользователя - в Rust. Rust ещё не готов или уже вышел - некуда. */
    static void send(int code, long arg) {
        if (!ready) {
            return;
        }
        try {
            command(code, arg);
        } catch (UnsatisfiedLinkError e) {
            Log.w(TAG, "команда не дошла до плеера: " + e);
        }
    }

    /** Папка из окна выбора, пока Rust её не забрал (takeFolder). */
    private static volatile String pickedFolder;

    /** Rust: открыть системное окно выбора папки, начать с папки start (путь или ""). */
    static void pickFolder(Context context, String start) {
        Intent intent = new Intent(context, FolderActivity.class)
                .putExtra(FolderActivity.START, start)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        context.startActivity(intent);
    }

    /** FolderActivity: окно открылось, выбрали папку (path), отменили, папка не годится или окна нет. */
    static void folderAnswer(int answer, String path) {
        pickedFolder = path;
        send(FOLDER, answer);
    }

    /** Rust забирает выбранный путь. */
    static String takeFolder() {
        String path = pickedFolder;
        pickedFolder = null;
        return path;
    }

    static boolean foregroundWanted() {
        return foreground;
    }

    static boolean notificationWanted() {
        return shown;
    }

    static Notification lastNotification() {
        return notification;
    }

    /** Без замка: Rust не должен ждать, пока поток моста читает обложку. */
    private static void post(Runnable work) {
        Handler target = handler;
        if (!closed && target != null) {
            target.post(work);
        }
    }

    private static synchronized void init() {
        if (closed) {
            return;
        }
        boolean ru = "ru".equals(Locale.getDefault().getLanguage());
        notifications = context.getSystemService(NotificationManager.class);
        NotificationChannel channel =
                new NotificationChannel(CHANNEL, ru ? "Воспроизведение" : "Playback", NotificationManager.IMPORTANCE_LOW);
        channel.setShowBadge(false);
        notifications.createNotificationChannel(channel);

        // Нажатие на уведомление и панель экрана блокировки - через NowActivity: плеер
        // открывается на экране «Сейчас играет», а не на списке.
        Intent open = new Intent(context, NowActivity.class);
        openApp = PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE);
        smallIcon = context.getResources().getIdentifier("ic_record", "drawable", context.getPackageName());
        if (smallIcon == 0) {
            smallIcon = android.R.drawable.ic_media_play;
        }
        previousAction = action(android.R.drawable.ic_media_previous, ru ? "Назад" : "Previous", PREVIOUS);
        playAction = action(android.R.drawable.ic_media_play, ru ? "Играть" : "Play", PLAY);
        pauseAction = action(android.R.drawable.ic_media_pause, ru ? "Пауза" : "Pause", PAUSE);
        nextAction = action(android.R.drawable.ic_media_next, ru ? "Вперёд" : "Next", NEXT);

        session = new MediaSession(context, TAG);
        if (openApp != null) {
            session.setSessionActivity(openApp);
        }
        session.setCallback(new MediaSession.Callback() {
            @Override
            public void onPlay() {
                send(PLAY, 0);
            }

            @Override
            public void onPause() {
                send(PAUSE, 0);
            }

            @Override
            public void onStop() {
                send(STOP, 0);
            }

            @Override
            public void onSkipToNext() {
                send(NEXT, 0);
            }

            @Override
            public void onSkipToPrevious() {
                send(PREVIOUS, 0);
            }

            @Override
            public void onSeekTo(long position) {
                send(SEEK_TO, position);
            }
        }, handler);

        audio = context.getSystemService(AudioManager.class);
        AudioAttributes music = new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                .build();
        focusRequest = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(music)
                .setOnAudioFocusChangeListener(Bridge::focusChanged, handler)
                .build();
        PowerManager power = context.getSystemService(PowerManager.class);
        wakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "smpx:playback");
        wakeLock.setReferenceCounted(false);
    }

    private static Notification.Action action(int icon, String title, int code) {
        Intent intent = new Intent(context, ButtonReceiver.class).putExtra(ButtonReceiver.CODE, code);
        PendingIntent pending = PendingIntent.getBroadcast(
                context, code, intent, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Action.Builder(Icon.createWithResource("android", icon), title, pending).build();
    }

    private static synchronized void apply(State state) {
        if (closed || session == null) {
            return;
        }
        State old = current;
        current = state;
        if (state.status == STOPPED) {
            // Остановили совсем: вернут фокус после звонка - играть не надо.
            resumeOnGain = false;
            sound(false);
            foreground = false;
            shown = false;
            PlaybackService.settle();
            notifications.cancel(NOTIFICATION_ID);
            session.setPlaybackState(playbackState(state));
            session.setActive(false);
            return;
        }
        if (!state.art.equals(artPath)) {
            artPath = state.art;
            art = decodeArt(state.art);
        }
        if (old == null || !state.sameTrack(old)) {
            session.setMetadata(metadata(state));
        }
        session.setPlaybackState(playbackState(state));
        if (!session.isActive()) {
            session.setActive(true);
        }
        boolean focused = sound(state.sounding);
        Notification built = buildNotification(state);
        notification = built;
        shown = true;
        // Пауза на время звонка - тоже игра: без службы процесс могут усыпить, и вернуть звук
        // после звонка будет некому (а запустить службу из фона Android может не дать).
        if ((state.status == PLAYING && focused) || resumeOnGain) {
            enterForeground(built);
        } else {
            foreground = false;
            PlaybackService.settle();
            notifications.notify(NOTIFICATION_ID, built);
        }
    }

    private static synchronized void moved(long position, long at) {
        if (closed || current == null || session == null) {
            return;
        }
        current.position = position;
        current.at = at;
        session.setPlaybackState(playbackState(current));
    }

    /**
     * Служба в переднем плане, пока играет: так система не усыпит и не выгрузит процесс.
     * Из фона Android 12+ запускать её может не дать - тогда уведомление без службы.
     */
    private static void enterForeground(Notification built) {
        if (foreground) {
            notifications.notify(NOTIFICATION_ID, built);
            return;
        }
        foreground = true;
        try {
            context.startForegroundService(new Intent(context, PlaybackService.class));
        } catch (RuntimeException e) {
            foreground = false;
            Log.w(TAG, "служба игры в фоне не запущена: " + e);
            notifications.notify(NOTIFICATION_ID, built);
        }
    }

    /**
     * Звук пошёл или встал: фокус звука, приёмник «наушники вынули», блокировка сна.
     * false - фокус не дали (идёт звонок): плееру уже ушла пауза.
     */
    private static boolean sound(boolean on) {
        if (!on) {
            if (wakeLock.isHeld()) {
                wakeLock.release();
            }
            if (noisyRegistered) {
                context.unregisterReceiver(NOISY);
                noisyRegistered = false;
            }
            // Отдали на время - держим запрос: система вернёт фокус, и музыка пойдёт дальше.
            if (hasFocus && !resumeOnGain) {
                audio.abandonAudioFocusRequest(focusRequest);
                hasFocus = false;
            }
            return true;
        }
        if (!hasFocus) {
            if (audio.requestAudioFocus(focusRequest) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
                send(PAUSE, 0);
                return false;
            }
            hasFocus = true;
        }
        resumeOnGain = false;
        if (!wakeLock.isHeld()) {
            wakeLock.acquire();
        }
        if (!noisyRegistered) {
            IntentFilter filter = new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
            int flags = Build.VERSION.SDK_INT >= 33 ? Context.RECEIVER_NOT_EXPORTED : 0;
            context.registerReceiver(NOISY, filter, null, handler, flags);
            noisyRegistered = true;
        }
        return true;
    }

    private static synchronized void focusChanged(int change) {
        if (closed) {
            return;
        }
        boolean sounding = current != null && current.sounding;
        switch (change) {
            case AudioManager.AUDIOFOCUS_GAIN:
                hasFocus = true;
                if (resumeOnGain) {
                    resumeOnGain = false;
                    send(PLAY, 0);
                }
                break;
            case AudioManager.AUDIOFOCUS_LOSS_TRANSIENT:
                // Звонок, навигатор, голосовой помощник: пауза, а вернут фокус - дальше.
                hasFocus = false;
                if (sounding) {
                    resumeOnGain = true;
                    send(PAUSE, 0);
                }
                break;
            case AudioManager.AUDIOFOCUS_LOSS:
                // Звук насовсем забрало другое приложение.
                hasFocus = false;
                resumeOnGain = false;
                audio.abandonAudioFocusRequest(focusRequest);
                if (sounding) {
                    send(PAUSE, 0);
                }
                break;
            default:
                // LOSS_TRANSIENT_CAN_DUCK: система сама приглушает звук на время (Android 8+).
                break;
        }
    }

    /** Наушники вынули (или отключилась Bluetooth-гарнитура): пауза, чтобы не заиграл динамик. */
    private static final BroadcastReceiver NOISY = new BroadcastReceiver() {
        @Override
        public void onReceive(Context c, Intent intent) {
            send(PAUSE, 0);
        }
    };

    private static MediaMetadata metadata(State state) {
        MediaMetadata.Builder builder = new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, state.title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, state.artist)
                .putString(MediaMetadata.METADATA_KEY_ALBUM, state.album);
        if (state.duration > 0) {
            builder.putLong(MediaMetadata.METADATA_KEY_DURATION, state.duration);
        }
        if (art != null) {
            builder.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, art);
        }
        return builder.build();
    }

    private static PlaybackState playbackState(State state) {
        long actions = PlaybackState.ACTION_PLAY_PAUSE | PlaybackState.ACTION_STOP;
        if ((state.flags & CAN_PLAY) != 0) {
            actions |= PlaybackState.ACTION_PLAY;
        }
        if ((state.flags & CAN_PAUSE) != 0) {
            actions |= PlaybackState.ACTION_PAUSE;
        }
        if ((state.flags & CAN_STEP) != 0) {
            actions |= PlaybackState.ACTION_SKIP_TO_NEXT | PlaybackState.ACTION_SKIP_TO_PREVIOUS;
        }
        if ((state.flags & CAN_SEEK) != 0) {
            actions |= PlaybackState.ACTION_SEEK_TO;
        }
        int status = state.status == PLAYING
                ? PlaybackState.STATE_PLAYING
                : state.status == PAUSED ? PlaybackState.STATE_PAUSED : PlaybackState.STATE_STOPPED;
        // Между снимками место система считает сама: от state.at со скоростью speed.
        float speed = state.sounding ? 1f : 0f;
        return new PlaybackState.Builder()
                .setActions(actions)
                .setState(status, state.position, speed, state.at)
                .build();
    }

    private static Notification buildNotification(State state) {
        boolean playing = state.status == PLAYING;
        Notification.Builder builder = new Notification.Builder(context, CHANNEL)
                .setSmallIcon(smallIcon)
                .setContentTitle(state.title)
                .setLargeIcon(art)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setCategory(Notification.CATEGORY_TRANSPORT)
                .setShowWhen(false)
                .setOngoing(playing)
                // Кнопки - для Android 11-12; с 13-го система берёт их из сессии.
                .addAction(previousAction)
                .addAction(playing ? pauseAction : playAction)
                .addAction(nextAction)
                .setStyle(new Notification.MediaStyle()
                        .setMediaSession(session.getSessionToken())
                        .setShowActionsInCompactView(0, 1, 2));
        if (!state.artist.isEmpty()) {
            builder.setContentText(state.artist);
        }
        if (openApp != null) {
            builder.setContentIntent(openApp);
        }
        return builder.build();
    }

    /** Обложка из файла, уменьшенная до ART_SIDE; нет файла или не читается - null. */
    private static Bitmap decodeArt(String path) {
        if (path.isEmpty()) {
            return null;
        }
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        BitmapFactory.decodeFile(path, bounds);
        int width = bounds.outWidth;
        int height = bounds.outHeight;
        if (width <= 0 || height <= 0) {
            return null;
        }
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inSampleSize = 1;
        while (Math.max(width, height) / (options.inSampleSize * 2) >= ART_SIDE) {
            options.inSampleSize *= 2;
        }
        Bitmap bitmap = BitmapFactory.decodeFile(path, options);
        if (bitmap == null) {
            return null;
        }
        int side = Math.max(bitmap.getWidth(), bitmap.getHeight());
        if (side <= ART_SIDE) {
            return bitmap;
        }
        float scale = ART_SIDE / (float) side;
        return Bitmap.createScaledBitmap(bitmap, Math.max(1, Math.round(bitmap.getWidth() * scale)),
                Math.max(1, Math.round(bitmap.getHeight() * scale)), true);
    }
}
