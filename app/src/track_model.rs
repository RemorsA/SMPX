//! Список треков для окна. Строки строятся, когда окно их запрашивает, то есть только видимые:
//! мини-обложка читается в фоне при первом показе строки и держится в небольшом кэше.
//! Над треками могут стоять строки папок (просмотр по папкам, `player_core::browse`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use player_core::browse::Folder;
use player_core::cover::Cover;
use player_core::library::Track;
use player_core::thumbs::{ThumbKey, ThumbLoader};
use slint::{ComponentHandle, Image, Model, ModelNotify, ModelTracker, Rgba8Pixel, SharedPixelBuffer};

use crate::{AppWindow, TrackRow, text};

/// Сторона мини-обложки в логических пикселях, как в `track-list.slint`.
const THUMB_SIZE: f32 = 44.0;
/// Сколько мини-обложек держать в памяти. На экран помещается пара десятков строк.
const CACHE_LIMIT: usize = 300;
/// Потоков на чтение обложек: экран заполняется за доли секунды, диск не забивается.
const WORKERS: usize = 2;

struct Row {
    data: TrackRow,
    /// Обложка трека; у строки папки - `None`.
    key: Option<ThumbKey>,
}

impl Row {
    fn new(track: &Track) -> Self {
        Self {
            data: TrackRow {
                title: track.title.as_str().into(),
                artist: track.artist.as_deref().unwrap_or_default().into(),
                duration: track.duration.map(|d| text::clock(d.as_secs())).unwrap_or_default().into(),
                ..TrackRow::default()
            },
            key: Some(ThumbKey {
                path: track.path.clone(),
                modified: track.modified,
            }),
        }
    }

    /// Строка папки: имя и сколько в ней треков.
    fn folder(folder: &Folder) -> Self {
        Self {
            data: TrackRow {
                title: folder.name.as_str().into(),
                artist: text::tracks_label(folder.count).into(),
                folder: true,
                ..TrackRow::default()
            },
            key: None,
        }
    }
}

struct Cached {
    /// `None` - у трека нет обложки, повторно не читаем.
    image: Option<Image>,
    used: u64,
}

#[derive(Default)]
struct ThumbCache {
    images: HashMap<ThumbKey, Cached>,
    /// Запрошены и ещё не прочитаны.
    pending: HashSet<ThumbKey>,
    clock: u64,
}

impl ThumbCache {
    /// `None` - ещё не читали; `Some(None)` - обложки нет.
    fn get(&mut self, key: &ThumbKey) -> Option<Option<Image>> {
        self.clock += 1;
        let cached = self.images.get_mut(key)?;
        cached.used = self.clock;
        Some(cached.image.clone())
    }

    fn insert(&mut self, key: ThumbKey, image: Option<Image>) {
        self.clock += 1;
        self.images.insert(key, Cached { image, used: self.clock });
        if self.images.len() > CACHE_LIMIT {
            // Выкидываем ту, что дольше всех не показывалась.
            let oldest = self.images.iter().min_by_key(|(_, cached)| cached.used).map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.images.remove(&oldest);
            }
        }
    }
}

pub struct TrackModel {
    rows: RefCell<Vec<Row>>,
    thumbs: RefCell<ThumbCache>,
    loader: ThumbLoader,
    ui: slint::Weak<AppWindow>,
    notify: ModelNotify,
}

impl TrackModel {
    /// `deliver` вызывается из фонового потока с прочитанной обложкой;
    /// её нужно вернуть в главный поток в [`TrackModel::thumb_ready`].
    pub fn new(
        ui: &AppWindow,
        deliver: impl Fn(ThumbKey, Option<Cover>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            rows: RefCell::default(),
            thumbs: RefCell::default(),
            loader: ThumbLoader::start(WORKERS, deliver),
            ui: ui.as_weak(),
            notify: ModelNotify::default(),
        }
    }

    /// Новый список: папки, под ними треки. Уже прочитанные обложки остаются в кэше.
    pub fn set_tracks<'a>(&self, folders: &[Folder], tracks: impl IntoIterator<Item = &'a Track>) {
        *self.rows.borrow_mut() = folders.iter().map(Row::folder).chain(tracks.into_iter().map(Row::new)).collect();
        self.notify.reset();
    }

    /// Отметки режима выбора: строки, у которых отметка поменялась, перерисовываются.
    pub fn set_selected(&self, selected: &HashSet<PathBuf>) {
        let mut changed = Vec::new();
        for (index, row) in self.rows.borrow_mut().iter_mut().enumerate() {
            let Some(key) = &row.key else {
                continue;
            };
            let mark = selected.contains(&key.path);
            if row.data.selected != mark {
                row.data.selected = mark;
                changed.push(index);
            }
        }
        for index in changed {
            self.notify.row_changed(index);
        }
    }

    /// Трек в строке `index` поменялся (переписали теги): строка строится заново,
    /// мини-обложка перечитывается - у файла новое время изменения.
    pub fn set_track(&self, index: usize, track: &Track) {
        if let Some(row) = self.rows.borrow_mut().get_mut(index) {
            let selected = row.data.selected;
            *row = Row::new(track);
            row.data.selected = selected;
        } else {
            return;
        }
        self.notify.row_changed(index);
    }

    /// Обложка прочитана: в кэш и в строку, если она ещё в списке.
    pub fn thumb_ready(&self, key: ThumbKey, cover: Option<Cover>) {
        let image = cover.map(|cover| {
            Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &cover.rgba,
                cover.width,
                cover.height,
            ))
        });
        {
            let mut thumbs = self.thumbs.borrow_mut();
            thumbs.pending.remove(&key);
            thumbs.insert(key.clone(), image);
        }
        let row = self.rows.borrow().iter().position(|row| row.key.as_ref() == Some(&key));
        if let Some(row) = row {
            self.notify.row_changed(row);
        }
    }

    /// Сторона мини-обложки в настоящих пикселях: на HiDPI картинка крупнее.
    fn thumb_side(&self) -> u32 {
        let scale = self.ui.upgrade().map_or(1.0, |ui| ui.window().scale_factor());
        (THUMB_SIZE * scale).ceil() as u32
    }
}

impl Model for TrackModel {
    type Data = TrackRow;

    fn row_count(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<TrackRow> {
        let rows = self.rows.borrow();
        let source = rows.get(row)?;
        let mut data = source.data.clone();
        let Some(key) = &source.key else {
            return Some(data);
        };

        let mut thumbs = self.thumbs.borrow_mut();
        match thumbs.get(key) {
            Some(Some(image)) => {
                data.cover = image;
                data.has_cover = true;
            }
            Some(None) => {}
            None => {
                if thumbs.pending.insert(key.clone()) {
                    let dropped = self.loader.request(key.clone(), self.thumb_side());
                    // Выпавший из очереди запрос можно будет сделать снова, когда строку покажут.
                    if let Some(dropped) = dropped {
                        thumbs.pending.remove(&dropped);
                    }
                }
            }
        }
        Some(data)
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}
