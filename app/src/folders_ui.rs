//! Выбор папки с музыкой («Выбрать…» в настройках): окно системы в своём потоке - на Linux
//! портал, на Android `ACTION_OPEN_DOCUMENT_TREE` (`FolderActivity`). Окна выбора в системе
//! Android нет - своё окно плеера `FolderPanel` (доступ ко всем файлам у плеера есть: подпапки
//! читаются напрямую, в фоне). Его верхний уровень - памяти (`dialogs::storage`): память
//! телефона и карты; памяти одна - выше её корня окно не поднимается.

use std::io;
use std::path::{Path, PathBuf};
use std::thread;

use player_core::folders;
use slint::{ModelRc, SharedString, VecModel};

use crate::app::App;
use crate::i18n::tr;
use crate::in_main_thread;
use crate::platform::{self, Picked, Storage, dialogs};

/// Что показано в окне выбора.
#[derive(Default)]
pub struct FolderBrowser {
    storage: Vec<Storage>,
    /// Показанная папка; `None` - список памятей.
    dir: Option<PathBuf>,
    /// Строки окна по порядку: подпапки показанной папки или подписи памятей.
    entries: Vec<String>,
    /// Номер чтения папки: ответ прежнего не заменит новый.
    generation: u64,
}

impl FolderBrowser {
    fn is_root(&self, dir: &Path) -> bool {
        self.storage.iter().any(|storage| storage.root == dir)
    }
}

impl App {
    /// «Выбрать…» у папки с музыкой: окно системы, дальше тот же путь, что у ручного ввода:
    /// проверка, сохранение, скан. Нет доступа к файлам (Android) - сначала просит его, окно
    /// выбора откроется, когда доступ дали и плеер снова на экране (`pick_if_access_given`).
    pub fn pick_folder(&mut self) {
        if !self.check_file_access() {
            self.pick_after_access = true;
            self.request_file_access();
            return;
        }
        // Окно системы блокирует: в своём потоке; пока открыто, «Выбрать…» ждёт.
        self.ui.set_picking_folder(true);
        let start = self.settings.music_dir.clone();
        thread::spawn(move || {
            let picked = dialogs::pick_folder(tr("Папка с музыкой", "Music folder"), start.as_deref());
            in_main_thread(move |app| {
                app.ui.set_picking_folder(false);
                app.picked(picked);
            });
        });
    }

    /// Доступ к файлам дали, а папку просили выбрать: открыть окно выбора. Пока сверху экран
    /// настроек системы, Android не даст открыть окно выбора - тогда, когда плеер снова на экране
    /// (`window_shown`).
    pub(crate) fn pick_if_access_given(&mut self) {
        if self.pick_after_access && !self.window_hidden && platform::file_access() {
            self.pick_after_access = false;
            self.pick_folder();
        }
    }

    /// Ответ окна системы.
    fn picked(&mut self, picked: Picked) {
        match picked {
            Picked::Folder(dir) => self.set_music_dir(&dir.to_string_lossy()),
            Picked::Cancelled => {}
            Picked::NotLocal => self.ui.set_settings_error(
                tr("Выберите папку в памяти телефона или на карте памяти", "Choose a folder in the phone storage or on the memory card")
                    .into(),
            ),
            Picked::NoWindow => self.open_folder_picker(),
        }
    }

    /// Открыть своё окно в папке с музыкой, если она в одной из памятей, иначе в Music памяти
    /// телефона.
    pub fn open_folder_picker(&mut self) {
        self.folders.storage = dialogs::storage();
        self.folders.dir = None;
        self.folders.entries.clear();
        let start = start_folder(&self.folders.storage, self.settings.music_dir.as_deref());
        self.ui.set_folders_open(true);
        self.show_folder(start);
    }

    /// Строка окна: войти в подпапку или в память.
    pub fn folder_entered(&mut self, index: usize) {
        let next = match &self.folders.dir {
            None => self.folders.storage.get(index).map(|storage| storage.root.clone()),
            Some(dir) => self.folders.entries.get(index).map(|name| dir.join(name)),
        };
        if next.is_some() {
            self.show_folder(next);
        }
    }

    /// «Наверх» и «Назад»: к родителю, из корня памяти - к списку памятей (если их несколько).
    pub fn folder_up(&mut self) {
        let Some(dir) = &self.folders.dir else {
            return;
        };
        if self.folders.is_root(dir) {
            if self.folders.storage.len() > 1 {
                self.show_folder(None);
            }
        } else if let Some(parent) = dir.parent() {
            self.show_folder(Some(parent.to_path_buf()));
        }
    }

    /// «Выбрать эту папку»: дальше тот же путь, что у окна системы.
    pub fn folder_chosen(&mut self) {
        let Some(dir) = self.folders.dir.clone() else {
            return;
        };
        self.ui.set_folders_open(false);
        self.picked(Picked::Folder(dir));
    }

    fn show_folder(&mut self, dir: Option<PathBuf>) {
        self.folders.generation = self.folders.generation.wrapping_add(1);
        let Some(dir) = dir else {
            let entries = self.folders.storage.iter().map(|storage| storage.label.clone()).collect();
            let note = if self.folders.storage.is_empty() { tr("Память не найдена", "No storage found") } else { "" };
            self.show_listing(None, entries, note);
            return;
        };
        let generation = self.folders.generation;
        thread::spawn(move || {
            let listed = folders::subfolders(&dir);
            in_main_thread(move |app| app.folder_listed(generation, dir, listed));
        });
    }

    fn folder_listed(&mut self, generation: u64, dir: PathBuf, listed: io::Result<Vec<String>>) {
        if generation != self.folders.generation {
            return;
        }
        // Нечитаемую папку не выбрать (`readable`): скан в ней ничего не найдёт.
        let (names, note, readable) = match listed {
            Ok(names) if names.is_empty() => (names, tr("Папок нет", "No folders"), true),
            Ok(names) => (names, "", true),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                (Vec::new(), tr("Нет доступа к этой папке", "No access to this folder"), false)
            }
            Err(err) => {
                eprintln!("папка не прочитана: {}: {err}", dir.display());
                (Vec::new(), tr("Папка не открылась", "Could not open the folder"), false)
            }
        };
        self.show_listing(Some((dir, readable)), names, note);
    }

    /// Строки, место и кнопки окна - разом, чтобы строки не разошлись с папкой.
    fn show_listing(&mut self, dir: Option<(PathBuf, bool)>, entries: Vec<String>, note: &str) {
        let (place, can_up, can_choose) = match &dir {
            None => (String::new(), false, false),
            Some((dir, readable)) => (
                place_label(&self.folders.storage, dir),
                !self.folders.is_root(dir) || self.folders.storage.len() > 1,
                *readable,
            ),
        };
        let rows: Vec<SharedString> = entries.iter().map(SharedString::from).collect();
        self.folders.dir = dir.map(|(dir, _)| dir);
        self.folders.entries = entries;
        self.ui.set_folders(ModelRc::new(VecModel::from(rows)));
        self.ui.set_folders_place(place.into());
        self.ui.set_folders_can_up(can_up);
        self.ui.set_folders_can_choose(can_choose);
        self.ui.set_folders_note(note.into());
    }
}

/// Где открыть окно: в `wanted`, если она есть в одной из памятей; иначе Music первой
/// памяти, нет её - корень. Памятей нет - `None` (пустой список памятей).
fn start_folder(storage: &[Storage], wanted: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = wanted
        && storage.iter().any(|storage| dir.starts_with(&storage.root))
        && dir.is_dir()
    {
        return Some(dir.to_path_buf());
    }
    let root = &storage.first()?.root;
    let music = root.join("Music");
    Some(if music.is_dir() { music } else { root.clone() })
}

/// «Память телефона / Music / Rock»: подпись памяти и путь от её корня.
fn place_label(storage: &[Storage], dir: &Path) -> String {
    let found = storage
        .iter()
        .filter_map(|storage| Some((storage, dir.strip_prefix(&storage.root).ok()?)))
        .max_by_key(|(storage, _)| storage.root.components().count());
    let Some((storage, rest)) = found else {
        return dir.display().to_string();
    };
    let mut label = storage.label.clone();
    for part in rest.components() {
        label.push_str(" / ");
        label.push_str(&part.as_os_str().to_string_lossy());
    }
    label
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn phone(root: &Path) -> Storage {
        Storage { label: "Память телефона".into(), root: root.to_path_buf() }
    }

    #[test]
    fn starts_in_the_music_folder_when_it_is_on_a_storage() {
        let root = tempfile::tempdir().unwrap();
        let rock = root.path().join("Music/Rock");
        fs::create_dir_all(&rock).unwrap();
        let storage = [phone(root.path())];

        assert_eq!(start_folder(&storage, Some(&rock)), Some(rock.clone()));
        // Папки с музыкой нет или она вне памятей - Music, без Music - корень.
        assert_eq!(start_folder(&storage, Some(Path::new("/nowhere"))), Some(root.path().join("Music")));
        assert_eq!(start_folder(&storage, None), Some(root.path().join("Music")));
        fs::remove_dir_all(root.path().join("Music")).unwrap();
        assert_eq!(start_folder(&storage, None), Some(root.path().to_path_buf()));
        assert_eq!(start_folder(&[], None), None);
    }

    #[test]
    fn place_is_the_storage_label_and_the_path_inside_it() {
        let storage = [
            phone(Path::new("/storage/emulated/0")),
            Storage { label: "Карта памяти".into(), root: PathBuf::from("/storage/1234-ABCD") },
        ];
        assert_eq!(place_label(&storage, Path::new("/storage/emulated/0")), "Память телефона");
        assert_eq!(place_label(&storage, Path::new("/storage/emulated/0/Music/Rock")), "Память телефона / Music / Rock");
        assert_eq!(place_label(&storage, Path::new("/storage/1234-ABCD/Music")), "Карта памяти / Music");
        assert_eq!(place_label(&storage, Path::new("/other")), "/other");
    }
}
