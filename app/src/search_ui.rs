//! Что видно в списке: папки и треки (просмотр по папкам, `player_core::browse`), поиск по
//! библиотеке и плейлисты; очередь воспроизведения; окно поиска с историей запросов,
//! каталогом (исполнители, альбомы, жанры, годы) и плейлистами.
//!
//! `tracks` - вся библиотека, `view` - номера треков, которые сейчас в списке, над ними -
//! строки папок `folder_rows`. Главная (`query = None`) - папки внутри папки с музыкой и треки,
//! лежащие прямо в ней; вошли в папку - `Query::Folder(уровень)`, её подпапки и треки. Уровни
//! в историю поиска не идут. Включили трек - видимые треки становятся очередью: «вперёд»,
//! «назад» и конец трека идут по ней. У главной и папок порядок - `settings.tracks_sort` (по
//! нему отсортированы сами `tracks`), у поиска и плейлиста - свой, из `history.sorts`.

use std::path::Path;
use std::rc::Rc;

use player_core::browse::{self, Folder};
use player_core::library::{self, SortBy, SortOrder};
use player_core::playlists;
use player_core::search::{self, CatalogEntry, Field, Query, SearchIndex, artist_pieces};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::{App, Confirm};
use crate::i18n::tr;
use crate::library_ui::sort_to_ui;
use crate::{CatalogKind, CatalogRow, HistoryEntry, LinkPart, SearchTabKind, SortLabels, text};

/// Вкладки окна поиска по порядку (Ctrl+Tab).
const SEARCH_TABS: [SearchTabKind; 3] = [SearchTabKind::History, SearchTabKind::Catalog, SearchTabKind::Playlists];

impl App {
    /// Треки поменялись (скан, сортировка, папка): индекс поиска заново, список и очередь
    /// отбираются тем же запросом, что и раньше. Прокрутка списка не сбрасывается. Папку, где
    /// ходили, удалили или переименовали - на главную.
    pub(crate) fn library_changed(&mut self) {
        self.index = SearchIndex::new(&self.tracks);
        self.catalog_cache = None;
        if !self.folder.is_empty() && !self.level_exists(&self.folder) {
            self.folder.clear();
            self.folder_scrolls.clear();
            if matches!(self.query, Some(Query::Folder(_))) {
                self.query = None;
                self.show_query();
            }
        }
        if let Some(Query::Folder(level)) = &self.queue_query
            && !self.level_exists(level)
        {
            self.queue_query = None;
        }
        (self.folder_rows, self.view) = self.select_level(self.query.as_ref());
        self.queue = self.select_queue();
        self.show_view();
        self.find_current();
        self.sync_media();
    }

    /// Теги одного трека переписаны: индекс поиска заново, список остаётся как был.
    pub(crate) fn track_retagged(&mut self, index: usize) {
        self.index = SearchIndex::new(&self.tracks);
        self.catalog_cache = None;
        if let (Some(pos), Some(track)) = (self.view.iter().position(|&shown| shown == index), self.tracks.get(index)) {
            self.rows.set_track(pos + self.folder_rows.len(), track);
        }
    }

    /// Номера треков по запросу в порядке его списка; без запроса - треки главной.
    pub(crate) fn select(&self, query: Option<&Query>) -> Vec<usize> {
        self.select_level(query).1
    }

    /// Папки и треки списка по запросу. Папки есть только на главной и на уровне папки; папка с
    /// музыкой не выбрана - на главной все треки.
    fn select_level(&self, query: Option<&Query>) -> (Vec<Folder>, Vec<usize>) {
        let level = match query {
            None => "",
            Some(Query::Folder(level)) => level.as_str(),
            Some(query) => {
                let mut found = match query {
                    Query::Playlist(name) => self.playlist_tracks(name),
                    _ => self.index.find(query),
                };
                library::sort_indices(&self.tracks, &mut found, self.history.sort_for(query));
                return (Vec::new(), found);
            }
        };
        match &self.settings.music_dir {
            Some(music_dir) => {
                let level = browse::level(&self.tracks, music_dir, level);
                (level.folders, level.tracks)
            }
            None => (Vec::new(), (0..self.tracks.len()).collect()),
        }
    }

    /// Есть ли в библиотеке что-то на уровне `level`.
    fn level_exists(&self, level: &str) -> bool {
        self.settings.music_dir.as_deref().is_some_and(|music_dir| !browse::level(&self.tracks, music_dir, level).is_empty())
    }

    /// Номер в `view` по строке окна: над треками стоят строки папок. Строка папки - `None`.
    pub(crate) fn view_pos(&self, row: usize) -> Option<usize> {
        row.checked_sub(self.folder_rows.len()).filter(|&pos| pos < self.view.len())
    }

    /// Трек (номер в `tracks`) в строке окна; строка папки - `None`.
    pub(crate) fn row_track(&self, row: usize) -> Option<usize> {
        self.view_pos(row).map(|pos| self.view[pos])
    }

    /// Очередь после перезапуска - треки той папки, где лежит отложенный трек (на главной - треки
    /// корня).
    pub(crate) fn queue_folder_of(&mut self, index: usize) {
        let (Some(music_dir), Some(track)) = (&self.settings.music_dir, self.tracks.get(index)) else {
            return;
        };
        let Some(level) = track.path.parent().and_then(|dir| level_of(music_dir, dir)) else {
            return;
        };
        self.queue_query = level_query(&level);
        self.queue_files = None;
        self.queue = self.select(self.queue_query.as_ref());
    }

    /// После перезапуска в окне - список, из которого очередь, прокрученный к треку `index`.
    /// Уже ушли в другой список или открыли окно поиска - список не трогается.
    pub(crate) fn show_queue_list(&mut self, index: usize) {
        if self.query.is_some() || !self.folder.is_empty() || self.queue_files.is_some() || self.ui.get_search_open() {
            return;
        }
        if let Some(Query::Folder(level)) = &self.queue_query {
            self.folder.clone_from(level);
        }
        self.set_query(self.queue_query.clone(), Scroll::Track(index));
    }

    /// Треки плейлиста из библиотеки, по порядку в нём. Не прочитался - пусто.
    fn playlist_tracks(&self, name: &str) -> Vec<usize> {
        let Some(dir) = &self.playlists_dir else {
            return Vec::new();
        };
        match playlists::load(dir, name) {
            Ok(paths) => playlists::indices(&self.tracks, &paths),
            Err(err) => {
                eprintln!("Плейлист «{name}» не прочитан: {err}");
                Vec::new()
            }
        }
    }

    /// Список и очередь отбираются заново тем же запросом: поменялись плейлист, порядок.
    /// Прокрутка списка не сбрасывается.
    pub(crate) fn refresh_lists(&mut self) {
        (self.folder_rows, self.view) = self.select_level(self.query.as_ref());
        self.queue = self.select_queue();
        self.show_view();
    }

    /// Показывает папки и `view` в списке и отмечает в нём играющий трек.
    pub(crate) fn show_view(&mut self) {
        self.rows.set_tracks(&self.folder_rows, self.view.iter().filter_map(|&index| self.tracks.get(index)));
        let searched = self.query.as_ref().is_some_and(|query| !matches!(query, Query::Folder(_)));
        let empty = if searched && self.view.is_empty() && !self.tracks.is_empty() {
            SharedString::from(tr("Ничего не найдено", "Nothing found"))
        } else {
            self.library_note.clone()
        };
        self.ui.set_tracks_empty_text(empty);
        self.set_current(self.current);
        self.show_selection();
    }

    /// Применить запрос (`None` - главная): список, поле в шапке, кнопка «назад»; окно поиска
    /// закрывается, запрос - наверх истории (уровни папок туда не идут). Очередь не меняется,
    /// пока не включат трек из нового списка.
    fn apply_query(&mut self, query: Option<Query>) {
        if let Some(query) = &query
            && self.history.push(query)
        {
            self.save_history();
        }
        self.ui.set_search_open(false);
        self.set_query(query, Scroll::Top);
    }

    /// Новый список без истории и без окна поиска. Уход из папок в поиск или плейлист
    /// запоминает, докуда прокручен уровень, возврат на него (без своей прокрутки) - возвращает туда.
    pub(crate) fn set_query(&mut self, query: Option<Query>, scroll: Scroll) {
        let was_browsing = browsing(self.query.as_ref());
        let browsing = browsing(query.as_ref());
        if was_browsing && !browsing {
            self.library_scroll = Some(self.ui.get_list_scrolled());
        }
        let scroll = match scroll {
            Scroll::Top if browsing && !was_browsing => self.library_scroll.take().map_or(Scroll::Top, Scroll::Offset),
            scroll => scroll,
        };
        (self.folder_rows, self.view) = self.select_level(query.as_ref());
        self.query = query;
        self.show_query();
        self.show_view();
        let (offset, row) = match scroll {
            Scroll::Top => (0.0, None),
            Scroll::Offset(offset) => (offset, None),
            Scroll::Track(index) => (0.0, self.view.iter().position(|&shown| shown == index).map(|pos| pos + self.folder_rows.len())),
        };
        self.ui.set_list_scroll_offset(offset);
        self.ui.set_list_scroll_row(row.and_then(|row| i32::try_from(row).ok()).unwrap_or(-1));
        self.list_generation += 1;
        self.ui.set_list_generation(self.list_generation);
    }

    /// Поле в шапке и сортировка - по применённому запросу.
    pub(crate) fn show_query(&self) {
        let query = self.query.as_ref();
        self.ui.set_search_label(query.map(query_label).unwrap_or_default().into());
        self.ui.set_search_scope(query.map(query_scope).unwrap_or_default().into());
        self.ui.set_search_active(query.is_some());
        // В поле окна поиска - текст запроса; у папки и плейлиста там пусто.
        let prefill = match query {
            Some(Query::Text(text) | Query::Field(_, text)) => text.as_str(),
            _ => "",
        };
        self.ui.set_search_prefill(prefill.into());
        self.show_sort();
    }

    /// Порядок открытого списка в кнопке и окне «Сортировка».
    fn show_sort(&self) {
        let (order, subtitle) = match &self.query {
            None => (self.settings.tracks_sort, tr("Вся библиотека", "Whole library").to_owned()),
            Some(Query::Folder(level)) => (self.settings.tracks_sort, tr(format!("Папка: {level}"), format!("Folder: {level}"))),
            Some(query) => {
                let scope = query_scope(query);
                let label = query_label(query);
                let subtitle = if scope.is_empty() {
                    tr(format!("Поиск: {label}"), format!("Search: {label}"))
                } else {
                    format!("{scope}: {label}")
                };
                (self.history.sort_for(query), subtitle)
            }
        };
        let natural = matches!(self.query, Some(Query::Playlist(_)));
        if natural {
            self.ui.global::<SortLabels>().set_natural(tr("Как в плейлисте", "As in the playlist").into());
        }
        self.ui.set_sort_has_natural(natural);
        self.ui.set_sort_subtitle(subtitle.into());
        self.ui.set_tracks_sort(sort_to_ui(order));
    }

    /// Выбрали порядок в окне «Сортировка»: у главной и папок - для всей библиотеки (в
    /// настройки), у поиска и плейлиста - только для своего запроса (в историю поиска).
    pub(crate) fn sort_current_list(&mut self, order: SortOrder) {
        let Some(query) = self.query.clone().filter(|query| !matches!(query, Query::Folder(_))) else {
            if order.by == SortBy::Natural {
                return;
            }
            self.settings.tracks_sort = order;
            library::sort_tracks(&mut self.tracks, order);
            self.library_changed();
            self.save_settings();
            self.show_sort();
            return;
        };
        if self.history.set_sort(&query, order) {
            self.save_history();
        }
        (self.folder_rows, self.view) = self.select_level(Some(&query));
        if self.queue_query.as_ref().is_some_and(|queued| queued.same_as(&query)) {
            self.queue.clone_from(&self.view);
        }
        self.show_view();
        self.show_sort();
    }

    /// Щелчок по карточке (или Enter на ней): строка папки - войти в неё, трек - `click_view`.
    pub fn click_track(&mut self, row: usize) {
        match self.view_pos(row) {
            Some(pos) => self.click_view(pos),
            None if row < self.folder_rows.len() => self.open_folder(row),
            None => {}
        }
    }

    /// Трек `view[pos]`: другой трек играет с начала, и видимые треки становятся очередью;
    /// тот же трек - пауза или дальше с того же места.
    pub(crate) fn click_view(&mut self, pos: usize) {
        let Some(&index) = self.view.get(pos) else {
            return;
        };
        // Играющий или отложенный трек: пауза или «играть» с того же места.
        let open = self.parked.is_some() || self.track_open();
        if self.current == Some(index) && open {
            self.toggle_play();
            return;
        }
        self.queue.clone_from(&self.view);
        self.queue_query.clone_from(&self.query);
        self.queue_files = None;
        self.play_index(index);
    }

    /// Открыли окно поиска: в поле текст применённого запроса, вкладка «История» - целиком,
    /// пока текст не правили.
    pub fn search_opened(&mut self) {
        self.search_untouched = true;
        self.ui.set_new_playlist_open(false);
        self.ui.set_new_playlist_name(SharedString::new());
        self.ui.set_new_playlist_error(SharedString::new());
        self.show_tab(SearchTabKind::History);
    }

    /// Набирают текст: открытая вкладка сужается.
    pub fn search_edited(&mut self) {
        self.search_untouched = false;
        self.show_tab(self.ui.get_search_tab());
    }

    /// Перешли на другую вкладку окна поиска.
    pub fn search_tab_changed(&mut self, tab: SearchTabKind) {
        self.show_tab(tab);
    }

    /// Ctrl+Tab в окне поиска: соседняя вкладка по кругу.
    pub fn search_step_tab(&mut self, step: i32) {
        let now = self.ui.get_search_tab();
        let at = SEARCH_TABS.iter().position(|&tab| tab == now).unwrap_or(0);
        let next = SEARCH_TABS[step_index(at, step, SEARCH_TABS.len())];
        self.ui.set_search_tab(next);
        self.show_tab(next);
    }

    /// Чем сужены вкладки: текст в поле, если его правили.
    pub(crate) fn search_filter(&self) -> String {
        if self.search_untouched { String::new() } else { self.ui.get_search_input().into() }
    }

    fn show_tab(&mut self, tab: SearchTabKind) {
        let filter = self.search_filter();
        match tab {
            SearchTabKind::History => self.show_history(&filter),
            SearchTabKind::Catalog => self.show_catalog(&filter),
            SearchTabKind::Playlists => self.show_playlists(&filter),
        }
    }

    /// Enter в поле или «Найти»: поиск по тексту. Пустое поле - ничего, окно остаётся.
    pub fn search_submit(&mut self, typed: &str) {
        let typed = typed.trim();
        if !typed.is_empty() {
            self.apply_query(Some(Query::Text(typed.to_owned())));
        }
    }

    /// Запрос из истории - тот же поиск ещё раз, запрос поднимается наверх.
    pub fn search_pick_history(&mut self, row: usize) {
        if let Some(query) = self.history_rows.get(row).cloned() {
            self.apply_query(Some(query));
        }
    }

    pub fn search_remove_history(&mut self, row: usize) {
        if let Some(query) = self.history_rows.get(row).cloned()
            && self.history.remove(&query)
        {
            self.save_history();
        }
        let filter = self.search_filter();
        self.show_history(&filter);
    }

    /// «Очистить историю»: сначала окно подтверждения.
    pub fn ask_clear_history(&mut self) {
        if self.history.queries.is_empty() {
            return;
        }
        let count = text::queries_label(self.history.queries.len());
        let message = tr(
            format!("Из истории пропадут все запросы: {count}. Вернуть их не получится."),
            format!("All queries leave the history: {count}. They cannot be brought back."),
        );
        self.ask(Confirm::ClearHistory, tr("Очистить историю поиска?", "Clear the search history?"), &message, tr("Очистить", "Clear"));
    }

    /// Подтвердили очистку: запросы уходят, порядок сортировки списков остаётся.
    pub(crate) fn search_clear_history(&mut self) {
        self.ui.set_confirm_open(false);
        if self.history.clear() {
            self.save_history();
        }
        let filter = self.search_filter();
        self.show_history(&filter);
    }

    /// Каталог или ссылка: треки с этим значением поля.
    pub fn search_field(&mut self, kind: CatalogKind, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        self.apply_query(Some(Query::Field(field_from_ui(kind), value.to_owned())));
    }

    /// Кнопка «назад»: из поиска и плейлиста - на уровень папки, откуда в них ушли; из папки -
    /// в папку выше, туда, докуда она была прокручена. Очередь остаётся, пока не включат другой трек.
    pub fn search_back(&mut self) {
        match &self.query {
            None => {}
            Some(Query::Folder(level)) => {
                let parent = browse::parent(level).unwrap_or_default().to_owned();
                let scroll = self.folder_scrolls.pop().map_or(Scroll::Top, Scroll::Offset);
                self.folder.clone_from(&parent);
                self.ui.set_search_open(false);
                self.set_query(level_query(&parent), scroll);
            }
            Some(_) => self.apply_query(level_query(&self.folder.clone())),
        }
    }

    /// Открытый список пропал (удалили плейлист): назад на уровень папки.
    pub(crate) fn leave_to_folder(&mut self) {
        self.set_query(level_query(&self.folder.clone()), Scroll::Top);
    }

    /// Строка папки: войти в неё. Прокрутка уровня запоминается для «назад».
    pub fn open_folder(&mut self, row: usize) {
        let Some(folder) = self.folder_rows.get(row) else {
            return;
        };
        let level = match &self.query {
            Some(Query::Folder(level)) => browse::join(level, &folder.name),
            _ => folder.name.clone(),
        };
        self.folder_scrolls.push(self.ui.get_list_scrolled());
        self.folder.clone_from(&level);
        self.set_query(Some(Query::Folder(level)), Scroll::Top);
    }

    /// Плейлист на вкладке «Плейлисты»: список становится им.
    pub fn open_playlist(&mut self, row: usize) {
        if let Some(name) = self.playlist_rows.get(row).cloned() {
            self.apply_query(Some(Query::Playlist(name)));
        }
    }

    /// Сменили раздел каталога.
    pub fn catalog_kind_changed(&mut self) {
        let filter = self.search_filter();
        self.show_catalog(&filter);
    }

    /// «История»: запросы, в которых есть все набранные слова.
    fn show_history(&mut self, typed: &str) {
        let words = search::words(typed);
        self.history_rows = self
            .history
            .queries
            .iter()
            .filter(|query| search::has_words(&search::words(&query_label(query)), &words))
            .cloned()
            .collect();
        let rows: Vec<HistoryEntry> = self
            .history_rows
            .iter()
            .map(|query| HistoryEntry { text: query_label(query).into(), scope: query_scope(query).into() })
            .collect();
        self.ui.set_search_history(ModelRc::from(Rc::new(VecModel::from(rows))));
        self.ui.set_search_has_history(!self.history.queries.is_empty());
    }

    /// «Каталог»: значения выбранного раздела, в которых есть все набранные слова.
    fn show_catalog(&mut self, typed: &str) {
        let field = field_from_ui(self.ui.get_catalog_kind());
        if self.catalog_cache.as_ref().is_none_or(|(cached, _)| *cached != field) {
            self.catalog_cache = Some((field, search::catalog(&self.tracks, field)));
        }
        let Some((_, entries)) = &self.catalog_cache else {
            return;
        };
        let words = search::words(typed);
        let rows: Vec<CatalogRow> = entries
            .iter()
            .filter(|entry| search::has_words(&search::words(&entry.key), &words))
            .map(catalog_row)
            .collect();
        self.ui.set_catalog(ModelRc::from(Rc::new(VecModel::from(rows))));
    }

    pub(crate) fn save_history(&self) {
        let Some(path) = &self.history_path else {
            return;
        };
        if let Err(err) = self.history.save(path) {
            eprintln!("История поиска не сохранена ({}): {err}", path.display());
        }
    }
}

/// Исполнитель по кускам для строки со ссылками: имена - ссылки, «feat.» и запятые - текст.
pub fn artist_links(artist: Option<&str>) -> ModelRc<LinkPart> {
    let parts: Vec<LinkPart> = artist_pieces(artist.unwrap_or_default())
        .into_iter()
        .map(|piece| LinkPart { text: piece.text.into(), link: piece.name, gap: piece.gap })
        .collect();
    ModelRc::from(Rc::new(VecModel::from(parts)))
}

fn catalog_row(entry: &CatalogEntry) -> CatalogRow {
    CatalogRow {
        value: entry.value.as_str().into(),
        detail: entry.artist.as_deref().unwrap_or_default().into(),
        count: text::tracks_label(entry.count).into(),
    }
}

/// Текст запроса в поле в шапке и в истории: у папки - её имя.
fn query_label(query: &Query) -> String {
    match query {
        Query::Folder(level) => browse::name(level).to_owned(),
        _ => query.text().to_owned(),
    }
}

/// Список - главная или уровень папки (не поиск и не плейлист).
fn browsing(query: Option<&Query>) -> bool {
    matches!(query, None | Some(Query::Folder(_)))
}

/// Запрос уровня папки: у главной - `None`.
fn level_query(level: &str) -> Option<Query> {
    if level.is_empty() { None } else { Some(Query::Folder(level.to_owned())) }
}

/// Уровень папки `dir` внутри папки с музыкой (части через `/`); вне её - `None`.
fn level_of(music_dir: &Path, dir: &Path) -> Option<String> {
    let rest = dir.strip_prefix(music_dir).ok()?;
    let parts: Vec<_> = rest.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
    Some(parts.join("/"))
}

/// Плашка области у запроса: поле, «Плейлист», «Папка»; у текста пусто.
fn query_scope(query: &Query) -> &'static str {
    match query {
        Query::Text(_) => "",
        Query::Field(field, _) => scope_label(*field),
        Query::Playlist(_) => tr("Плейлист", "Playlist"),
        Query::Folder(_) => tr("Папка", "Folder"),
    }
}

/// Номер соседа `at` через `step` в списке из `len` по кругу.
fn step_index(at: usize, step: i32, len: usize) -> usize {
    let len = i64::try_from(len).unwrap_or(1).max(1);
    let at = i64::try_from(at).unwrap_or(0);
    usize::try_from((at + i64::from(step)).rem_euclid(len)).unwrap_or(0)
}

/// Куда прокрутить новый список.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Scroll {
    /// К началу; у уровня папки после поиска - туда, где он был перед уходом в поиск.
    Top,
    /// На столько пикселей от начала (сколько влезет).
    Offset(f32),
    /// Трек (номер в `tracks`) по центру списка, сколько влезет; его нет в списке - к началу.
    Track(usize),
}

/// Подпись области поля.
fn scope_label(field: Field) -> &'static str {
    match field {
        Field::Title => tr("Название", "Title"),
        Field::Artist => tr("Исполнитель", "Artist"),
        Field::Album => tr("Альбом", "Album"),
        Field::Genre => tr("Жанр", "Genre"),
        Field::Year => tr("Год", "Year"),
    }
}

fn field_from_ui(kind: CatalogKind) -> Field {
    match kind {
        CatalogKind::Artist => Field::Artist,
        CatalogKind::Album => Field::Album,
        CatalogKind::Genre => Field::Genre,
        CatalogKind::Year => Field::Year,
    }
}

#[cfg(test)]
mod tests {
    use super::{level_of, step_index};
    use std::path::Path;

    #[test]
    fn levels_inside_the_music_folder() {
        let music = Path::new("/m");
        assert_eq!(level_of(music, Path::new("/m")).as_deref(), Some(""));
        assert_eq!(level_of(music, Path::new("/m/Rock/Live")).as_deref(), Some("Rock/Live"));
        assert_eq!(level_of(music, Path::new("/other")), None);
    }

    #[test]
    fn tabs_step_around() {
        assert_eq!(step_index(0, 1, 4), 1);
        assert_eq!(step_index(3, 1, 4), 0);
        assert_eq!(step_index(0, -1, 4), 3);
        assert_eq!(step_index(2, -1, 4), 1);
        assert_eq!(step_index(0, 1, 1), 0);
    }
}
