package io.github.remorsa.smpx;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Кнопки уведомления на Android 11-12 (с 13-го система шлёт их в MediaSession сама). */
public final class ButtonReceiver extends BroadcastReceiver {
    static final String CODE = "code";

    @Override
    public void onReceive(Context context, Intent intent) {
        Bridge.send(intent.getIntExtra(CODE, 0), 0);
    }
}
