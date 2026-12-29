//! Поиск по библиотеке: запрос, отбор треков, каталог (исполнители, альбомы, жанры, годы)
//! и история запросов в `search.toml` папки данных (`paths`).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

use crate::library::{SortBy, SortOrder, Track};
use crate::store;

const HISTORY_FILE: &str = "search.toml";
/// Сколько запросов помнит история.
pub const HISTORY_LIMIT: usize = 50;
/// У скольких списков помнится своя сортировка.
pub const SORTS_LIMIT: usize = 200;

/// Разделители нескольких исполнителей в одном теге: «A feat. B», «A, B», «A & B», «A x B», «A / B».
/// Сравниваются без учёта регистра латиницы. Длинные раньше коротких: « feat. » раньше « feat ».
const ARTIST_SEPARATORS: &[&str] = &[
    " featuring ", " feat. ", " feat ", " ft. ", " ft ", " vs. ", " vs ", " & ", " x ", " / ", ", ", "; ",
];

/// Поле тегов для отбора по значению: вкладки каталога и ссылки. Название - только ссылка
/// (шапка меню трека): треки с тем же названием, в каталоге его нет.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Field {
    Title,
    Artist,
    Album,
    Genre,
    Year,
}

/// Что ищется.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredQuery", into = "QueryRecord")]
pub enum Query {
    /// Слова через пробел: каждое должно найтись в названии, исполнителе, альбоме, жанре или годе.
    Text(String),
    /// Значение поля целиком: каталог, ссылка. У исполнителя - любой из нескольких
    /// («Anacondaz feat. RAM» находится и по «RAM»).
    Field(Field, String),
    /// Плейлист по имени. Отбирает приложение, не `SearchIndex`.
    Playlist(String),
    /// Уровень просмотра по папкам (`browse`): путь от папки с музыкой, части через `/`.
    /// Это не поиск: в историю и в свою сортировку не идёт, порядок - как у всей библиотеки.
    /// Отбирает приложение, не `SearchIndex`.
    Folder(String),
}

impl Query {
    /// Текст запроса, как он стоит в поле поиска; у плейлиста - имя, у папки - путь.
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::Field(_, text) | Self::Playlist(text) | Self::Folder(text) => text,
        }
    }

    /// Поле отбора; `None` - поиск по тексту, плейлист или папка.
    pub fn field(&self) -> Option<Field> {
        match self {
            Self::Field(field, _) => Some(*field),
            _ => None,
        }
    }

    /// Пустой текстовый запрос - не запрос: в историю не идёт.
    pub fn is_empty(&self) -> bool {
        self.text().trim().is_empty()
    }

    /// Порядок списка по этому запросу, пока его не меняли: у поиска - по названию, у плейлиста
    /// и папки - их собственный.
    pub fn default_sort(&self) -> SortOrder {
        let by = match self {
            Self::Text(_) | Self::Field(..) => SortBy::Title,
            Self::Playlist(_) | Self::Folder(_) => SortBy::Natural,
        };
        SortOrder { by, descending: false }
    }

    /// Тот же запрос (текст - без учёта регистра и «ё»): повтор в истории, та же сортировка.
    pub fn same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => normalize(a) == normalize(b),
            (Self::Field(f, a), Self::Field(g, b)) => f == g && normalize(a) == normalize(b),
            (Self::Playlist(a), Self::Playlist(b)) | (Self::Folder(a), Self::Folder(b)) => a == b,
            _ => false,
        }
    }
}

/// Запрос в файле истории: `text` и, у отбора по полю, `field`; у плейлиста - `playlist`.
/// Записи прежних версий с `collection` (подборки) и `folder` (плейлисты по папкам, до
/// 29.12.2026) читаются пустым запросом и при загрузке отбрасываются (`known_queries`).
/// Папку история не хранит: `folder` только пишется - на случай, если папка туда попадёт.
#[derive(Serialize, Deserialize)]
struct QueryRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    field: Option<Field>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playlist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", skip_deserializing)]
    folder: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    text: String,
}

/// Что может лежать в файле истории: запись или строка - так история хранилась сначала.
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredQuery {
    Plain(String),
    Record(QueryRecord),
}

impl From<StoredQuery> for Query {
    fn from(stored: StoredQuery) -> Self {
        match stored {
            StoredQuery::Plain(text) => Self::Text(text),
            StoredQuery::Record(QueryRecord { playlist: Some(name), .. }) => Self::Playlist(name),
            StoredQuery::Record(QueryRecord { field: Some(field), text, .. }) => Self::Field(field, text),
            StoredQuery::Record(QueryRecord { text, .. }) => Self::Text(text),
        }
    }
}

impl From<Query> for QueryRecord {
    fn from(query: Query) -> Self {
        let empty = Self { field: None, playlist: None, folder: None, text: String::new() };
        match query {
            Query::Text(text) => Self { text, ..empty },
            Query::Field(field, text) => Self { field: Some(field), text, ..empty },
            Query::Playlist(name) => Self { playlist: Some(name), ..empty },
            Query::Folder(name) => Self { folder: Some(name), ..empty },
        }
    }
}

/// Для сравнения: строчные буквы, «ё» как «е».
pub fn normalize(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c == 'ё' { 'е' } else { c })
        .collect()
}

/// Слова текста для поиска: `normalize`, разбивка по всему, что не буква и не цифра
/// («vol.» - «vol», «Louie '98» - «louie», «98»).
pub fn words(text: &str) -> Vec<String> {
    normalize(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Каждое слово запроса - начало какого-нибудь слова текста: «shel» находит «Shelby».
/// Число - целиком: «3» не находит ни «2023», ни «30», но находит «3» и «3rd».
/// Слова запроса и текста - из `words`.
pub fn has_words(text: &[String], query: &[String]) -> bool {
    query.iter().all(|wanted| text.iter().any(|word| word_starts_with(word, wanted)))
}

fn word_starts_with(word: &str, wanted: &str) -> bool {
    let Some(rest) = word.strip_prefix(wanted) else {
        return false;
    };
    let ends_with_digit = wanted.chars().next_back().is_some_and(|c| c.is_ascii_digit());
    !(ends_with_digit && rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// Кусок строки исполнителя: имя (ссылка) или разделитель между именами.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistPiece {
    pub text: String,
    /// Имя исполнителя, а не разделитель.
    pub name: bool,
    /// Перед куском пробел: «A feat. B» - перед «feat.» и «B», «A, B» - только перед «B».
    pub gap: bool,
}

/// Строка исполнителя по кускам: имена и разделители между ними.
pub fn artist_pieces(artist: &str) -> Vec<ArtistPiece> {
    if artist.trim().is_empty() {
        return Vec::new();
    }
    let lower = artist.to_ascii_lowercase();
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut gap = false;
    while let Some((at, separator)) = next_separator(&lower, start) {
        push_name(&mut pieces, &artist[start..at], gap);
        pieces.push(ArtistPiece {
            text: artist[at..at + separator.len()].trim().to_owned(),
            name: false,
            gap: separator.starts_with(' '),
        });
        gap = separator.ends_with(' ');
        start = at + separator.len();
    }
    push_name(&mut pieces, &artist[start..], gap);
    // Разделитель в самом начале или конце - не разделитель, а часть имени: «, » без имён вокруг.
    if pieces.iter().all(|piece| !piece.name) {
        return vec![ArtistPiece { text: artist.trim().to_owned(), name: true, gap: false }];
    }
    pieces
}

/// Имена исполнителей из строки тега.
pub fn artist_names(artist: &str) -> Vec<String> {
    artist_pieces(artist).into_iter().filter(|piece| piece.name).map(|piece| piece.text).collect()
}

/// Ближайший разделитель с места `from`: место и сам разделитель.
fn next_separator(lower: &str, from: usize) -> Option<(usize, &'static str)> {
    ARTIST_SEPARATORS
        .iter()
        .filter_map(|separator| lower[from..].find(separator).map(|at| (from + at, *separator)))
        .min_by_key(|&(at, separator)| (at, usize::MAX - separator.len()))
}

/// Имя в куски. Косая черта без пробелов («Electroforez/Molchat Doma») - тоже разделитель,
/// если все части не короче трёх букв: «AC/DC» остаётся одним именем.
fn push_name(pieces: &mut Vec<ArtistPiece>, name: &str, gap: bool) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let parts: Vec<&str> = name.split('/').map(str::trim).collect();
    if parts.len() < 2 || parts.iter().any(|part| part.chars().count() < 3) {
        pieces.push(ArtistPiece { text: name.to_owned(), name: true, gap });
        return;
    }
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            pieces.push(ArtistPiece { text: "/".to_owned(), name: false, gap: false });
        }
        pieces.push(ArtistPiece { text: part.to_owned(), name: true, gap: gap && index == 0 });
    }
}

/// Что сравнивается у трека, заранее приведённое `normalize`.
struct Entry {
    /// Слова названия, исполнителя, альбома, жанра и года: здесь ищется текстовый запрос.
    words: Vec<String>,
    title: String,
    artists: Vec<String>,
    album: String,
    genre: String,
    year: String,
}

/// Треки библиотеки, подготовленные для поиска. Строится заново после скана и сортировки:
/// номера в отборе - номера треков в том же порядке.
pub struct SearchIndex {
    entries: Vec<Entry>,
}

impl SearchIndex {
    pub fn new(tracks: &[Track]) -> Self {
        let entries = tracks
            .iter()
            .map(|track| {
                let artist = track.artist.as_deref().unwrap_or_default();
                let album = track.album.as_deref().unwrap_or_default();
                let genre = track.genre.as_deref().unwrap_or_default();
                let year = track.year.map(|year| year.to_string()).unwrap_or_default();
                Entry {
                    words: words(&[track.title.as_str(), artist, album, genre, &year].join("\n")),
                    title: normalize(&track.title),
                    artists: artist_names(artist).iter().map(|name| normalize(name)).collect(),
                    album: normalize(album),
                    genre: normalize(genre),
                    year,
                }
            })
            .collect();
        Self { entries }
    }

    /// Номера подходящих треков по порядку. Пустой текстовый запрос - все треки.
    /// Подборки и плейлисты здесь не отбираются: пусто.
    pub fn find(&self, query: &Query) -> Vec<usize> {
        let matches: Box<dyn Fn(&Entry) -> bool> = match query {
            Query::Text(text) => {
                let wanted = words(text);
                Box::new(move |entry: &Entry| has_words(&entry.words, &wanted))
            }
            Query::Field(field, value) => {
                let value = normalize(value.trim());
                let field = *field;
                Box::new(move |entry: &Entry| match field {
                    Field::Title => entry.title == value,
                    Field::Artist => entry.artists.contains(&value),
                    Field::Album => entry.album == value,
                    Field::Genre => entry.genre == value,
                    Field::Year => entry.year == value,
                })
            }
            Query::Playlist(_) | Query::Folder(_) => return Vec::new(),
        };
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| matches(entry))
            .map(|(index, _)| index)
            .collect()
    }
}

/// Строка каталога: значение поля и сколько у него треков.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    /// Как написано в тегах (у первого встреченного трека).
    pub value: String,
    /// `normalize(value)`: по нему сравнивается и отбирается.
    pub key: String,
    /// У альбома - исполнитель, если он у всех треков один.
    pub artist: Option<String>,
    pub count: usize,
}

/// Все значения поля в библиотеке с числом треков. По алфавиту, годы - от новых к старым.
pub fn catalog(tracks: &[Track], field: Field) -> Vec<CatalogEntry> {
    let mut found: HashMap<String, CatalogEntry> = HashMap::new();
    let mut add = |value: &str, artist: Option<&str>| {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        let key = normalize(value);
        let entry = found.entry(key.clone()).or_insert_with(|| CatalogEntry {
            value: value.to_owned(),
            key,
            artist: artist.map(str::to_owned),
            count: 0,
        });
        if entry.count > 0 && entry.artist.as_deref() != artist {
            entry.artist = None;
        }
        entry.count += 1;
    };
    for track in tracks {
        match field {
            Field::Title => add(&track.title, track.artist.as_deref()),
            Field::Artist => {
                for name in artist_names(track.artist.as_deref().unwrap_or_default()) {
                    add(&name, None);
                }
            }
            Field::Album => add(track.album.as_deref().unwrap_or_default(), track.artist.as_deref()),
            Field::Genre => add(track.genre.as_deref().unwrap_or_default(), None),
            Field::Year => add(&track.year.map(|year| year.to_string()).unwrap_or_default(), None),
        }
    }
    let mut entries: Vec<CatalogEntry> = found.into_values().collect();
    if field == Field::Year {
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.value.parse::<u32>().unwrap_or(0)));
    } else {
        entries.sort_by(|a, b| a.key.cmp(&b.key));
    }
    entries
}

/// Запросы, по которым искали: текст по Enter, выбор в каталоге, ссылки и плейлисты.
/// Последний сверху. Рядом - сортировка каждого списка, если её меняли. Уровни папок сюда не
/// попадают (`push`, `set_sort`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchHistory {
    #[serde(deserialize_with = "known_queries")]
    pub queries: Vec<Query>,
    /// Свой порядок отфильтрованных списков; последний изменённый сверху.
    #[serde(deserialize_with = "known_sorts")]
    pub sorts: Vec<ListSort>,
}

/// Запросы из файла без пустых: так читаются записи убранных видов (подборки, папки).
fn known_queries<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Query>, D::Error> {
    let mut queries = Vec::<Query>::deserialize(deserializer)?;
    queries.retain(|query| !query.is_empty());
    Ok(queries)
}

fn known_sorts<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<ListSort>, D::Error> {
    let mut sorts = Vec::<ListSort>::deserialize(deserializer)?;
    sorts.retain(|saved| !saved.query.is_empty());
    Ok(sorts)
}

/// Порядок списка, отобранного запросом.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListSort {
    pub query: Query,
    pub sort: SortOrder,
}

impl SearchHistory {
    /// Путь к истории. `None`, если система не знает, где папка данных.
    pub fn default_path() -> Option<PathBuf> {
        store::data_path(HISTORY_FILE)
    }

    /// Читает историю. Файла ещё нет - история пустая.
    pub fn load(path: &Path) -> io::Result<Self> {
        store::load(path)
    }

    /// Пишет через временный файл и rename: при сбое старая история остаётся целой.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        store::save(self, path)
    }

    /// Порядок списка по запросу: выбранный раньше или `Query::default_sort`.
    pub fn sort_for(&self, query: &Query) -> SortOrder {
        self.sorts
            .iter()
            .find(|saved| saved.query.same_as(query))
            .map_or_else(|| query.default_sort(), |saved| saved.sort)
    }

    /// Запомнить порядок списка. `true` - что-то поменялось. У папки своего порядка нет.
    pub fn set_sort(&mut self, query: &Query, sort: SortOrder) -> bool {
        if matches!(query, Query::Folder(_)) || self.sort_for(query) == sort && self.sorts.first().is_some_and(|saved| saved.query.same_as(query)) {
            return false;
        }
        self.sorts.retain(|saved| !saved.query.same_as(query));
        self.sorts.insert(0, ListSort { query: query.clone(), sort });
        self.sorts.truncate(SORTS_LIMIT);
        true
    }

    /// Плейлист удалён: его запрос и сортировка уходят из истории. `true` - что-то поменялось.
    pub fn forget_playlist(&mut self, name: &str) -> bool {
        let gone = Query::Playlist(name.to_owned());
        let before = self.queries.len() + self.sorts.len();
        self.queries.retain(|query| *query != gone);
        self.sorts.retain(|saved| saved.query != gone);
        self.queries.len() + self.sorts.len() != before
    }

    /// Запрос наверх истории. Такой уже был (без учёта регистра) - переезжает наверх.
    /// Папка - не запрос: не идёт. `true` - история изменилась.
    pub fn push(&mut self, query: &Query) -> bool {
        if query.is_empty() || matches!(query, Query::Folder(_)) || self.queries.first() == Some(query) {
            return false;
        }
        self.queries.retain(|old| !old.same_as(query));
        self.queries.insert(0, query.clone());
        self.queries.truncate(HISTORY_LIMIT);
        true
    }

    /// Убрать все запросы. Порядок сортировки списков остаётся. `true` - что-то было.
    pub fn clear(&mut self) -> bool {
        let had = !self.queries.is_empty();
        self.queries.clear();
        had
    }

    /// Убрать запрос из истории. `true` - он там был.
    pub fn remove(&mut self, query: &Query) -> bool {
        let before = self.queries.len();
        self.queries.retain(|old| old != query);
        self.queries.len() != before
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn track(title: &str, artist: Option<&str>, album: Option<&str>, genre: Option<&str>, year: Option<u16>) -> Track {
        Track {
            path: PathBuf::from(format!("/m/{title}.mp3")),
            title: title.to_owned(),
            artist: artist.map(str::to_owned),
            album: album.map(str::to_owned),
            genre: genre.map(str::to_owned),
            year,
            ..Track::default()
        }
    }

    fn library() -> Vec<Track> {
        vec![
            track("Ёлка", Some("Anacondaz feat. RAM"), Some("Перезвони мне"), Some("Rock"), Some(2018)),
            track("Коса", Some("RAM"), Some("Коса"), Some("Hip-Hop"), Some(2020)),
            track("Lift Me Up", Some("Moby"), Some("Hotel"), Some("Electronic"), Some(2005)),
            track("Extreme Ways", Some("Moby"), Some("18"), Some("Electronic"), Some(2002)),
            track("Ramble On", Some("Led Zeppelin"), None, None, None),
        ]
    }

    fn piece(text: &str, name: bool, gap: bool) -> ArtistPiece {
        ArtistPiece { text: text.to_owned(), name, gap }
    }

    #[test]
    fn artist_line_splits_into_names_and_separators() {
        assert_eq!(
            artist_pieces("Anacondaz feat. RAM"),
            vec![piece("Anacondaz", true, false), piece("feat.", false, true), piece("RAM", true, true)]
        );
        assert_eq!(
            artist_pieces("9mice, Егор Крид & madk1d"),
            vec![
                piece("9mice", true, false),
                piece(",", false, false),
                piece("Егор Крид", true, true),
                piece("&", false, true),
                piece("madk1d", true, true),
            ]
        );
        assert_eq!(artist_names("Kizaru X Big Baby Tape"), vec!["Kizaru", "Big Baby Tape"]);
        assert_eq!(artist_names("Oliver Tree & David Guetta"), vec!["Oliver Tree", "David Guetta"]);
        assert_eq!(artist_names("+FVCKFISH / Thomas Mraz / Basic Boi"), vec!["+FVCKFISH", "Thomas Mraz", "Basic Boi"]);
        assert_eq!(
            artist_pieces("Electroforez/Molchat Doma"),
            vec![piece("Electroforez", true, false), piece("/", false, false), piece("Molchat Doma", true, false)]
        );
        assert_eq!(artist_names("Славик Хитов/Тембот Беданоков"), vec!["Славик Хитов", "Тембот Беданоков"]);
        assert_eq!(artist_names("AC/DC"), vec!["AC/DC"]);
        assert_eq!(artist_names("Gotye feat. Kimbra 80>/s"), vec!["Gotye", "Kimbra 80>/s"]);
        assert_eq!(artist_names("Moby"), vec!["Moby"]);
        assert_eq!(artist_pieces("Mr. Feat"), vec![piece("Mr. Feat", true, false)]);
        assert!(artist_pieces(" ").is_empty());
    }

    #[test]
    fn text_query_needs_every_word_anywhere() {
        let index = SearchIndex::new(&library());

        assert_eq!(index.find(&Query::Text("moby".into())), vec![2, 3]);
        assert_eq!(index.find(&Query::Text("MOBY hotel".into())), vec![2]);
        // «ё» и «е» - одна буква.
        assert_eq!(index.find(&Query::Text("елка".into())), vec![0]);
        assert_eq!(index.find(&Query::Text("2020".into())), vec![1]);
        assert_eq!(index.find(&Query::Text("electronic".into())), vec![2, 3]);
        assert_eq!(index.find(&Query::Text("  ".into())), vec![0, 1, 2, 3, 4]);
        assert!(index.find(&Query::Text("moby коса".into())).is_empty());
        // Начало слова, а не кусок из середины: «oby» не находит «Moby».
        assert_eq!(index.find(&Query::Text("mo".into())), vec![2, 3]);
        assert!(index.find(&Query::Text("oby".into())).is_empty());
    }

    #[test]
    fn number_in_query_matches_whole_number() {
        let mut vol3 = track("3080s", Some("I61"), Some("Shelby vol. 3"), Some("Hip-Hop"), Some(2018));
        vol3.title = "3080s".to_owned();
        let vol4 = track("220v", Some("I61"), Some("Shelby vol. 4"), Some("Hip-Hop"), Some(2023));
        let index = SearchIndex::new(&[vol3, vol4]);

        // «3» не находит год 2023 и «3080s», только альбом «vol. 3».
        assert_eq!(index.find(&Query::Text("Shelby vol 3".into())), vec![0]);
        assert_eq!(index.find(&Query::Text("shelby vol. 4".into())), vec![1]);
        // Число с буквами дальше - тоже начало слова: «220» находит «220v».
        assert_eq!(index.find(&Query::Text("220".into())), vec![1]);
        assert_eq!(index.find(&Query::Text("2023".into())), vec![1]);
        assert!(index.find(&Query::Text("202".into())).is_empty());
    }

    #[test]
    fn field_query_matches_whole_value() {
        let index = SearchIndex::new(&library());

        // Исполнитель - любой из нескольких, но целиком: «RAM» не находит «Ramble On».
        assert_eq!(index.find(&Query::Field(Field::Artist, "ram".into())), vec![0, 1]);
        assert_eq!(index.find(&Query::Field(Field::Album, "Коса".into())), vec![1]);
        assert_eq!(index.find(&Query::Field(Field::Genre, "electronic".into())), vec![2, 3]);
        assert_eq!(index.find(&Query::Field(Field::Year, "2018".into())), vec![0]);
        assert!(index.find(&Query::Field(Field::Album, "Кос".into())).is_empty());
        let first = &library()[0].title;
        assert!(index.find(&Query::Field(Field::Title, first.to_uppercase())).contains(&0));
        let shorter: String = first.chars().take(first.chars().count() - 1).collect();
        assert!(index.find(&Query::Field(Field::Title, shorter)).is_empty());
    }

    #[test]
    fn catalog_counts_values() {
        let tracks = library();

        let artists = catalog(&tracks, Field::Artist);
        let names: Vec<(&str, usize)> = artists.iter().map(|entry| (entry.value.as_str(), entry.count)).collect();
        assert_eq!(names, vec![("Anacondaz", 1), ("Led Zeppelin", 1), ("Moby", 2), ("RAM", 2)]);

        let albums = catalog(&tracks, Field::Album);
        let hotel = albums.iter().find(|entry| entry.value == "Hotel").unwrap();
        assert_eq!(hotel.artist.as_deref(), Some("Moby"));

        let years: Vec<String> = catalog(&tracks, Field::Year).into_iter().map(|entry| entry.value).collect();
        assert_eq!(years, vec!["2020", "2018", "2005", "2002"]);
    }

    #[test]
    fn album_with_several_artists_has_none() {
        let tracks = vec![
            track("a", Some("X"), Some("Hits"), None, None),
            track("b", Some("Y"), Some("hits"), None, None),
        ];

        let albums = catalog(&tracks, Field::Album);
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].count, 2);
        assert_eq!(albums[0].artist, None);
    }

    fn text(query: &str) -> Query {
        Query::Text(query.to_owned())
    }

    #[test]
    fn history_keeps_latest_on_top_without_repeats() {
        let mut history = SearchHistory::default();
        let artist = Query::Field(Field::Artist, "Moby".to_owned());

        assert!(history.push(&text("moby")));
        assert!(history.push(&text("ram")));
        assert!(history.push(&artist));
        assert!(history.push(&text("MOBY")));
        assert!(!history.push(&text("MOBY")));
        assert!(!history.push(&text("   ")));
        // Текст «moby» и исполнитель Moby - разные запросы.
        assert_eq!(history.queries, vec![text("MOBY"), artist.clone(), text("ram")]);
        assert!(history.push(&Query::Field(Field::Artist, "MOBY".to_owned())));
        assert_eq!(history.queries.len(), 3);

        for index in 0..HISTORY_LIMIT + 5 {
            history.push(&text(&format!("q{index}")));
        }
        assert_eq!(history.queries.len(), HISTORY_LIMIT);
        assert_eq!(history.queries[0], text(&format!("q{}", HISTORY_LIMIT + 4)));

        let last = history.queries[HISTORY_LIMIT - 1].clone();
        assert!(history.remove(&last));
        assert!(!history.remove(&last));
        assert_eq!(history.queries.len(), HISTORY_LIMIT - 1);
    }

    #[test]
    fn clearing_history_keeps_list_sorts() {
        let mut history = SearchHistory::default();
        let artist = Query::Field(Field::Artist, "Moby".to_owned());
        history.push(&text("ram"));
        history.push(&artist);
        let sort = SortOrder { by: SortBy::Duration, descending: true };
        assert!(history.set_sort(&artist, sort));

        assert!(history.clear());
        assert!(history.queries.is_empty());
        assert_eq!(history.sort_for(&artist), sort);
        assert!(!history.clear());
    }

    #[test]
    fn history_survives_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("search.toml");
        let mut history = SearchHistory::default();
        history.push(&text("Ёлка"));
        history.push(&Query::Field(Field::Year, "2004".to_owned()));
        history.push(&text("moby hotel"));
        history.push(&Query::Playlist("Дорога".to_owned()));
        history.set_sort(&text("MOBY hotel"), SortOrder { by: SortBy::Duration, descending: true });

        history.save(&path).unwrap();
        assert_eq!(SearchHistory::load(&path).unwrap(), history);
        assert_eq!(SearchHistory::load(&dir.path().join("none.toml")).unwrap(), SearchHistory::default());
    }

    /// Подборки и плейлисты-папки прежних версий из истории пропадают, остальное на месте.
    #[test]
    fn history_drops_removed_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search.toml");
        let old = "[[queries]]\ncollection = \"favorites\"\n\n[[queries]]\ntext = \"ram\"\n\n[[queries]]\nfolder = \"Rock\"\n\n\
            [[sorts]]\nquery = { collection = \"most_played\" }\nsort = { by = \"duration\", descending = false }\n\n\
            [[sorts]]\nquery = { folder = \"Rock\" }\nsort = { by = \"title\", descending = true }\n";
        fs::write(&path, old).unwrap();
        let history = SearchHistory::load(&path).unwrap();
        assert_eq!(history.queries, vec![text("ram")]);
        assert!(history.sorts.is_empty());
    }

    #[test]
    fn history_reads_plain_strings_of_the_first_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search.toml");
        fs::write(&path, "queries = [\"ram\", \"moby hotel\"]\n").unwrap();

        assert_eq!(SearchHistory::load(&path).unwrap().queries, vec![text("ram"), text("moby hotel")]);
    }

    #[test]
    fn each_list_keeps_its_own_sort() {
        let mut history = SearchHistory::default();
        let moby = Query::Field(Field::Artist, "Moby".to_owned());
        let road = Query::Playlist("Дорога".to_owned());
        assert_eq!(history.sort_for(&moby), SortOrder { by: SortBy::Title, descending: false });
        assert_eq!(history.sort_for(&road), SortOrder { by: SortBy::Natural, descending: false });

        let by_album = SortOrder { by: SortBy::Album, descending: true };
        assert!(history.set_sort(&moby, by_album));
        assert!(!history.set_sort(&Query::Field(Field::Artist, "moby".to_owned()), by_album));
        assert_eq!(history.sort_for(&Query::Field(Field::Artist, "MOBY".to_owned())), by_album);
        assert_eq!(history.sort_for(&text("moby")), SortOrder { by: SortBy::Title, descending: false });
        assert_eq!(history.sorts.len(), 1);
    }

    #[test]
    fn playlists_go_to_history_and_folders_do_not() {
        let mut history = SearchHistory::default();
        assert!(history.push(&text("ram")));
        assert!(history.push(&Query::Playlist("Бег".to_owned())));
        assert!(!history.push(&Query::Playlist(" ".to_owned())));
        assert!(history.push(&text("ram")));
        assert_eq!(history.queries.len(), 2);

        let rock = Query::Folder("Rock".to_owned());
        assert!(!history.push(&rock));
        assert!(!history.set_sort(&rock, SortOrder { by: SortBy::Duration, descending: true }));
        assert!(history.sorts.is_empty());
        assert!(SearchIndex::new(&library()).find(&rock).is_empty());

        assert!(history.forget_playlist("Бег"));
        assert!(!history.forget_playlist("Бег"));
        assert_eq!(history.queries, vec![text("ram")]);
    }
}
