package io.github.remorsa.smpx;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.os.storage.StorageManager;
import android.os.storage.StorageVolume;
import android.provider.DocumentsContract;
import android.util.Log;

import java.io.File;

/**
 * Кнопка «Выбрать…» в настройках: системное окно выбора папки (ACTION_OPEN_DOCUMENT_TREE).
 * Ответ окна приходит только в активность (onActivityResult), а NativeActivity его не отдаёт,
 * поэтому нужна своя прозрачная активность поверх плеера. Выбранная папка переводится в путь
 * (у плеера «Доступ ко всем файлам», разрешение на дерево документов не нужно) и уходит в Rust
 * через Bridge.folderAnswer. Ответ уходит всегда, и при отмене, иначе кнопка в окне
 * так и осталась бы «Выбор…». Окна выбора в системе нет - ответ FOLDER_MISSING: тогда папку
 * выбирает своё окно плеера.
 */
public final class FolderActivity extends Activity {
    static final String START = "start";
    private static final String TAG = "smpx";
    /** Документы памяти устройства (ExternalStorageProvider): у них есть путь. */
    private static final String STORAGE = "com.android.externalstorage.documents";
    private static final int PICK = 1;

    private boolean answered;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state != null) {
            // Пересоздана (поворот): окно выбора уже открыто, его ответ придёт сюда.
            return;
        }
        Bridge.folderAnswer(Bridge.FOLDER_OPENED, null);
        Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
        Uri start = documentUri(this, getIntent().getStringExtra(START));
        if (start != null) {
            pick.putExtra(DocumentsContract.EXTRA_INITIAL_URI, start);
        }
        try {
            startActivityForResult(pick, PICK);
        } catch (ActivityNotFoundException e) {
            Log.w(TAG, "окна выбора папки нет: " + e);
            answer(Bridge.FOLDER_MISSING, null);
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request != PICK) {
            return;
        }
        Uri tree = result == RESULT_OK && data != null ? data.getData() : null;
        if (tree == null) {
            answer(Bridge.FOLDER_CANCELLED, null);
            return;
        }
        String path = path(this, tree);
        if (path == null) {
            Log.w(TAG, "выбранная папка не в памяти устройства");
            answer(Bridge.FOLDER_UNSUPPORTED, null);
        } else {
            answer(Bridge.FOLDER_PICKED, path);
        }
    }

    @Override
    protected void onDestroy() {
        // Закрыли, не дождавшись окна выбора (например, открыли плеер значком) - ответ всё равно нужен.
        if (isFinishing()) {
            answer(Bridge.FOLDER_CANCELLED, null);
        }
        super.onDestroy();
    }

    private void answer(int answer, String path) {
        if (answered) {
            return;
        }
        answered = true;
        Bridge.folderAnswer(answer, path);
        finish();
    }

    /** Дерево документов («primary:Music/Rock», «1234-ABCD:Music») - в путь; не в памяти устройства - null. */
    static String path(Context context, Uri tree) {
        if (!STORAGE.equals(tree.getAuthority())) {
            return null;
        }
        String id = DocumentsContract.getTreeDocumentId(tree);
        int colon = id.indexOf(':');
        if (colon < 0) {
            return null;
        }
        String volume = id.substring(0, colon);
        String inside = id.substring(colon + 1);
        if ("home".equals(volume)) {
            // Раздел «Документы» окна выбора - папка Documents памяти телефона.
            volume = "primary";
            inside = inside.isEmpty() ? "Documents" : "Documents/" + inside;
        }
        StorageManager storage = context.getSystemService(StorageManager.class);
        for (StorageVolume candidate : storage.getStorageVolumes()) {
            File root = candidate.getDirectory();
            if (root != null && volume.equalsIgnoreCase(volumeId(candidate))) {
                return inside.isEmpty() ? root.getPath() : new File(root, inside).getPath();
            }
        }
        return null;
    }

    /** Обратно: путь - в документ, с которого начнётся окно выбора; не в памяти устройства - null. */
    static Uri documentUri(Context context, String path) {
        if (path == null || path.isEmpty()) {
            return null;
        }
        StorageManager storage = context.getSystemService(StorageManager.class);
        for (StorageVolume volume : storage.getStorageVolumes()) {
            File root = volume.getDirectory();
            String id = volumeId(volume);
            if (root == null || id == null) {
                continue;
            }
            String base = root.getPath();
            if (path.equals(base)) {
                return DocumentsContract.buildDocumentUri(STORAGE, id + ":");
            }
            if (path.startsWith(base + "/")) {
                return DocumentsContract.buildDocumentUri(STORAGE, id + ":" + path.substring(base.length() + 1));
            }
        }
        return null;
    }

    /** Имя тома в документах: у памяти телефона «primary», у карты памяти - её UUID. */
    private static String volumeId(StorageVolume volume) {
        return volume.isPrimary() ? "primary" : volume.getUuid();
    }
}
