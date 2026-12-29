package io.github.remorsa.smpx;

import android.app.Notification;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.util.Log;

/**
 * Служба игры в фоне (тип mediaPlayback): пока играет музыка, держит процесс в переднем плане
 * с уведомлением Bridge, и система не усыпляет и не выгружает плеер со спрятанным окном.
 * На паузе уходит из переднего плана: уведомление остаётся (его можно смахнуть), служба
 * останавливается. Сама ничего не решает - смотрит на Bridge.
 */
public final class PlaybackService extends Service {
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    /** Запущенная служба; только в главном потоке. */
    private static PlaybackService running;

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        running = this;
        // После startForegroundService система ждёт startForeground, даже если играть уже не нужно.
        Notification notification = Bridge.lastNotification();
        if (notification != null) {
            try {
                startForeground(Bridge.NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
            } catch (RuntimeException e) {
                Log.w("smpx", "служба не перешла в передний план: " + e);
            }
        }
        follow();
        return START_NOT_STICKY;
    }

    @Override
    public void onDestroy() {
        if (running == this) {
            running = null;
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    /** Из любого потока: Bridge поменял, нужна ли служба. */
    static void settle() {
        MAIN.post(PlaybackService::follow);
    }

    private static void follow() {
        PlaybackService service = running;
        if (service == null || Bridge.foregroundWanted()) {
            return;
        }
        boolean keep = Bridge.notificationWanted();
        service.stopForeground(keep ? STOP_FOREGROUND_DETACH : STOP_FOREGROUND_REMOVE);
        // Пока служба была в переднем плане, система держала уведомление «постоянным» (ONGOING),
        // отцепленное остаётся таким же: выложить заново - на паузе его можно убрать.
        Notification last = Bridge.lastNotification();
        if (keep && last != null) {
            service.getSystemService(NotificationManager.class).notify(Bridge.NOTIFICATION_ID, last);
        }
        service.stopSelf();
        running = null;
    }
}
