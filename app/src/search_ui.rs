//! Поиск по библиотеке: что видно в списке, очередь воспроизведения, окно поиска с историей
//! запросов, каталогом (исполнители, альбомы, жанры, годы), подборками и плейлистами.
//!
//! `tracks` - вся библиотека, `view` - номера треков, которые сейчас в списке. Включили трек -
//! видимый список становится очередью: «вперёд», «назад» и конец трека идут по ней.
//! У главного списка порядок - `settings.tracks_sort` (по нему отсортированы сами `tracks`),
//! у каждого отфильтрованного - свой, из `history.sorts`.

use std::rc::Rc;

use player_core::library::{self, SortBy, SortOrder};
use player_core::search::{self, CatalogEntry, Collection, Field, Query, SearchIndex, artist_pieces};
use player_core::settings::{SearchTab, Settings};
use player_core::{folder_lists, playlists, stats};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::app::{App, Confirm};
use crate::i18n::tr;
use crate::library_ui::sort_to_ui;
use crate::{AppWindow, CatalogKind, CatalogRow, HistoryEntry, LinkPart, SearchTabKind, SearchTabSetting, SortLabels, text};

impl App {
    /// Треки поменялись (скан, сортировка, папка): индекс поиска заново, список и очередь
    /// отбираются тем же запросом, что и раньше. Прокрутка списка не сбрасывается.
    pub(crate) fn library_changed(&mut self) {
        self.index = SearchIndex::new(&self.tracks);
        self.catalog_cache = None;
        self.view = self.select(self.query.as_ref());
        self.queue = self.select(self.queue_query.as_ref());
        self.show_view();
        self.find_current();
        self.sync_media();
    }

    /// Теги одного трека переписаны: индекс поиска заново, список остаётся как был.
    pub(crate) fn track_retagged(&mut self, index: usize) {
        self.index = SearchIndex::new(&self.tracks);
        self.catalog_cache = None;
        if let (Some(row), Some(track)) = (self.view.iter().position(|&shown| shown == index), self.tracks.get(index)) {
            self.rows.set_track(row, track);
        }
    }

    /// Номера треков по запросу в порядке его списка; без запроса - все.
    fn select(&self, query: Option<&Query>) -> Vec<usize> {
        let Some(query) = query else {
            return (0..self.tracks.len()).collect();
        };
        let mut found = match query {
            Query::Text(_) | Query::Field(..) => self.index.find(query),
            Query::Collection(kind) => stats::collection(&self.tracks, &self.favorites, *kind),
            Query::Playlist(name) => self.playlist_tracks(name),
            Query::Folder(name) => match &self.settings.music_dir {
                Some(music_dir) => folder_lists::tracks_of(&self.tracks, music_dir, name),
                None => Vec::new(),
            },
        };
        library::sort_indices(&self.tracks, &mut found, self.history.sort_for(query));
        found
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

    /// Список и очередь отбираются заново тем же запросом: поменялись избранное, плейлист,
    /// порядок. Прокрутка списка не сбрасывается.
    pub(crate) fn refresh_lists(&mut self) {
        self.view = self.select(self.query.as_ref());
        self.queue = self.select(self.queue_query.as_ref());
        self.show_view();
    }

    /// Показывает `view` в списке и отмечает в нём играющий трек.
    pub(crate) fn show_view(&mut self) {
        self.rows.set_tracks(self.view.iter().filter_map(|&index| self.tracks.get(index)));
        let empty = if self.query.is_some() && self.view.is_empty() && !self.tracks.is_empty() {
            SharedString::from(tr("Ничего не найдено", "Nothing found"))
        } else {
            self.library_note.clone()
        };
        self.ui.set_tracks_empty_text(empty);
        self.set_current(self.current);
        self.show_selection();
    }

    /// Применить запрос (`None` - все треки): список, поле в шапке, кнопка «назад»; окно поиска
    /// закрывается, запрос - наверх истории. Очередь не меняется, пока не включат трек из нового списка.
    fn apply_query(&mut self, query: Option<Query>) {
        self.apply_query_at(query, None);
    }

    /// То же, а список прокручивается к треку `scroll_to` (номер в `tracks`).
    fn apply_query_at(&mut self, query: Option<Query>, scroll_to: Option<usize>) {
        if let Some(query) = &query
            && self.history.push(query)
        {
            self.save_history();
        }
        self.ui.set_search_open(false);
        let scroll = match scroll_to {
            Some(index) => Scroll::Track(index),
            None => Scroll::Top,
        };
        self.set_query(query, scroll);
    }

    /// Новый список без истории и без окна поиска. Уход из всей библиотеки запоминает, докуда
    /// она прокручена, возврат в неё (без своей прокрутки) - возвращает туда.
    pub(crate) fn set_query(&mut self, query: Option<Query>, scroll: Scroll) {
        if self.query.is_none() && query.is_some() {
            self.library_scroll = Some(self.ui.get_list_scrolled());
        }
        let scroll = match (&query, scroll) {
            (None, Scroll::Top) => self.library_scroll.take().map_or(Scroll::Top, Scroll::Offset),
            (_, scroll) => scroll,
        };
        self.view = self.select(query.as_ref());
        self.query = query;
        self.show_query();
        self.show_view();
        let (row, offset) = match scroll {
            Scroll::Top => (None, 0.0),
            Scroll::Track(index) => (self.view.iter().position(|&shown| shown == index), 0.0),
            Scroll::Offset(offset) => (None, offset),
        };
        self.ui.set_list_scroll_row(row.and_then(|row| i32::try_from(row).ok()).unwrap_or(-1));
        self.ui.set_list_scroll_offset(offset);
        self.list_generation += 1;
        self.ui.set_list_generation(self.list_generation);
    }

    /// Поле в шапке и сортировка - по применённому запросу.
    pub(crate) fn show_query(&self) {
        let query = self.query.as_ref();
        self.ui.set_search_label(query.map(query_label).unwrap_or_default().into());
        self.ui.set_search_scope(query.map(query_scope).unwrap_or_default().into());
        self.ui.set_search_active(query.is_some());
        // В поле окна поиска - текст запроса; у подборки и плейлиста там пусто.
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
        let natural = match &self.query {
            Some(Query::Collection(_)) => Some(tr("Как в подборке", "As in the collection")),
            Some(Query::Playlist(_)) => Some(tr("Как в плейлисте", "As in the playlist")),
            Some(Query::Folder(_)) => Some(tr("Как в папке", "As in the folder")),
            _ => None,
        };
        if let Some(label) = natural {
            self.ui.global::<SortLabels>().set_natural(label.into());
        }
        self.ui.set_sort_has_natural(natural.is_some());
        self.ui.set_sort_subtitle(subtitle.into());
        self.ui.set_tracks_sort(sort_to_ui(order));
    }

    /// Выбрали порядок в окне «Сортировка»: главный список - для всей библиотеки (в настройки),
    /// отфильтрованный - только для своего запроса (в историю поиска).
    pub(crate) fn sort_current_list(&mut self, order: SortOrder) {
        let Some(query) = self.query.clone() else {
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
        self.view = self.select(Some(&query));
        if self.queue_query.as_ref().is_some_and(|queued| queued.same_as(&query)) {
            self.queue.clone_from(&self.view);
        }
        self.show_view();
        self.show_sort();
    }

    /// Щелчок по карточке: другой трек играет с начала, и видимый список становится очередью;
    /// тот же трек - пауза или дальше с того же места.
    pub fn click_track(&mut self, row: usize) {
        let Some(&index) = self.view.get(row) else {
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

    /// Ctrl+Tab в окне поиска: соседняя вкладка по кругу, «История» - первая.
    pub fn search_step_tab(&mut self, step: i32) {
        let mut order = vec![SearchTabKind::History];
        order.extend(self.ui.get_search_tabs().iter());
        let now = self.ui.get_search_tab();
        let at = order.iter().position(|&tab| tab == now).unwrap_or(0);
        let next = order[step_index(at, step, order.len())];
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
            SearchTabKind::Favorites => self.show_tab_tracks(Collection::Favorites, &filter),
            SearchTabKind::MostPlayed => self.show_tab_tracks(Collection::MostPlayed, &filter),
            SearchTabKind::RecentlyAdded => self.show_tab_tracks(Collection::RecentlyAdded, &filter),
            SearchTabKind::RecentlyPlayed => self.show_tab_tracks(Collection::RecentlyPlayed, &filter),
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
        self.ui.set_confirm_title(tr("Очистить историю поиска?", "Clear the search history?").into());
        let count = text::queries_label(self.history.queries.len());
        let message = tr(
            format!("Из истории пропадут все запросы: {count}. Вернуть их не получится."),
            format!("All queries leave the history: {count}. They cannot be brought back."),
        );
        self.ui.set_confirm_message(message.into());
        self.ui.set_confirm_button(tr("Очистить", "Clear").into());
        self.confirm = Confirm::ClearHistory;
        self.ui.set_confirm_open(true);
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

    /// Кнопка «назад»: снова вся библиотека. Очередь остаётся, пока не включат другой трек.
    pub fn search_back(&mut self) {
        self.apply_query(None);
    }

    /// Трек на вкладке подборки: список становится подборкой и прокручивается к нему,
    /// трек не включается.
    pub fn pick_tab_track(&mut self, row: usize) {
        if let (Some(kind), Some(&index)) = (self.tab_collection, self.tab_tracks.get(row)) {
            self.apply_query_at(Some(Query::Collection(kind)), Some(index));
        }
    }

    /// Плейлист или папка на вкладке «Плейлисты»: список становится ими.
    pub fn open_playlist(&mut self, row: usize) {
        if let Some(query) = self.playlist_rows.get(row).cloned() {
            self.apply_query(Some(query));
        }
    }

    /// Сменили раздел каталога.
    pub fn catalog_kind_changed(&mut self) {
        let filter = self.search_filter();
        self.show_catalog(&filter);
    }

    /// Настройки: переставить вкладку окна поиска.
    pub fn move_search_tab(&mut self, from: usize, to: usize) {
        let tabs = &mut self.settings.search_tabs;
        if from >= tabs.len() || to >= tabs.len() || from == to {
            return;
        }
        let tab = tabs.remove(from);
        tabs.insert(to, tab);
        show_search_tabs(&self.ui, &self.settings);
        self.save_settings();
    }

    /// Переключатель у вкладки в настройках: показать её в окне поиска или скрыть.
    pub fn set_search_tab_shown(&mut self, index: usize, shown: bool) {
        let Some(&tab) = self.settings.search_tabs.get(index) else {
            return;
        };
        let hidden = &mut self.settings.hidden_search_tabs;
        hidden.retain(|&other| other != tab);
        if !shown {
            hidden.push(tab);
        }
        show_search_tabs(&self.ui, &self.settings);
        self.save_settings();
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

    /// «Вкладки»: значения выбранного раздела, в которых есть все набранные слова.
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

    /// Вкладка подборки: треки, в названии, исполнителе или альбоме которых есть все набранные
    /// слова; справа - длительность, сколько раз слушали или когда.
    fn show_tab_tracks(&mut self, kind: Collection, typed: &str) {
        let words = search::words(typed);
        let now = std::time::SystemTime::now();
        self.tab_collection = Some(kind);
        self.tab_tracks = stats::collection(&self.tracks, &self.favorites, kind)
            .into_iter()
            .filter(|&index| {
                let track = &self.tracks[index];
                let text = [Some(track.title.as_str()), track.artist.as_deref(), track.album.as_deref()];
                search::has_words(&search::words(&text.iter().flatten().copied().collect::<Vec<_>>().join(" ")), &words)
            })
            .collect();
        let rows: Vec<crate::TabTrack> = self
            .tab_tracks
            .iter()
            .map(|&index| {
                let track = &self.tracks[index];
                let detail = match kind {
                    Collection::Favorites => track.duration.map(|duration| text::clock(duration.as_secs())),
                    Collection::MostPlayed => Some(text::times_label(track.plays)),
                    Collection::RecentlyAdded => track.added.map(|time| text::day_label(time, now)),
                    Collection::RecentlyPlayed => track.last_played.map(|time| text::moment_label(time, now)),
                };
                crate::TabTrack {
                    title: track.title.as_str().into(),
                    artist: track.artist.as_deref().unwrap_or_default().into(),
                    detail: detail.unwrap_or_default().into(),
                }
            })
            .collect();
        self.ui.set_tab_tracks(ModelRc::from(Rc::new(VecModel::from(rows))));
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

/// Вкладки после «Истории»: видимые - в окно поиска, все с отметкой «показана» - в настройки.
pub fn show_search_tabs(ui: &AppWindow, settings: &Settings) {
    let shown = |tab: &SearchTab| !settings.hidden_search_tabs.contains(tab);
    let visible: Vec<SearchTabKind> = settings.search_tabs.iter().filter(|tab| shown(tab)).map(tab_kind).collect();
    let all: Vec<SearchTabSetting> =
        settings.search_tabs.iter().map(|tab| SearchTabSetting { kind: tab_kind(tab), shown: shown(tab) }).collect();
    ui.set_search_tabs(ModelRc::from(Rc::new(VecModel::from(visible))));
    ui.set_search_tab_settings(ModelRc::from(Rc::new(VecModel::from(all))));
}

fn tab_kind(tab: &SearchTab) -> SearchTabKind {
    match tab {
        SearchTab::Catalog => SearchTabKind::Catalog,
        SearchTab::Playlists => SearchTabKind::Playlists,
        SearchTab::Favorites => SearchTabKind::Favorites,
        SearchTab::MostPlayed => SearchTabKind::MostPlayed,
        SearchTab::RecentlyAdded => SearchTabKind::RecentlyAdded,
        SearchTab::RecentlyPlayed => SearchTabKind::RecentlyPlayed,
    }
}

/// Текст запроса в поле в шапке и в истории: у подборки - её название.
fn query_label(query: &Query) -> String {
    match query {
        Query::Collection(kind) => collection_label(*kind).to_owned(),
        _ => query.text().to_owned(),
    }
}

/// Плашка области у запроса: поле, «Подборка», «Плейлист», «Папка»; у текста пусто.
fn query_scope(query: &Query) -> &'static str {
    match query {
        Query::Text(_) => "",
        Query::Field(field, _) => scope_label(*field),
        Query::Collection(_) => tr("Подборка", "Collection"),
        Query::Playlist(_) => tr("Плейлист", "Playlist"),
        Query::Folder(_) => tr("Папка", "Folder"),
    }
}

pub(crate) fn collection_label(kind: Collection) -> &'static str {
    match kind {
        Collection::Favorites => tr("Избранное", "Favorites"),
        Collection::MostPlayed => tr("Самые прослушиваемые", "Most played"),
        Collection::RecentlyAdded => tr("Недавно добавленные", "Recently added"),
        Collection::RecentlyPlayed => tr("Недавно воспроизводимые", "Recently played"),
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
    /// К началу; у всей библиотеки - туда, где она была перед уходом в отбор.
    Top,
    /// К треку (номер в `tracks`): он посередине.
    Track(usize),
    /// На столько пикселей от начала (сколько влезет).
    Offset(f32),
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
    use super::step_index;

    #[test]
    fn tabs_step_around() {
        assert_eq!(step_index(0, 1, 4), 1);
        assert_eq!(step_index(3, 1, 4), 0);
        assert_eq!(step_index(0, -1, 4), 3);
        assert_eq!(step_index(2, -1, 4), 1);
        assert_eq!(step_index(0, 1, 1), 0);
    }
}
