package io.github.remorsa.smpx;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/**
 * Нажатие на уведомление и на панель экрана блокировки: плеер открывается сразу на экране
 * «Сейчас играет». Своего окна нет: просит Rust открыть экран (команда OPEN_NOW), поднимает
 * активность плеера (NativeActivity, singleTask - та же, что уже есть) и закрывается.
 * NativeActivity новых Intent в Rust не передаёт, поэтому нужна своя активность.
 */
public final class NowActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Bridge.send(Bridge.OPEN_NOW, 0);
        Intent launch = getPackageManager().getLaunchIntentForPackage(getPackageName());
        if (launch != null) {
            startActivity(launch);
        }
        finish();
    }
}
