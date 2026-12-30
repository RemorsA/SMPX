//! Окно «О треке»: название, исполнитель, альбом и длительность из библиотеки - сразу,
//! крупная обложка и теги - из файла в фоне. Кнопка «Изменить» включает правку тегов:
//! она копится здесь и пишется в файл по «Сохранить», в фоне.

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread;

use player_core::cover;
use player_core::library::Track;
use player_core::tag_edit::{self, CoverChange, NewField, NewKey, TagEdit};
use player_core::tags::{self, FieldSource, ItemKey, TrackTags};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};

use crate::app::App;
use crate::i18n::tr;
use crate::platform::dialogs;
use crate::search_ui::artist_links;
use crate::text;
use crate::{EditRow, InfoEdit, TagRow, TrackInfo, in_main_thread};

/// Сторона обложки в окне «О треке» в логических пикселях, как в `track-info.slint`.
const COVER_SIZE: f32 = 240.0;
/// Слово длиннее стольких букв не влезает в строку значения тега (около 260 px шрифтом 12 px).
const LONG_WORD: usize = 36;
/// Значение длиннее стольких букв правится в поле на несколько строк.
const LONG_VALUE: usize = 80;
/// Обложка больше этого не берётся: в теге она раздует каждый файл.
const MAX_COVER_BYTES: u64 = 20 * 1024 * 1024;
/// Первый пункт списка «Добавить поле»: подпись, а не поле.
fn add_placeholder() -> &'static str {
    tr("Добавить поле…", "Add a field…")
}

/// Правка тегов в окне «О треке».
pub struct EditState {
    lines: Vec<EditLine>,
    /// Поля из файла, убранные кнопкой ×.
    removed: Vec<FieldSource>,
    cover: CoverChange,
    rows: Rc<VecModel<EditRow>>,
    /// Пункты «Добавить поле» без заглушки: как `addable_fields`, без уже добавленных.
    addable: Vec<NewField>,
    saving: bool,
}

struct EditLine {
    origin: Origin,
    /// Имя своего нового поля; у остальных не используется.
    name: String,
    value: String,
}

enum Origin {
    /// Поле из файла и его значение до правки.
    Existing(FieldSource, String),
    /// Новое поле; `None` - своё, с именем из строки.
    New(Option<ItemKey>),
}

/// Выбранная обложка: байты файла для тега и уменьшенная картинка для окна.
type PickedCover = (Vec<u8>, SharedPixelBuffer<Rgba8Pixel>);

/// Что прочитано после записи для окна и списка.
struct Saved {
    track: Track,
    tags: Result<TrackTags, String>,
    cover: Option<SharedPixelBuffer<Rgba8Pixel>>,
}

impl App {
    /// Окно «О треке» для играющего трека: с экрана «Сейчас играет».
    pub fn show_current_info(&mut self) {
        if let Some(index) = self.current {
            self.show_track_info(index);
        }
    }

    /// Открывает окно «О треке» для трека библиотеки.
    pub(crate) fn show_track_info(&mut self, index: usize) {
        let Some(track) = self.track(index) else {
            return;
        };
        let info = info_from_track(track);
        let path = track.path.clone();
        self.info_generation += 1;
        let generation = self.info_generation;
        self.end_edit();
        self.ui.set_info(info);
        self.ui.set_info_open(true);

        self.info_path = Some(path.clone());
        self.info_tags = None;
        let side = self.info_cover_side();
        thread::spawn(move || {
            let cover = read_cover_pixels(&path, side);
            let tags = tags::read_tags(&path).map_err(|err| err.to_string());
            in_main_thread(move |app| app.info_ready(generation, cover, tags));
        });
    }

    /// Обложка и теги дочитаны. Окно успели открыть для другого трека - результат не нужен.
    fn info_ready(
        &mut self,
        generation: u64,
        cover: Option<SharedPixelBuffer<Rgba8Pixel>>,
        tags: Result<TrackTags, String>,
    ) {
        if generation != self.info_generation {
            return;
        }
        let mut info = self.ui.get_info();
        info.loading = false;
        info.has_cover = cover.is_some();
        info.cover = cover.map(Image::from_rgba8).unwrap_or_default();
        set_info_tags(&mut info, &tags);
        self.info_tags = tags.ok();
        self.ui.set_info(info);
    }

    /// Сторона обложки в настоящих пикселях: на HiDPI картинка крупнее.
    fn info_cover_side(&self) -> u32 {
        (COVER_SIZE * self.ui.window().scale_factor()).ceil() as u32
    }

    /// Кнопка «Изменить»: строки правки из прочитанных тегов.
    pub fn start_edit(&mut self) {
        let Some(tags) = &self.info_tags else {
            return;
        };
        let Some(target) = tags.target else {
            return;
        };
        // Служебные поля в правку не попадают и в файле остаются как были.
        let shown = || tags.fields.iter().filter(|field| !field.technical);
        let lines: Vec<EditLine> = shown()
            .map(|field| EditLine {
                origin: Origin::Existing(field.source.clone(), field.value.clone()),
                name: field.name.clone(),
                value: field.value.clone(),
            })
            .collect();
        let rows = shown()
            .map(|field| EditRow {
                name: field.name.as_str().into(),
                value: field.value.as_str().into(),
                added: false,
                custom: false,
                multiline: is_long(field.key, &field.value),
            })
            .collect::<Vec<_>>();
        let rows = Rc::new(VecModel::from(rows));
        let info = self.ui.get_info();
        let edit = self.ui.global::<InfoEdit>();
        edit.set_kind(tags::kind_name(target).into());
        edit.set_rows(ModelRc::from(rows.clone()));
        edit.set_cover(info.cover);
        edit.set_has_cover(info.has_cover);
        edit.set_error(SharedString::new());
        edit.set_saving(false);
        edit.set_editing(true);
        self.edit = Some(EditState {
            lines,
            removed: Vec::new(),
            cover: CoverChange::Keep,
            rows,
            addable: tag_edit::addable_fields(tags),
            saving: false,
        });
        self.show_addable();
    }

    /// «Отмена» или крестик: правка забывается, файл не тронут.
    pub fn cancel_edit(&mut self) {
        self.end_edit();
    }

    fn end_edit(&mut self) {
        self.edit = None;
        let edit = self.ui.global::<InfoEdit>();
        edit.set_editing(false);
        edit.set_saving(false);
        edit.set_picking_cover(false);
        edit.set_error(SharedString::new());
        edit.set_rows(ModelRc::default());
    }

    /// Набранное значение. Строку модели не трогаем: поле ввода и так показывает набранное.
    pub fn edit_value(&mut self, index: usize, value: String) {
        if let Some(line) = self.edit.as_mut().and_then(|edit| edit.lines.get_mut(index)) {
            line.value = value;
        }
    }

    pub fn edit_name(&mut self, index: usize, name: String) {
        if let Some(line) = self.edit.as_mut().and_then(|edit| edit.lines.get_mut(index)) {
            line.name = name;
        }
    }

    /// Кнопка × у строки: поле из файла удалится при сохранении, новое просто пропадёт.
    pub fn remove_edit_field(&mut self, index: usize) {
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        if index >= edit.lines.len() || edit.saving {
            return;
        }
        let line = edit.lines.remove(index);
        edit.rows.remove(index);
        if let Origin::Existing(source, _) = line.origin {
            edit.removed.push(source);
        }
        self.show_addable();
    }

    /// Пункт списка «Добавить поле»: новая пустая строка в конце.
    pub fn add_edit_field(&mut self, index: usize) {
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        let Some(field) = edit.available().nth(index).cloned() else {
            return;
        };
        let name = if field.key.is_some() { field.label.clone() } else { String::new() };
        edit.rows.push(EditRow {
            name: name.as_str().into(),
            value: SharedString::new(),
            added: true,
            custom: field.key.is_none(),
            multiline: is_long(field.key, ""),
        });
        edit.lines.push(EditLine {
            origin: Origin::New(field.key),
            name,
            value: String::new(),
        });
        self.show_addable();
    }

    /// Пункты «Добавить поле»: без тех, что уже добавлены в этой правке.
    fn show_addable(&self) {
        let Some(edit) = &self.edit else {
            return;
        };
        let mut items: Vec<SharedString> = vec![add_placeholder().into()];
        items.extend(edit.available().map(|field| match field.key {
            Some(_) => field.label.as_str().into(),
            None => format!("{}…", field.label).into(),
        }));
        self.ui.global::<InfoEdit>().set_addable(ModelRc::new(VecModel::from(items)));
    }

    /// «Заменить обложку»: системный диалог выбора файла в отдельном потоке.
    pub fn pick_cover(&mut self) {
        let Some(path) = self.info_path.clone() else {
            return;
        };
        let ui_edit = self.ui.global::<InfoEdit>();
        if self.edit.is_none() || ui_edit.get_picking_cover() {
            return;
        }
        ui_edit.set_picking_cover(true);
        let generation = self.info_generation;
        let side = self.info_cover_side();
        thread::spawn(move || {
            let picked = dialogs::pick_file(
                tr("Обложка", "Cover"),
                path.parent(),
                (tr("Картинки JPEG и PNG", "JPEG and PNG images"), &["jpg", "jpeg", "png", "JPG", "JPEG", "PNG"]),
            )
            .map(|file| read_picture(&file, side));
            in_main_thread(move |app| app.cover_picked(generation, picked));
        });
    }

    /// Диалог закрыт: `None` - ничего не выбрали.
    fn cover_picked(&mut self, generation: u64, picked: Option<Result<PickedCover, String>>) {
        let ui_edit = self.ui.global::<InfoEdit>();
        ui_edit.set_picking_cover(false);
        if generation != self.info_generation {
            return;
        }
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        match picked {
            None => {}
            Some(Ok((bytes, pixels))) => {
                edit.cover = CoverChange::Replace(bytes);
                ui_edit.set_cover(Image::from_rgba8(pixels));
                ui_edit.set_has_cover(true);
                ui_edit.set_error(SharedString::new());
            }
            Some(Err(err)) => ui_edit.set_error(err.into()),
        }
    }

    /// «Убрать» обложку: при сохранении из файла уйдут все картинки.
    pub fn remove_cover(&mut self) {
        if let Some(edit) = self.edit.as_mut() {
            edit.cover = CoverChange::Remove;
            let ui_edit = self.ui.global::<InfoEdit>();
            ui_edit.set_has_cover(false);
            ui_edit.set_cover(Image::default());
        }
    }

    /// «Сохранить»: запись в фоне. Ничего не поменяли - просто выход из правки.
    pub fn save_edit(&mut self) {
        let (Some(edit), Some(path), Some(before)) = (self.edit.as_mut(), &self.info_path, &self.info_tags) else {
            return;
        };
        if edit.saving {
            return;
        }
        let tag_edit = edit.to_tag_edit();
        if tag_edit.is_empty() {
            self.end_edit();
            return;
        }
        edit.saving = true;
        let ui_edit = self.ui.global::<InfoEdit>();
        ui_edit.set_saving(true);
        ui_edit.set_error(SharedString::new());

        let generation = self.info_generation;
        let path = path.clone();
        let before = before.clone();
        let side = self.info_cover_side();
        thread::spawn(move || {
            let result = tag_edit::save_tags(&path, &before, &tag_edit).map_err(|err| err.to_string()).map(|()| Saved {
                track: Track::read(path.clone()),
                tags: tags::read_tags(&path).map_err(|err| err.to_string()),
                cover: read_cover_pixels(&path, side),
            });
            in_main_thread(move |app| app.edit_saved(generation, path, result));
        });
    }

    /// Запись закончилась. Список и плеер обновляются всегда, окно - если оно всё ещё про этот трек.
    fn edit_saved(&mut self, generation: u64, path: PathBuf, result: Result<Saved, String>) {
        let same_window = generation == self.info_generation;
        let saved = match result {
            Ok(saved) => saved,
            Err(err) => {
                if same_window && let Some(edit) = self.edit.as_mut() {
                    edit.saving = false;
                    let ui_edit = self.ui.global::<InfoEdit>();
                    ui_edit.set_saving(false);
                    ui_edit.set_error(tr(format!("Не сохранено: {err}"), format!("Not saved: {err}")).into());
                }
                return;
            }
        };

        if let Some(index) = self.tracks.iter().position(|track| track.path == path) {
            // Дата появления в библиотеке после правки та же: трек не уезжает в «новые».
            let added = self.tracks[index].added;
            self.tracks[index] = Track { added, ..saved.track.clone() };
            self.track_retagged(index);
        } else if let Some(track) = self.outside.iter_mut().find(|track| track.path == path) {
            *track = saved.track.clone();
        }
        if self.current_path.as_ref() == Some(&path) {
            self.ui.set_now_title(saved.track.title.as_str().into());
            self.ui.set_now_artist(saved.track.artist.as_deref().unwrap_or_default().into());
            self.ui.set_now_artist_parts(artist_links(saved.track.artist.as_deref()));
            self.ui.set_now_album(saved.track.album.as_deref().unwrap_or_default().into());
            // Обложка в футере и акцентный цвет - по новой обложке.
            self.load_cover(path.clone());
        }

        if !same_window {
            return;
        }
        self.end_edit();
        let mut info = info_from_track(&saved.track);
        info.loading = false;
        info.has_cover = saved.cover.is_some();
        info.cover = saved.cover.map(Image::from_rgba8).unwrap_or_default();
        set_info_tags(&mut info, &saved.tags);
        self.info_tags = saved.tags.ok();
        self.ui.set_info(info);
    }
}

impl EditState {
    /// Что можно добавить сейчас: поле с ключом - один раз, своё - сколько угодно.
    fn available(&self) -> impl Iterator<Item = &NewField> {
        self.addable.iter().filter(|field| {
            field.key.is_none()
                || !self.lines.iter().any(|line| matches!(line.origin, Origin::New(key) if key == field.key))
        })
    }

    /// Правка для записи: изменённые и убранные поля, новые с непустыми значениями, обложка.
    fn to_tag_edit(&self) -> TagEdit {
        let mut edit = TagEdit {
            cover: self.cover.clone(),
            ..TagEdit::default()
        };
        for line in &self.lines {
            match &line.origin {
                Origin::Existing(source, original) => {
                    if line.value.trim() != original.trim() {
                        edit.changed.push((source.clone(), line.value.clone()));
                    }
                }
                Origin::New(key) => {
                    if line.value.trim().is_empty() {
                        continue;
                    }
                    let key = match key {
                        Some(key) => NewKey::Item(*key),
                        None => NewKey::Own(line.name.clone()),
                    };
                    edit.added.push((key, line.value.clone()));
                }
            }
        }
        edit.changed.extend(self.removed.iter().map(|source| (source.clone(), String::new())));
        edit
    }
}

/// Название, исполнитель, альбом и длительность из библиотеки; остальное ещё читается.
fn info_from_track(track: &Track) -> TrackInfo {
    TrackInfo {
        title: track.title.as_str().into(),
        artist: track.artist.as_deref().unwrap_or_default().into(),
        artist_parts: artist_links(track.artist.as_deref()),
        album: track.album.as_deref().unwrap_or_default().into(),
        duration: track.duration.map(|d| text::clock(d.as_secs())).unwrap_or_default().into(),
        loading: true,
        ..TrackInfo::default()
    }
}

fn set_info_tags(info: &mut TrackInfo, tags: &Result<TrackTags, String>) {
    match tags {
        Ok(tags) => {
            info.tags_kind = tags.kind.unwrap_or_default().into();
            info.can_edit = tags.target.is_some();
            let rows: Vec<TagRow> = tags
                .fields
                .iter()
                .filter(|field| !field.technical)
                .map(|field| TagRow {
                    long_word: has_long_word(&field.value),
                    name: field.name.as_str().into(),
                    value: field.value.as_str().into(),
                })
                .collect();
            info.tags = ModelRc::new(VecModel::from(rows));
            info.error = SharedString::new();
        }
        Err(err) => {
            info.can_edit = false;
            info.tags = ModelRc::default();
            info.error = tr(format!("Теги не прочитаны: {err}"), format!("Tags were not read: {err}")).into();
        }
    }
}

fn read_cover_pixels(path: &std::path::Path, side: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    cover::read_cover(path, side)
        .map(|cover| SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&cover.rgba, cover.width, cover.height))
}

/// Читает выбранную картинку для обложки: байты как есть - в тег, уменьшенную - в окно.
fn read_picture(path: &std::path::Path, side: u32) -> Result<PickedCover, String> {
    let file = fs::File::open(path)
        .map_err(|err| tr(format!("картинка не открылась: {err}"), format!("the image did not open: {err}")))?;
    let mut bytes = Vec::new();
    file.take(MAX_COVER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| tr(format!("картинка не прочиталась: {err}"), format!("the image was not read: {err}")))?;
    if bytes.len() as u64 > MAX_COVER_BYTES {
        return Err(tr("картинка больше 20 МБ", "the image is larger than 20 MB").to_owned());
    }
    let cover = cover::cover_from_image(&bytes, side).ok_or(tr("это не картинка JPEG или PNG", "this is not a JPEG or PNG image"))?;
    let pixels = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&cover.rgba, cover.width, cover.height);
    Ok((bytes, pixels))
}

/// Править ли значение в поле на несколько строк: текст песни, комментарий, длинное или с переводами строк.
fn is_long(key: Option<ItemKey>, value: &str) -> bool {
    matches!(key, Some(ItemKey::UnsyncLyrics | ItemKey::Lyrics | ItemKey::Comment))
        || value.contains('\n')
        || value.chars().count() > LONG_VALUE
}

/// Есть ли слово, которое перенос по словам не разобьёт: обычно это ссылка.
fn has_long_word(text: &str) -> bool {
    text.split_whitespace().any(|word| word.chars().count() > LONG_WORD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_word_is_a_word_longer_than_a_line() {
        assert!(has_long_word("см. https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL01"));
        assert!(!has_long_word("Гостиница «Космос» (Deluxe Edition)"));
        assert!(!has_long_word("https://youtu.be/abc"));
        assert!(!has_long_word(""));
    }

    fn state(lines: Vec<EditLine>) -> EditState {
        EditState {
            lines,
            removed: Vec::new(),
            cover: CoverChange::Keep,
            rows: Rc::new(VecModel::default()),
            addable: vec![
                NewField { label: "Своё поле".into(), key: None },
                NewField { label: "Альбом".into(), key: Some(ItemKey::AlbumTitle) },
            ],
            saving: false,
        }
    }

    #[test]
    fn edit_has_only_changed_removed_and_filled_fields() {
        let mut edit = state(vec![
            EditLine {
                origin: Origin::Existing(FieldSource::Item(0), "Song".into()),
                name: "Название".into(),
                value: " Song ".into(),
            },
            EditLine {
                origin: Origin::Existing(FieldSource::Item(1), "Old".into()),
                name: "Исполнитель".into(),
                value: "New".into(),
            },
            EditLine {
                origin: Origin::New(Some(ItemKey::AlbumTitle)),
                name: "Альбом".into(),
                value: "Album".into(),
            },
            EditLine {
                origin: Origin::New(None),
                name: "Mood".into(),
                value: "  ".into(),
            },
        ]);
        edit.removed.push(FieldSource::UserText("Rip".into()));
        edit.cover = CoverChange::Remove;

        let tag_edit = edit.to_tag_edit();

        assert_eq!(
            tag_edit.changed,
            vec![
                (FieldSource::Item(1), "New".to_string()),
                (FieldSource::UserText("Rip".into()), String::new()),
            ]
        );
        assert_eq!(tag_edit.added, vec![(NewKey::Item(ItemKey::AlbumTitle), "Album".to_string())]);
        assert_eq!(tag_edit.cover, CoverChange::Remove);
        // Альбом уже добавлен: в списке осталось только своё поле.
        let labels: Vec<&str> = edit.available().map(|field| field.label.as_str()).collect();
        assert_eq!(labels, ["Своё поле"]);
    }
}
