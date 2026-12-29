//! Меню трека, режим выбора, удаление в корзину, избранное, плейлисты и прослушивания.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use player_core::folder_lists;
use player_core::playlists::{self, PlaylistError};
use player_core::search::{self, Collection, Query};
use player_core::{bookmarks, stats};
use slint::{ModelRc, SharedString, VecModel};

use crate::app::{App, Confirm};
use crate::i18n::tr;
use crate::platform;
use crate::search_ui::{Scroll, artist_links};
use crate::{PlaylistRow, TrackAction, text};

impl App {
    /// Сообщение над футером на несколько секунд.
    pub(crate) fn notify(&mut self, message: impl Into<SharedString>) {
        self.notice_generation = self.notice_generation.wrapping_add(1);
        self.ui.set_notice(message.into());
        self.ui.set_notice_generation(self.notice_generation);
    }

    // Прослушивания.

    /// Играющий трек набрал прослушивание: счёт и дата - в `plays.toml` и в трек библиотеки.
    pub(crate) fn count_listen(&mut self) {
        let Some(path) = self.current_path.clone() else {
            return;
        };
        let record = self.play_stats.record(&path, SystemTime::now());
        if let Some(track) = self.current.and_then(|index| self.tracks.get_mut(index))
            && track.path == path
        {
            stats::apply(track, record);
        }
        let Some(file) = &self.plays_path else {
            return;
        };
        if let Err(err) = self.play_stats.save(file) {
            eprintln!("Счёт прослушиваний не сохранён ({}): {err}", file.display());
        }
    }

    // Меню трека.

    /// Правая кнопка или «⋯» у строки списка: окно с пунктами для этого трека.
    pub fn open_menu(&mut self, row: usize) {
        if let Some(&index) = self.view.get(row) {
            self.open_track_menu(index);
        }
    }

    /// «⋯» у играющего трека (футер, экран «Сейчас играет»): то же меню, даже если трека нет
    /// в видимом списке.
    pub fn open_current_menu(&mut self) {
        if let Some(index) = self.current {
            self.open_track_menu(index);
        }
    }

    /// Меню трека `index` из `tracks`. «Убрать из плейлиста» - только когда открыт плейлист
    /// и трек в нём.
    fn open_track_menu(&mut self, index: usize) {
        let Some(track) = self.tracks.get(index) else {
            return;
        };
        let in_playlist = matches!(self.query, Some(Query::Playlist(_))) && self.view.contains(&index);
        self.ui.set_menu_title(track.title.as_str().into());
        self.ui.set_menu_artist(track.artist.as_deref().unwrap_or_default().into());
        self.ui.set_menu_artist_parts(artist_links(track.artist.as_deref()));
        self.ui.set_menu_album(track.album.as_deref().unwrap_or_default().into());
        self.ui.set_menu_favorite(self.favorites.contains(&track.path));
        self.ui.set_menu_in_playlist(in_playlist);
        self.menu_path = Some(track.path.clone());
        self.ui.set_menu_open(true);
    }

    /// Delete на строке списка: подтверждение удаления этого трека.
    pub fn delete_row(&mut self, row: usize) {
        if let Some(track) = self.view.get(row).and_then(|&index| self.tracks.get(index)) {
            self.ask_delete(vec![track.path.clone()], false);
        }
    }

    /// Пункт меню трека; окно меню уже закрыто.
    pub fn track_action(&mut self, action: TrackAction) {
        let Some(path) = self.menu_path.take() else {
            return;
        };
        let Some(index) = self.tracks.iter().position(|track| track.path == path) else {
            return;
        };
        match action {
            TrackAction::Info => self.show_track_info(index),
            TrackAction::Bookmarks => self.open_bookmarks_for(path),
            TrackAction::Favorite => self.toggle_favorite(path),
            TrackAction::AddToPlaylist => self.open_picker(vec![path], false),
            TrackAction::RemoveFromPlaylist => self.remove_from_playlist(&path),
            TrackAction::Select => {
                self.selected.insert(path);
                self.anchor = Some(index);
                self.selecting = true;
                self.show_selection();
            }
            TrackAction::Delete => self.ask_delete(vec![path], false),
        }
    }

    // Избранное.

    fn toggle_favorite(&mut self, path: PathBuf) {
        let favorite = !self.favorites.contains(&path);
        if !self.favorites.set(&path, favorite, SystemTime::now()) {
            return;
        }
        if let Some(file) = &self.favorites_path
            && let Err(err) = self.favorites.save(file)
        {
            self.notify(tr(format!("Избранное не сохранено: {err}"), format!("Favorites not saved: {err}")));
            return;
        }
        self.notify(if favorite {
            tr("Добавлено в избранное", "Added to favorites")
        } else {
            tr("Убрано из избранного", "Removed from favorites")
        });
        let favorites = Query::Collection(Collection::Favorites);
        if self.query.as_ref() == Some(&favorites) || self.queue_query.as_ref() == Some(&favorites) {
            self.refresh_lists();
        }
    }

    // Плейлисты.

    /// Плейлисты, в имени которых есть все набранные слова: вкладка «Плейлисты» и окно выбора.
    /// Подсветка «уже здесь» - у плейлистов, где есть все треки открытого окна
    /// «Добавить в плейлист» (`picker_paths`); на вкладке окна поиска подсветки нет.
    /// На вкладке за своими плейлистами - папки внутри папки с музыкой (`folder_lists`),
    /// если это включено в настройках; в окне выбора их нет: в папку трек не добавить.
    pub(crate) fn show_playlists(&mut self, typed: &str) {
        let names = match &self.playlists_dir {
            Some(dir) => playlists::list(dir).unwrap_or_else(|err| {
                eprintln!("Плейлисты не прочитаны ({}): {err}", dir.display());
                Vec::new()
            }),
            None => Vec::new(),
        };
        let in_picker = self.ui.get_picker_open();
        let picking = in_picker && !self.picker_paths.is_empty();
        let words = search::words(typed);
        let wanted = |name: &str| search::has_words(&search::words(name), &words);
        let mut rows = Vec::new();
        self.playlist_rows.clear();
        for name in names.into_iter().filter(|name| wanted(name)) {
            let paths = self.playlists_dir.as_ref().and_then(|dir| playlists::load(dir, &name).ok()).unwrap_or_default();
            let count = playlists::indices(&self.tracks, &paths).len();
            let contains = picking && self.picker_paths.iter().all(|path| paths.contains(path));
            rows.push(PlaylistRow { name: name.as_str().into(), count: text::tracks_label(count).into(), contains, folder: false });
            self.playlist_rows.push(Query::Playlist(name));
        }
        if !in_picker
            && self.settings.folder_playlists
            && let Some(music_dir) = &self.settings.music_dir
        {
            for list in folder_lists::lists(&self.tracks, music_dir).into_iter().filter(|list| wanted(&list.name)) {
                rows.push(PlaylistRow {
                    name: list.name.as_str().into(),
                    count: text::tracks_label(list.count).into(),
                    contains: false,
                    folder: true,
                });
                self.playlist_rows.push(Query::Folder(list.name));
            }
        }
        self.ui.set_playlists(ModelRc::from(Rc::new(VecModel::from(rows))));
    }

    /// Окно «Добавить в плейлист» для треков `paths`; `selection` - это выбранные треки.
    fn open_picker(&mut self, paths: Vec<PathBuf>, selection: bool) {
        let subtitle = match paths.as_slice() {
            [path] => self.tracks.iter().find(|track| &track.path == path).map(|track| track.title.clone()),
            _ => None,
        };
        self.ui.set_picker_subtitle(subtitle.unwrap_or_else(|| text::tracks_label(paths.len())).into());
        self.picker_paths = paths;
        self.picker_selection = selection;
        self.ui.set_picker_open(true);
        self.show_playlists("");
        // Плейлистов ещё нет - сразу поле для нового.
        self.ui.set_new_playlist_open(self.playlist_rows.is_empty());
        self.ui.set_new_playlist_name(SharedString::new());
        self.ui.set_new_playlist_error(SharedString::new());
    }

    /// Выбрали плейлист в окне «Добавить в плейлист».
    pub fn pick_playlist(&mut self, row: usize) {
        if let Some(Query::Playlist(name)) = self.playlist_rows.get(row).cloned() {
            self.add_to_playlist(&name);
        }
    }

    /// Треки окна выбора - в конец плейлиста (кроме тех, что уже там); окно закрывается.
    fn add_to_playlist(&mut self, name: &str) {
        let Some(dir) = self.playlists_dir.clone() else {
            return;
        };
        let paths = std::mem::take(&mut self.picker_paths);
        self.ui.set_picker_open(false);
        match playlists::add(&dir, name, &paths) {
            Ok(0) => self.notify(tr(format!("Уже в «{name}»"), format!("Already in “{name}”"))),
            Ok(added) => {
                let added = text::tracks_label(added);
                self.notify(tr(format!("Добавлено в «{name}»: {added}"), format!("Added to “{name}”: {added}")));
            }
            Err(err) => {
                self.notify(tr(format!("Не добавлено в «{name}»: {err}"), format!("Not added to “{name}”: {err}")));
                return;
            }
        }
        if self.picker_selection {
            self.selection_cancel();
        }
        if self.query.as_ref().is_some_and(|query| *query == Query::Playlist(name.to_owned())) {
            self.refresh_lists();
        }
    }

    /// «Создать» у нового плейлиста: в окне выбора в него сразу добавляются треки,
    /// на вкладке «Плейлисты» он появляется в списке.
    pub fn create_playlist(&mut self, name: &str) {
        let Some(dir) = self.playlists_dir.clone() else {
            self.ui.set_new_playlist_error(
                tr(
                    "Система не знает, где папка данных: плейлисты негде хранить",
                    "The system does not know the data folder: there is nowhere to keep playlists",
                )
                .into(),
            );
            return;
        };
        let name = match playlists::create(&dir, name) {
            Ok(name) => name,
            Err(err) => {
                self.ui.set_new_playlist_error(playlist_error(&err).into());
                return;
            }
        };
        self.ui.set_new_playlist_open(false);
        self.ui.set_new_playlist_name(SharedString::new());
        self.ui.set_new_playlist_error(SharedString::new());
        if self.ui.get_picker_open() {
            self.add_to_playlist(&name);
        } else {
            let filter = self.search_filter();
            self.show_playlists(&filter);
            self.notify(tr(format!("Плейлист «{name}» создан"), format!("Playlist “{name}” created")));
        }
    }

    /// Крестик у плейлиста на вкладке: файл плейлиста удаляется насовсем (не в корзину),
    /// треки остаются на месте.
    pub fn delete_playlist(&mut self, row: usize) {
        let (Some(Query::Playlist(name)), Some(dir)) = (self.playlist_rows.get(row).cloned(), self.playlists_dir.clone()) else {
            return;
        };
        if let Err(err) = playlists::delete(&dir, &name) {
            self.notify(tr(format!("Плейлист «{name}» не удалён: {err}"), format!("Playlist “{name}” not deleted: {err}")));
            return;
        }
        if self.history.forget_playlist(&name) {
            self.save_history();
        }
        let gone = Some(Query::Playlist(name.clone()));
        if self.queue_query == gone {
            // Очередь доигрывает свои треки; при следующем отборе (скан, сортировка) она -
            // вся библиотека.
            self.queue_query = None;
        }
        if self.query == gone {
            self.set_query(None, Scroll::Top);
        }
        let filter = self.search_filter();
        self.show_playlists(&filter);
        self.notify(tr(format!("Плейлист «{name}» удалён"), format!("Playlist “{name}” deleted")));
    }

    /// Пункт «Убрать из плейлиста» - у открытого плейлиста.
    fn remove_from_playlist(&mut self, path: &PathBuf) {
        let (Some(Query::Playlist(name)), Some(dir)) = (self.query.clone(), self.playlists_dir.clone()) else {
            return;
        };
        match playlists::remove(&dir, &name, std::slice::from_ref(path)) {
            Ok(_) => self.notify(tr(format!("Убрано из «{name}»"), format!("Removed from “{name}”"))),
            Err(err) => self.notify(tr(format!("Не убрано из «{name}»: {err}"), format!("Not removed from “{name}”: {err}"))),
        }
        self.refresh_lists();
    }

    // Режим выбора.

    /// Щелчок по строке в режиме выбора или с Ctrl: отметить или снять; с Shift - отметить всё
    /// от прошлой отмеченной строки до этой. Ничего не отмечено - режим выключается.
    pub fn select_track(&mut self, row: usize, range: bool) {
        let Some(&index) = self.view.get(row) else {
            return;
        };
        let from = if range { self.anchor.and_then(|anchor| self.view.iter().position(|&shown| shown == anchor)) } else { None };
        match from {
            Some(from) => {
                let (start, end) = (from.min(row), from.max(row));
                for &shown in &self.view[start..=end] {
                    self.selected.insert(self.tracks[shown].path.clone());
                }
            }
            None => {
                let path = &self.tracks[index].path;
                if !self.selected.remove(path) {
                    self.selected.insert(path.clone());
                }
            }
        }
        self.anchor = Some(index);
        self.selecting = !self.selected.is_empty();
        self.show_selection();
    }

    /// «Выбрать все» в полосе выбора: все строки списка; все уже отмечены - снять с них.
    pub fn selection_all(&mut self) {
        if self.view_all_selected() {
            for &index in &self.view {
                self.selected.remove(&self.tracks[index].path);
            }
        } else {
            for &index in &self.view {
                self.selected.insert(self.tracks[index].path.clone());
            }
        }
        self.selecting = !self.selected.is_empty();
        self.show_selection();
    }

    /// Крестик в полосе выбора или Esc.
    pub fn selection_cancel(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.selecting = false;
        self.show_selection();
    }

    pub fn selection_to_playlist(&mut self) {
        let paths = self.selected_paths();
        if !paths.is_empty() {
            self.open_picker(paths, true);
        }
    }

    pub fn selection_delete(&mut self) {
        let paths = self.selected_paths();
        if !paths.is_empty() {
            self.ask_delete(paths, true);
        }
    }

    /// Полоса выбора и отметки в списке.
    pub(crate) fn show_selection(&self) {
        self.rows.set_selected(&self.selected);
        self.ui.set_selecting(self.selecting);
        self.ui.set_selection_count(i32::try_from(self.selected.len()).unwrap_or(i32::MAX));
        let count = self.selected.len();
        self.ui.set_selection_label(tr(format!("Выбрано: {count}"), format!("Selected: {count}")).into());
        self.ui.set_all_selected(self.view_all_selected());
    }

    fn view_all_selected(&self) -> bool {
        !self.view.is_empty() && self.view.iter().all(|&index| self.selected.contains(&self.tracks[index].path))
    }

    /// Отмеченные треки: сначала в порядке списка, потом те, что в других списках.
    fn selected_paths(&self) -> Vec<PathBuf> {
        let shown = self.view.iter().map(|&index| &self.tracks[index].path);
        let mut paths: Vec<PathBuf> = shown.filter(|path| self.selected.contains(*path)).cloned().collect();
        for track in &self.tracks {
            if self.selected.contains(&track.path) && !paths.contains(&track.path) {
                paths.push(track.path.clone());
            }
        }
        paths
    }

    // Удаление.

    /// Окно подтверждения удаления.
    fn ask_delete(&mut self, paths: Vec<PathBuf>, selection: bool) {
        let (title, message) = match paths.as_slice() {
            [path] => {
                let name = self.tracks.iter().find(|track| &track.path == path).map_or_else(
                    || path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
                    |track| track.title.clone(),
                );
                (
                    tr("Удалить трек?", "Delete the track?").to_owned(),
                    tr(
                        format!("«{name}» уйдёт в корзину вместе с файлом закладок. Вернуть его можно из корзины."),
                        format!("“{name}” goes to the trash with its bookmark file. You can get it back from the trash."),
                    ),
                )
            }
            _ => {
                let count = text::tracks_label(paths.len());
                (
                    tr(format!("Удалить {count}?"), format!("Delete {count}?")),
                    tr(
                        "Файлы уйдут в корзину вместе с файлами закладок. Вернуть их можно из корзины.",
                        "The files go to the trash with their bookmark files. You can get them back from the trash.",
                    )
                    .to_owned(),
                )
            }
        };
        self.delete_paths = paths;
        self.delete_selection = selection;
        self.ask(Confirm::Delete, &title, &message, tr("В корзину", "Move to trash"), None);
    }

    /// Окно подтверждения: `button` - красная кнопка, `cancel` - вторая (`None` - «Отмена»).
    pub(crate) fn ask(&mut self, kind: Confirm, title: &str, message: &str, button: &str, cancel: Option<&str>) {
        self.ui.set_confirm_title(title.into());
        self.ui.set_confirm_message(message.into());
        self.ui.set_confirm_button(button.into());
        self.ui.set_confirm_cancel(cancel.unwrap_or(tr("Отмена", "Cancel")).into());
        self.confirm = kind;
        self.ui.set_confirm_open(true);
    }

    /// Красная кнопка в окне подтверждения.
    pub fn confirm_accepted(&mut self) {
        match self.confirm {
            Confirm::Delete => self.confirm_delete(),
            Confirm::ClearHistory => self.search_clear_history(),
            Confirm::Import => self.confirm_import(),
            Confirm::Overwrite => self.sync_overwrite(),
        }
    }

    /// Вторая кнопка в окне подтверждения (окно уже закрыто): «Отмена» ничего не делает.
    pub fn confirm_declined(&mut self) {
        if self.confirm == Confirm::Overwrite {
            self.pick(crate::folders_ui::PickFor::SyncDir);
        }
    }

    /// «В корзину» в окне подтверждения: файлы и их закладки - в корзину, из библиотеки - сразу,
    /// не дожидаясь пересканирования. Удалили играющий - музыка останавливается.
    fn confirm_delete(&mut self) {
        self.ui.set_confirm_open(false);
        let paths = std::mem::take(&mut self.delete_paths);
        let mut deleted = Vec::new();
        let mut failed = None;
        for path in paths {
            match platform::move_to_trash(&path) {
                Ok(()) => {
                    let sidecar = bookmarks::sidecar_path(&path);
                    if sidecar.exists()
                        && let Err(err) = platform::move_to_trash(&sidecar)
                    {
                        eprintln!("Закладки не убраны в корзину ({}): {err}", sidecar.display());
                    }
                    deleted.push(path);
                }
                Err(err) => {
                    eprintln!("Трек не убран в корзину ({}): {err}", path.display());
                    failed.get_or_insert((0, err.to_string())).0 += 1;
                }
            }
        }
        if self.delete_selection && failed.is_none() {
            self.selected.clear();
            self.anchor = None;
        }
        for path in &deleted {
            self.selected.remove(path);
        }
        self.selecting = !self.selected.is_empty();
        if self.current_path.as_ref().is_some_and(|current| deleted.contains(current)) {
            self.drop_current_track();
        }
        if !deleted.is_empty() {
            self.tracks.retain(|track| !deleted.contains(&track.path));
            self.library_changed();
            self.ui.set_library_status(text::tracks_label(self.tracks.len()).into());
        }
        self.show_selection();
        let trashed = text::tracks_label(deleted.len());
        let message = match failed {
            None => tr(format!("В корзине: {trashed}"), format!("In the trash: {trashed}")),
            Some((count, err)) if deleted.is_empty() => {
                let count = text::tracks_label(count);
                tr(format!("Не удалено: {count} ({err})"), format!("Not deleted: {count} ({err})"))
            }
            Some((count, err)) => {
                let count = text::tracks_label(count);
                tr(
                    format!("В корзине: {trashed}, не удалено: {count} ({err})"),
                    format!("In the trash: {trashed}, not deleted: {count} ({err})"),
                )
            }
        };
        self.notify(message);
    }
}

fn playlist_error(err: &PlaylistError) -> String {
    match err {
        PlaylistError::EmptyName => tr("Введите название", "Enter a name").to_owned(),
        PlaylistError::BadName => {
            let limit = playlists::NAME_LIMIT;
            tr(
                format!("Название не с точки, без «/» и не длиннее {limit} символов"),
                format!("The name must not start with a dot, contain “/” or be longer than {limit} characters"),
            )
        }
        PlaylistError::Exists => tr("Такой плейлист уже есть", "This playlist already exists").to_owned(),
        PlaylistError::Io(err) => tr(format!("Плейлист не создан: {err}"), format!("Playlist not created: {err}")),
    }
}
