//! Выбор папки или файла: «Выбрать…» папки с музыкой и папки автобэкапа, «Импорт» и
//! «Экспорт» в настройках (`PickFor`). На Linux - окно системы (портал) в своём потоке, на
//! Android (`dialogs::OWN_FOLDER_PICKER`) - своё окно плеера `FolderPanel`: системное окно памяти
//! Android на телефоне пользователя показывало пустые папки (29.12.2026), а доступ ко всем
//! файлам у плеера есть: содержимое папок читается напрямую, в фоне. Верхний уровень - памяти
//! (`dialogs::storage`): память телефона и карты; памяти одна - выше её корня окно не поднимается.

use std::io;
use std::path::{Path, PathBuf};
use std::thread;

use player_core::backup::AUTO_FOLDER;
use player_core::folders::{self, Entry};
use slint::{ModelRc, SharedString, VecModel};

use crate::app::App;
use crate::i18n::tr;
use crate::platform::{Storage, dialogs};
use crate::{FolderEntry, in_main_thread};

/// Что выбирают.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PickFor {
    #[default]
    MusicDir,
    SyncDir,
    /// Папку, куда экспортировать резервную копию.
    Export,
    /// Файл резервной копии для импорта.
    Import,
}

impl PickFor {
    fn title(self) -> &'static str {
        match self {
            PickFor::MusicDir => tr("Папка с музыкой", "Music folder"),
            PickFor::SyncDir => tr("Папка автобэкапа", "Auto backup folder"),
            PickFor::Export => tr("Куда экспортировать", "Export to"),
            PickFor::Import => tr("Файл резервной копии", "Backup file"),
        }
    }
}

/// Что показано в окне выбора.
#[derive(Default)]
pub struct FolderBrowser {
    purpose: PickFor,
    storage: Vec<Storage>,
    /// Показанная папка; `None` - список памятей.
    dir: Option<PathBuf>,
    /// Строки окна по порядку: содержимое показанной папки или подписи памятей.
    entries: Vec<Entry>,
    /// Номер чтения папки: ответ прежнего не заменит новый.
    generation: u64,
}

impl FolderBrowser {
    fn is_root(&self, dir: &Path) -> bool {
        self.storage.iter().any(|storage| storage.root == dir)
    }
}

impl App {
    /// Выбрать папку или файл. Нет доступа к файлам (Android) - сначала просит его, выбор
    /// откроется, когда дадут (`pick_after_access`).
    pub fn pick(&mut self, purpose: PickFor) {
        if !self.check_file_access() {
            self.pick_after_access = Some(purpose);
            self.request_file_access();
            return;
        }
        if dialogs::OWN_FOLDER_PICKER {
            self.open_folder_picker(purpose);
            return;
        }
        // Окно системы блокирует: в своём потоке.
        self.set_picking(purpose, true);
        let start = self.pick_start(purpose);
        thread::spawn(move || {
            let title = purpose.title();
            let picked = match purpose {
                PickFor::Import => dialogs::pick_file(title, start.as_deref(), (tr("Резервная копия", "Backup"), &["toml"])),
                _ => dialogs::pick_folder(title, start.as_deref()),
            };
            in_main_thread(move |app| {
                app.set_picking(purpose, false);
                app.picked(purpose, picked);
            });
        });
    }

    /// Пока открыто окно системы, кнопка, которая его открыла, ждёт.
    fn set_picking(&self, purpose: PickFor, on: bool) {
        match purpose {
            PickFor::MusicDir => self.ui.set_picking_folder(on),
            PickFor::SyncDir => self.ui.set_picking_sync_dir(on),
            PickFor::Export | PickFor::Import => self.ui.set_backup_busy(on),
        }
    }

    /// Где открыть выбор: в папке с музыкой, а для резервной копии - в папке автобэкапа.
    fn pick_start(&self, purpose: PickFor) -> Option<PathBuf> {
        let music = self.settings.music_dir.clone();
        match purpose {
            PickFor::MusicDir => music,
            _ => self.settings.sync_dir.clone().filter(|dir| dir.is_dir()).or(music),
        }
    }

    /// Выбрано; `None` - закрыли, ничего не выбрав.
    pub(crate) fn picked(&mut self, purpose: PickFor, path: Option<PathBuf>) {
        match (purpose, path) {
            (PickFor::MusicDir, Some(dir)) => self.set_music_dir(&dir.to_string_lossy()),
            (PickFor::SyncDir, Some(dir)) => self.set_sync_dir(&dir.to_string_lossy()),
            // Включали автобэкап без папки: переключатель - обратно.
            (PickFor::SyncDir, None) => self.show_sync(),
            (PickFor::Export, Some(dir)) => self.export_backup(&dir),
            (PickFor::Import, Some(file)) => self.read_import(file),
            (_, None) => {}
        }
    }

    /// Открыть своё окно в папке с музыкой (для резервной копии - в папке автобэкапа), если
    /// она в одной из памятей, иначе в Music памяти телефона.
    pub fn open_folder_picker(&mut self, purpose: PickFor) {
        self.folders.purpose = purpose;
        self.folders.storage = dialogs::storage();
        self.folders.dir = None;
        self.folders.entries.clear();
        let start = start_folder(&self.folders.storage, self.pick_start(purpose).as_deref());
        self.ui.set_folders_title(purpose.title().into());
        self.ui.set_folders_files(purpose == PickFor::Import);
        self.ui.set_folders_open(true);
        self.show_folder(start);
    }

    /// Строка окна: войти в подпапку или в память, выбрать файл.
    pub fn folder_entered(&mut self, index: usize) {
        let next = match &self.folders.dir {
            None => self.folders.storage.get(index).map(|storage| storage.root.clone()),
            Some(dir) => match self.folders.entries.get(index) {
                Some(entry) if entry.file => {
                    let file = dir.join(&entry.name);
                    self.ui.set_folders_open(false);
                    self.picked(self.folders.purpose, Some(file));
                    return;
                }
                entry => entry.map(|entry| dir.join(&entry.name)),
            },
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
        self.picked(self.folders.purpose, Some(dir));
    }

    /// Окно закрыли, ничего не выбрав.
    pub fn folders_closed(&mut self) {
        self.picked(self.folders.purpose, None);
    }

    fn show_folder(&mut self, dir: Option<PathBuf>) {
        self.folders.generation = self.folders.generation.wrapping_add(1);
        let Some(dir) = dir else {
            let entries = self.folders.storage.iter().map(|storage| Entry { name: storage.label.clone(), file: false }).collect();
            let note = if self.folders.storage.is_empty() { tr("Память не найдена", "No storage found") } else { "" };
            self.show_listing(None, entries, note);
            return;
        };
        let generation = self.folders.generation;
        let purpose = self.folders.purpose;
        thread::spawn(move || {
            // Файлы - только для импорта; папку автобэкапа в папке с музыкой не выбирают.
            let files = (purpose == PickFor::Import).then_some("toml");
            let hide = (purpose == PickFor::MusicDir).then_some(AUTO_FOLDER);
            let listed = folders::entries(&dir, files, hide);
            in_main_thread(move |app| app.folder_listed(generation, dir, listed));
        });
    }

    fn folder_listed(&mut self, generation: u64, dir: PathBuf, listed: io::Result<Vec<Entry>>) {
        if generation != self.folders.generation {
            return;
        }
        let empty = match self.folders.purpose {
            PickFor::Import => tr("Нет папок и файлов .toml", "No folders or .toml files"),
            _ => tr("Папок нет", "No folders"),
        };
        // Нечитаемую папку не выбрать (`readable`): скан в ней ничего не найдёт.
        let (names, note, readable) = match listed {
            Ok(names) if names.is_empty() => (names, empty, true),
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
    fn show_listing(&mut self, dir: Option<(PathBuf, bool)>, entries: Vec<Entry>, note: &str) {
        let (place, can_up, can_choose) = match &dir {
            None => (String::new(), false, false),
            Some((dir, readable)) => (
                place_label(&self.folders.storage, dir),
                !self.folders.is_root(dir) || self.folders.storage.len() > 1,
                *readable,
            ),
        };
        let rows: Vec<FolderEntry> =
            entries.iter().map(|entry| FolderEntry { name: SharedString::from(&entry.name), file: entry.file }).collect();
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
