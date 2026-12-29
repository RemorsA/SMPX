//! Закладки играющего трека (`.txt` рядом с ним): куски полосы перемотки, название текущей
//! закладки под ней и редактор закладок.

use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use player_core::bookmarks::{self, Bookmark, BookmarkFile, SaveError};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::app::App;
use crate::i18n::tr;
use crate::{BarChapter, BookmarkEdit, BookmarkRow, in_main_thread, text};

/// Подпись куска до первой закладки.
fn lead_in() -> &'static str {
    tr("Начало трека", "Track start")
}

/// Подсказка, пока в какой-то строке время не разобрано.
fn time_hint() -> &'static str {
    tr("Время - в виде Ч:ММ:СС, например 0:04:33.", "Time as H:MM:SS, for example 0:04:33.")
}

/// Идёт правка закладок в редакторе.
pub struct BookmarkEditor {
    /// Трек, чьи закладки правятся. Пока он играет, можно ставить закладку на текущем месте.
    path: PathBuf,
    /// Текст файла при открытии редактора (`None` - файла не было): сохранение не затрёт
    /// правку, сделанную снаружи после этого.
    original: Option<String>,
    /// Файл можно переписать: в нём закладки, или его нет.
    writable: bool,
    /// Строки, как они были при открытии или последнем сохранении, и как сейчас.
    initial: Vec<Draft>,
    drafts: Vec<Draft>,
    rows: Rc<VecModel<BookmarkRow>>,
}

#[derive(Clone, PartialEq)]
struct Draft {
    time: String,
    title: String,
}

impl Draft {
    fn of(mark: &Bookmark) -> Self {
        Self {
            time: bookmarks::format_time(mark.at),
            title: mark.title.clone(),
        }
    }

    fn at(&self) -> Option<Duration> {
        bookmarks::parse_time(&self.time)
    }

    fn row(&self) -> BookmarkRow {
        BookmarkRow {
            time: self.time.as_str().into(),
            title: self.title.as_str().into(),
            bad_time: self.at().is_none(),
        }
    }
}

impl App {
    /// Новый трек: прежние закладки убираются с полосы, файл нового читается в фоне.
    pub(crate) fn load_bookmarks(&mut self, path: PathBuf) {
        self.bookmarks.clear();
        self.show_chapters();
        self.read_bookmarks(path);
    }

    /// Трека больше нет: закладки убираются с полосы.
    pub(crate) fn clear_bookmarks(&mut self) {
        self.bookmarks.clear();
        self.show_chapters();
    }

    /// Перечитать закладки играющего трека (папку пересканировали: файл мог поменяться).
    pub(crate) fn reload_bookmarks(&mut self) {
        if let Some(path) = self.current_path.clone() {
            self.read_bookmarks(path);
        }
    }

    fn read_bookmarks(&self, path: PathBuf) {
        thread::spawn(move || {
            let file = bookmarks::load(&path);
            in_main_thread(move |app| app.bookmarks_read(path, file));
        });
    }

    /// Закладки прочитаны. Пока читались, трек мог смениться - тогда они не нужны.
    fn bookmarks_read(&mut self, path: PathBuf, file: io::Result<BookmarkFile>) {
        if self.current_path.as_ref() != Some(&path) {
            return;
        }
        let marks = file.map(|file| file.marks).unwrap_or_else(|err| {
            eprintln!("закладки не прочитаны ({}): {err}", bookmarks::sidecar_path(&path).display());
            Vec::new()
        });
        if marks != self.bookmarks {
            self.bookmarks = marks;
            self.show_chapters();
        }
    }

    /// Куски полосы перемотки по закладкам. Длительность неизвестна - полоса целиком.
    pub(crate) fn show_chapters(&mut self) {
        self.chapters = match self.duration {
            Some(duration) if !duration.is_zero() => bookmarks::chapters(&self.bookmarks, duration),
            _ => Vec::new(),
        };
        let total = self.duration.map_or(1.0, |duration| duration.as_secs_f32());
        let parts: Vec<BarChapter> = self
            .chapters
            .iter()
            .map(|chapter| BarChapter {
                start: chapter.start.as_secs_f32() / total,
                end: chapter.end.as_secs_f32() / total,
                title: chapter
                    .mark
                    .map_or(SharedString::new(), |index| mark_title(&self.bookmarks[index]).into()),
                time: text::clock(chapter.start.as_secs()).into(),
            })
            .collect();
        *self.chapter_starts.borrow_mut() = parts.iter().map(|part| part.start).collect();
        self.ui.set_chapters(ModelRc::new(VecModel::from(parts)));
        self.ui.set_has_chapters(!self.chapters.is_empty());
        self.shown_chapter = None;
        self.show_current_chapter();
    }

    /// Название закладки, на которой играет трек, под полосой перемотки. Меняется, только
    /// когда трек перешёл в другой кусок.
    pub(crate) fn show_current_chapter(&mut self) {
        let index = bookmarks::chapter_at(&self.chapters, self.position());
        if index == self.shown_chapter {
            return;
        }
        self.shown_chapter = index;
        self.ui.set_chapter_index(index.and_then(|index| i32::try_from(index).ok()).unwrap_or(-1));
        let lead = usize::from(self.chapters.first().is_some_and(|chapter| chapter.mark.is_none()));
        let (title, counter) = match index.map(|index| (index, self.chapters[index].mark)) {
            Some((index, Some(mark))) => (
                mark_title(&self.bookmarks[mark]),
                format!("{} / {}", index + 1 - lead, self.chapters.len() - lead),
            ),
            _ => (lead_in().to_owned(), String::new()),
        };
        self.ui.set_chapter_title(title.into());
        self.ui.set_chapter_counter(counter.into());
    }

    /// Список закладок под полосой: к началу куска. Пауза остаётся паузой.
    pub fn jump_to_chapter(&mut self, index: usize) {
        if let Some(start) = self.chapters.get(index).map(|chapter| chapter.start) {
            self.seek_to_time(start);
        }
    }

    /// Кнопка закладок на экране «Сейчас играет»: редактор закладок играющего трека.
    pub fn open_bookmarks(&mut self) {
        if let Some(path) = self.current_path.clone() {
            self.open_bookmarks_for(path);
        }
    }

    /// Редактор закладок трека. Файл читается здесь же: он маленький, а его текст нужен,
    /// чтобы при сохранении проверить, не поменяли ли его снаружи.
    /// Редактор уже открыт: для этого же трека или с несохранёнными правками он остаётся как есть.
    pub(crate) fn open_bookmarks_for(&mut self, path: PathBuf) {
        if let Some(editor) = &self.bookmark_edit
            && (editor.path == path || editor.drafts != editor.initial)
        {
            return;
        }
        let edit = self.ui.global::<BookmarkEdit>();
        let sidecar = bookmarks::sidecar_path(&path);
        let name = sidecar.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();

        let (original, file, error) = match bookmarks::read_text(&path) {
            Ok(text) => {
                let file = text.as_deref().map(bookmarks::parse).unwrap_or_default();
                (text, Some(file), String::new())
            }
            Err(err) => (
                None,
                None,
                tr(
                    format!("Файл закладок не прочитан: {err}. Сохранение отключено."),
                    format!("The bookmark file was not read: {err}. Saving is off."),
                ),
            ),
        };
        let writable = file.as_ref().is_some_and(BookmarkFile::writable);
        let warning = match &file {
            Some(file) if !file.writable() => {
                tr(
                    format!("«{name}» рядом с треком - не закладки. Сохранение отключено, чтобы не затереть его."),
                    format!("“{name}” next to the track is not a bookmark file. Saving is off so it is not overwritten."),
                )
            }
            Some(file) if file.foreign_lines > 0 => {
                let lines = text::lines_label(file.foreign_lines);
                let them = if file.foreign_lines == 1 { "она" } else { "они" };
                tr(
                    format!("В файле {lines} не по формату закладок: при сохранении {them} пропадут."),
                    format!("The file has {lines} not in the bookmark format: saving drops them."),
                )
            }
            _ => String::new(),
        };
        let file_label = match &original {
            Some(_) => text::display_path(&sidecar),
            None if error.is_empty() => {
                let path = text::display_path(&sidecar);
                tr(
                    format!("{path} · файла пока нет, создастся при сохранении"),
                    format!("{path} · no file yet, saving creates it"),
                )
            }
            None => text::display_path(&sidecar),
        };

        let drafts: Vec<Draft> = file.map(|file| file.marks.iter().map(Draft::of).collect()).unwrap_or_default();
        let rows = Rc::new(VecModel::from(drafts.iter().map(Draft::row).collect::<Vec<_>>()));
        edit.set_rows(ModelRc::from(rows.clone()));
        edit.set_track(self.track_label(&path).into());
        edit.set_file(file_label.into());
        edit.set_warning(warning.into());
        edit.set_writable(writable);
        edit.set_error(error.into());
        self.bookmark_edit = Some(BookmarkEditor {
            path,
            original,
            writable,
            initial: drafts.clone(),
            drafts,
            rows,
        });
        self.refresh_bookmark_edit();
        self.show_editor_position();
        edit.set_open(true);
    }

    /// Закрыть редактор; несохранённые правки пропадают.
    pub fn close_bookmarks(&mut self) {
        self.bookmark_edit = None;
        let edit = self.ui.global::<BookmarkEdit>();
        edit.set_open(false);
        edit.set_rows(ModelRc::default());
    }

    pub fn bookmark_time_edited(&mut self, index: usize, time: String) {
        let Some(editor) = self.bookmark_edit.as_mut() else {
            return;
        };
        let Some(draft) = editor.drafts.get_mut(index) else {
            return;
        };
        draft.time = time;
        // Строка в модели меняется, только если поменялась рамка: текст в поле уже набран.
        let row = draft.row();
        if editor.rows.row_data(index).is_some_and(|shown| shown.bad_time != row.bad_time) {
            editor.rows.set_row_data(index, row);
        }
        let hint = if editor.drafts.iter().any(|draft| draft.at().is_none()) { time_hint() } else { "" };
        self.ui.global::<BookmarkEdit>().set_error(hint.into());
        self.refresh_bookmark_edit();
        self.show_editor_position();
    }

    pub fn bookmark_title_edited(&mut self, index: usize, title: String) {
        if let Some(draft) = self.bookmark_edit.as_mut().and_then(|editor| editor.drafts.get_mut(index)) {
            draft.title = title;
        }
        self.refresh_bookmark_edit();
    }

    pub fn remove_bookmark(&mut self, index: usize) {
        let Some(editor) = self.bookmark_edit.as_mut() else {
            return;
        };
        if index < editor.drafts.len() {
            editor.drafts.remove(index);
            editor.rows.remove(index);
        }
        self.refresh_bookmark_edit();
        self.show_editor_position();
    }

    /// «Добавить на 0:14:16»: закладка на текущем месте трека, по порядку времени среди остальных.
    pub fn add_bookmark(&mut self) {
        if !self.editing_current_track() {
            return;
        }
        let at = Duration::from_secs(self.position().as_secs());
        let Some(editor) = self.bookmark_edit.as_mut() else {
            return;
        };
        let index = editor.drafts.iter().position(|draft| draft.at().is_some_and(|other| other > at)).unwrap_or(editor.drafts.len());
        let draft = Draft {
            time: bookmarks::format_time(at),
            title: tr(format!("Закладка {}", editor.drafts.len() + 1), format!("Bookmark {}", editor.drafts.len() + 1)),
        };
        editor.rows.insert(index, draft.row());
        editor.drafts.insert(index, draft);
        self.refresh_bookmark_edit();
        self.show_editor_position();
    }

    /// Кнопка «перейти» у строки: трек к времени закладки.
    pub fn jump_to_bookmark(&mut self, index: usize) {
        if !self.editing_current_track() {
            return;
        }
        let target = self.bookmark_edit.as_ref().and_then(|editor| editor.drafts.get(index)).and_then(Draft::at);
        if let Some(target) = target {
            self.seek_to_time(target);
        }
    }

    /// «Сохранить»: проверка строк, запись файла рядом с треком, новые куски полосы.
    pub fn save_bookmarks(&mut self) {
        let duration = self.duration;
        let Some(editor) = self.bookmark_edit.as_mut() else {
            return;
        };
        let edit = self.ui.global::<BookmarkEdit>();
        let mut marks = Vec::with_capacity(editor.drafts.len());
        for (number, draft) in (1..).zip(&editor.drafts) {
            let Some(at) = draft.at() else {
                let time = draft.time.trim();
                let error = tr(
                    format!("Закладка {number}: время «{time}» не разобрано, нужно Ч:ММ:СС."),
                    format!("Bookmark {number}: time “{time}” is not understood, use H:MM:SS."),
                );
                edit.set_error(error.into());
                return;
            };
            if let Some(duration) = duration.filter(|&duration| at >= duration) {
                let (at, end) = (bookmarks::format_time(at), bookmarks::format_time(duration));
                let error = tr(
                    format!("Закладка {number}: {at} - позже конца трека ({end})."),
                    format!("Bookmark {number}: {at} is after the end of the track ({end})."),
                );
                edit.set_error(error.into());
                return;
            }
            marks.push(Bookmark {
                at,
                title: draft.title.split_whitespace().collect::<Vec<_>>().join(" "),
            });
        }
        marks.sort_by_key(|mark| mark.at);

        match bookmarks::save(&editor.path, &marks, editor.original.as_deref()) {
            Ok(()) => {
                editor.original = (!marks.is_empty()).then(|| bookmarks::format(&marks));
                editor.initial = marks.iter().map(Draft::of).collect();
                editor.drafts = editor.initial.clone();
                editor.rows.set_vec(editor.drafts.iter().map(Draft::row).collect::<Vec<_>>());
                edit.set_error(SharedString::new());
                let sidecar = bookmarks::sidecar_path(&editor.path);
                edit.set_file(text::display_path(&sidecar).into());
                if marks.is_empty() {
                    let path = text::display_path(&sidecar);
                    let file = tr(format!("{path} · закладок нет, файл удалён"), format!("{path} · no bookmarks, the file is deleted"));
                    edit.set_file(file.into());
                }
                edit.set_warning(SharedString::new());
                if self.current_path.as_ref() == Some(&editor.path) {
                    self.bookmarks = marks;
                    self.show_chapters();
                }
            }
            Err(SaveError::Changed) => edit.set_error(
                tr(
                    "Файл закладок изменился на диске, пока был открыт редактор. Закройте редактор и откройте снова \
                     (несохранённые правки пропадут).",
                    "The bookmark file changed on disk while the editor was open. Close the editor and open it again \
                     (unsaved edits are lost).",
                )
                .into(),
            ),
            Err(SaveError::Io(err)) => edit.set_error(tr(format!("Не сохранено: {err}"), format!("Not saved: {err}")).into()),
        }
        self.refresh_bookmark_edit();
        self.show_editor_position();
    }

    /// Можно ли сохранить и есть ли несохранённые правки.
    pub(crate) fn refresh_bookmark_edit(&self) {
        let Some(editor) = &self.bookmark_edit else {
            return;
        };
        let dirty = editor.drafts != editor.initial;
        let edit = self.ui.global::<BookmarkEdit>();
        edit.set_dirty(dirty);
        edit.set_can_save(editor.writable && dirty && editor.drafts.iter().all(|draft| draft.at().is_some()));
    }

    /// Пока открыт редактор: играет ли его трек, сколько он играет (для «Добавить на …»)
    /// и на какой строке трек сейчас. Вызывается при смене секунды и правке строк.
    pub(crate) fn show_editor_position(&self) {
        let Some(editor) = &self.bookmark_edit else {
            return;
        };
        let same = self.editing_current_track();
        let position = self.position();
        let current = same
            .then(|| {
                editor
                    .drafts
                    .iter()
                    .enumerate()
                    .filter_map(|(index, draft)| draft.at().filter(|&at| at <= position).map(|at| (at, index)))
                    .max_by_key(|&(at, index)| (at, std::cmp::Reverse(index)))
                    .map(|(_, index)| index)
            })
            .flatten();
        let edit = self.ui.global::<BookmarkEdit>();
        edit.set_same_track(same);
        edit.set_now(bookmarks::format_time(Duration::from_secs(position.as_secs())).into());
        edit.set_current_row(current.and_then(|index| i32::try_from(index).ok()).unwrap_or(-1));
    }

    /// Редактор открыт для трека, который сейчас открыт в плеере.
    fn editing_current_track(&self) -> bool {
        (self.playback.has_track() || self.opening.is_some())
            && self.bookmark_edit.as_ref().is_some_and(|editor| self.current_path.as_ref() == Some(&editor.path))
    }

    /// «Название · исполнитель» для шапки редактора; трека нет в списке - имя файла.
    fn track_label(&self, path: &PathBuf) -> String {
        match self.tracks.iter().find(|track| &track.path == path) {
            Some(track) => match &track.artist {
                Some(artist) => format!("{} · {artist}", track.title),
                None => track.title.clone(),
            },
            None => path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }
}

/// Название закладки для показа; пустое - «Без названия».
fn mark_title(mark: &Bookmark) -> String {
    if mark.title.is_empty() { tr("Без названия", "Untitled").to_owned() } else { mark.title.clone() }
}
