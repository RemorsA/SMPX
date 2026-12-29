//! Все текстовые поля тегов трека с подписями на языке интерфейса - для окна «О треке».
//!
//! У каждого поля записано, где оно лежит в файле: по этому `tag_edit` пишет правку на то же место.

use std::fs::File;
use std::path::Path;

use lofty::aac::AacFile;
use lofty::config::ParseOptions;
use lofty::error::FileParseError;
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::flac::FlacFile;
use lofty::id3::v2::{Frame, Id3v2Tag};
use lofty::iff::aiff::AiffFile;
use lofty::iff::wav::WavFile;
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OpusFile, VorbisFile};
use lofty::probe::Probe;
/// Ключ поля общего тега lofty: по нему окно различает поля при правке.
pub use lofty::tag::ItemKey;
use lofty::tag::{ItemValue, Tag, TagItem, TagType};

use crate::i18n::tr;

/// Поле тега: подпись, значение и место в файле.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagField {
    pub name: String,
    pub value: String,
    pub source: FieldSource,
    /// Ключ общего тега lofty. `None` - своё поле формата.
    pub key: Option<ItemKey>,
    /// Служебное поле (кодировщик, ISRC, ReplayGain, MusicBrainz...): в окне не показывается,
    /// в файле остаётся.
    pub technical: bool,
}

/// Где поле лежит в файле.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FieldSource {
    /// Поле общего тега lofty: номер среди всех его полей, включая пустые и двоичные.
    Item(usize),
    /// `TXXX` ID3v2 с этим описанием.
    UserText(String),
    /// `WXXX` ID3v2 с этим описанием.
    UserUrl(String),
    /// Поле Vorbis Comments без общего имени: ключ и какое оно по счёту среди таких же ключей.
    Vorbis(String, usize),
}

/// Теги трека, как они записаны в файле.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackTags {
    /// Вид тега: «ID3v2», «Vorbis Comments» и так далее. `None` - тегов в файле нет.
    pub kind: Option<&'static str>,
    pub fields: Vec<TagField>,
    /// Тег, в который пишется правка. `None` - теги этого файла не записываются.
    pub target: Option<TagType>,
    /// Можно ли добавить своё поле с любым именем: `TXXX` в ID3v2, любой ключ в Vorbis Comments.
    pub custom_fields: bool,
}

impl TrackTags {
    /// То же ли содержимое, что у `other`. Подписи зависят от языка интерфейса: у полей из
    /// `LABELS` сравнивается только то, что идёт после подписи (описание из тега).
    pub(crate) fn same_content(&self, other: &Self) -> bool {
        self.kind.map(kind_key) == other.kind.map(kind_key)
            && self.target == other.target
            && self.custom_fields == other.custom_fields
            && self.fields.len() == other.fields.len()
            && self.fields.iter().zip(&other.fields).all(|(a, b)| {
                a.value == b.value
                    && a.source == b.source
                    && a.key == b.key
                    && a.technical == b.technical
                    && unlabeled(a) == unlabeled(b)
            })
    }
}

/// Вид тега для сверки: «другой» на любом из языков - один и тот же вид.
fn kind_key(kind: &str) -> &str {
    if kind == "другой" || kind == "other" { "other" } else { kind }
}

/// Имя поля без подписи из `LABELS` на любом из языков. У прочих полей - имя целиком.
fn unlabeled(field: &TagField) -> &str {
    LABELS
        .iter()
        .find(|(known, ..)| field.key == Some(*known))
        .and_then(|(_, ru, en)| field.name.strip_prefix(ru).or_else(|| field.name.strip_prefix(en)))
        .unwrap_or(&field.name)
}

/// Подписи полей (русская и английская) в порядке показа. Полей не из списка - в конце, под именем из lofty.
pub(crate) const LABELS: &[(ItemKey, &str, &str)] = &[
    (ItemKey::TrackTitle, "Название", "Title"),
    (ItemKey::TrackSubtitle, "Подзаголовок", "Subtitle"),
    (ItemKey::TrackArtist, "Исполнитель", "Artist"),
    (ItemKey::TrackArtists, "Исполнители", "Artists"),
    (ItemKey::AlbumTitle, "Альбом", "Album"),
    (ItemKey::SetSubtitle, "Подзаголовок диска", "Disc subtitle"),
    (ItemKey::AlbumArtist, "Исполнитель альбома", "Album artist"),
    (ItemKey::AlbumArtists, "Исполнители альбома", "Album artists"),
    (ItemKey::Year, "Год", "Year"),
    (ItemKey::RecordingDate, "Дата записи", "Recording date"),
    (ItemKey::ReleaseDate, "Дата выхода", "Release date"),
    (ItemKey::OriginalReleaseDate, "Дата первого выхода", "Original release date"),
    (ItemKey::TrackNumber, "Номер трека", "Track number"),
    (ItemKey::TrackTotal, "Всего треков", "Total tracks"),
    (ItemKey::DiscNumber, "Номер диска", "Disc number"),
    (ItemKey::DiscTotal, "Всего дисков", "Total discs"),
    (ItemKey::Genre, "Жанр", "Genre"),
    (ItemKey::Mood, "Настроение", "Mood"),
    (ItemKey::Bpm, "Темп, BPM", "BPM"),
    (ItemKey::IntegerBpm, "Темп, BPM", "BPM"),
    (ItemKey::InitialKey, "Тональность", "Key"),
    (ItemKey::Composer, "Композитор", "Composer"),
    (ItemKey::Lyricist, "Автор текста", "Lyricist"),
    (ItemKey::Writer, "Автор", "Writer"),
    (ItemKey::Conductor, "Дирижёр", "Conductor"),
    (ItemKey::Arranger, "Аранжировщик", "Arranger"),
    (ItemKey::Remixer, "Ремикс", "Remixer"),
    (ItemKey::Producer, "Продюсер", "Producer"),
    (ItemKey::Engineer, "Звукорежиссёр", "Engineer"),
    (ItemKey::MixEngineer, "Сведение", "Mix engineer"),
    (ItemKey::MixDj, "Диджей микса", "Mix DJ"),
    (ItemKey::Performer, "Участник", "Performer"),
    (ItemKey::Director, "Режиссёр", "Director"),
    (ItemKey::OriginalArtist, "Исполнитель оригинала", "Original artist"),
    (ItemKey::OriginalAlbumTitle, "Альбом оригинала", "Original album"),
    (ItemKey::OriginalLyricist, "Автор текста оригинала", "Original lyricist"),
    (ItemKey::ContentGroup, "Группа", "Grouping"),
    (ItemKey::Work, "Произведение", "Work"),
    (ItemKey::Movement, "Часть", "Movement"),
    (ItemKey::MovementNumber, "Номер части", "Movement number"),
    (ItemKey::MovementTotal, "Всего частей", "Total movements"),
    (ItemKey::Publisher, "Издатель", "Publisher"),
    (ItemKey::Label, "Лейбл", "Label"),
    (ItemKey::CatalogNumber, "Номер в каталоге", "Catalog number"),
    (ItemKey::Barcode, "Штрихкод", "Barcode"),
    (ItemKey::Isrc, "ISRC", "ISRC"),
    (ItemKey::ReleaseCountry, "Страна выпуска", "Release country"),
    (ItemKey::Language, "Язык", "Language"),
    (ItemKey::CopyrightMessage, "Авторские права", "Copyright"),
    (ItemKey::License, "Лицензия", "License"),
    (ItemKey::FlagCompilation, "Сборник", "Compilation"),
    (ItemKey::ParentalAdvisory, "Возрастная пометка", "Parental advisory"),
    (ItemKey::Popularimeter, "Рейтинг", "Rating"),
    (ItemKey::Comment, "Комментарий", "Comment"),
    (ItemKey::Description, "Описание", "Description"),
    (ItemKey::UnsyncLyrics, "Текст песни", "Lyrics"),
    (ItemKey::Lyrics, "Текст песни", "Lyrics"),
    (ItemKey::EncodedBy, "Кодировал", "Encoded by"),
    (ItemKey::EncoderSoftware, "Кодировщик", "Encoder"),
    (ItemKey::EncoderSettings, "Настройки кодирования", "Encoder settings"),
    (ItemKey::EncodingTime, "Дата кодирования", "Encoding date"),
    (ItemKey::TaggingTime, "Дата тегов", "Tagging date"),
    (ItemKey::OriginalFileName, "Исходное имя файла", "Original file name"),
    (ItemKey::OriginalMediaType, "Исходный носитель", "Original media type"),
    (ItemKey::FileOwner, "Владелец файла", "File owner"),
    (ItemKey::Length, "Длительность, мс", "Length, ms"),
    (ItemKey::ReplayGainTrackGain, "ReplayGain трека", "Track ReplayGain"),
    (ItemKey::ReplayGainTrackPeak, "Пик трека", "Track peak"),
    (ItemKey::ReplayGainAlbumGain, "ReplayGain альбома", "Album ReplayGain"),
    (ItemKey::ReplayGainAlbumPeak, "Пик альбома", "Album peak"),
    (ItemKey::TrackArtistUrl, "Сайт исполнителя", "Artist website"),
    (ItemKey::AudioFileUrl, "Страница трека", "Track page"),
    (ItemKey::AudioSourceUrl, "Источник", "Source"),
    (ItemKey::PublisherUrl, "Сайт издателя", "Publisher website"),
    (ItemKey::CopyrightUrl, "Об авторских правах", "Copyright info"),
    (ItemKey::CommercialInformationUrl, "Где купить", "Where to buy"),
    (ItemKey::PaymentUrl, "Оплата", "Payment"),
    (ItemKey::InternetRadioStationName, "Радиостанция", "Radio station"),
    (ItemKey::InternetRadioStationOwner, "Владелец радиостанции", "Radio station owner"),
    (ItemKey::RadioStationUrl, "Сайт радиостанции", "Radio station website"),
    (ItemKey::TrackTitleSortOrder, "Название для сортировки", "Title sort order"),
    (ItemKey::TrackArtistSortOrder, "Исполнитель для сортировки", "Artist sort order"),
    (ItemKey::AlbumTitleSortOrder, "Альбом для сортировки", "Album sort order"),
    (ItemKey::AlbumArtistSortOrder, "Исполнитель альбома для сортировки", "Album artist sort order"),
    (ItemKey::ComposerSortOrder, "Композитор для сортировки", "Composer sort order"),
];

/// Служебные поля общего тега: окно их не показывает и не предлагает добавить.
pub const TECHNICAL_KEYS: &[ItemKey] = &[
    ItemKey::EncodedBy,
    ItemKey::EncoderSoftware,
    ItemKey::EncoderSettings,
    ItemKey::EncodingTime,
    ItemKey::TaggingTime,
    ItemKey::OriginalFileName,
    ItemKey::OriginalMediaType,
    ItemKey::FileOwner,
    ItemKey::Length,
    ItemKey::ReplayGainTrackGain,
    ItemKey::ReplayGainTrackPeak,
    ItemKey::ReplayGainAlbumGain,
    ItemKey::ReplayGainAlbumPeak,
    ItemKey::Isrc,
    ItemKey::Barcode,
    ItemKey::CatalogNumber,
    ItemKey::TrackTitleSortOrder,
    ItemKey::TrackArtistSortOrder,
    ItemKey::AlbumTitleSortOrder,
    ItemKey::AlbumArtistSortOrder,
    ItemKey::ComposerSortOrder,
];

/// Начала имён служебных полей без общего имени (`TXXX`, ключи Vorbis, свои поля MP4) и описаний
/// служебных комментариев (`iTunNORM`): в нижнем регистре, без пробелов и знаков.
const TECHNICAL_NAMES: &[&str] = &[
    "itun",
    "musicbrainz",
    "musicip",
    "acoustid",
    "discogs",
    "replaygain",
    "cddb",
    "discid",
    "ctdb",
    "accuraterip",
    "barcode",
    "upc",
    "isrc",
    "catalog",
    "encod",
    "tagging",
    "rip",
    "sourceid",
    "originalfilename",
    "compatiblebrands",
    "majorbrand",
    "minorversion",
    "isvbr",
    "deviceconformancetemplate",
    "purchasedate",
    "origdate",
    "origtime",
    "origreference",
    "originator",
    "timereference",
    "mediajukebox",
];

/// Служебное ли поле общего тега: ключ из `TECHNICAL_KEYS`, ключ без подписи
/// (`MusicBrainzRecordingId`, `PodcastDescription`) или комментарий с описанием вроде `iTunNORM`.
fn technical_item(key: ItemKey, description: &str) -> bool {
    TECHNICAL_KEYS.contains(&key)
        || !LABELS.iter().any(|(known, ..)| *known == key)
        || (!description.trim().is_empty() && technical_name(description))
}

/// Служебное ли поле по имени: начинается с одного из `TECHNICAL_NAMES`.
fn technical_name(name: &str) -> bool {
    let name: String = name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    TECHNICAL_NAMES.iter().any(|prefix| name.starts_with(prefix))
}

/// Читает теги файла: основной тег формата, а без него - первый найденный.
///
/// Формат определяется по содержимому: бывают FLAC и MP4 с расширением .mp3.
/// Поля с картинками и двоичными данными пропускаются, пустые - тоже.
pub fn read_tags(path: &Path) -> Result<TrackTags, FileParseError> {
    let options = ParseOptions::new().read_properties(false);
    let tagged = Probe::open(path)?.options(options).guess_file_type()?.read()?;
    let file_type = tagged.file_type();
    let shown = shown_tag(&tagged);
    let target = edit_target(shown.map(Tag::tag_type), tagged.primary_tag_type())
        .filter(|&target| tagged.tag_support(target).is_writable());
    let custom_fields = target.is_some_and(|target| own_fields_supported(file_type, target));
    let Some(tag) = shown else {
        return Ok(TrackTags {
            target,
            custom_fields,
            ..TrackTags::default()
        });
    };
    let mut fields = named_fields(tag);
    fields.extend(own_fields(path, file_type, tag.tag_type(), options));
    Ok(TrackTags {
        kind: Some(kind_name(tag.tag_type())),
        fields,
        target,
        custom_fields,
    })
}

/// Тег, который показывается: основной тег формата, а без него - первый найденный.
pub(crate) fn shown_tag(tagged: &TaggedFile) -> Option<&Tag> {
    tagged.primary_tag().or_else(|| tagged.first_tag())
}

/// В какой тег писать правку: в показанный, а если его нет или он из старых и тесных
/// (ID3v1, Lyrics3) - в основной тег формата, перенеся туда показанные поля.
pub(crate) fn edit_target(shown: Option<TagType>, primary: TagType) -> Option<TagType> {
    match shown {
        Some(TagType::Id3v1 | TagType::Lyrics3 | TagType::Lyrics3v2) | None => Some(primary),
        Some(shown) => Some(shown),
    }
}

/// Есть ли у тега этого файла свои поля, которые `own_fields` читает, а `tag_edit` пишет.
pub(crate) fn own_fields_supported(file_type: FileType, tag_type: TagType) -> bool {
    match tag_type {
        TagType::Id3v2 => is_id3v2_file(file_type),
        TagType::VorbisComments => matches!(file_type, FileType::Flac | FileType::Vorbis | FileType::Opus),
        _ => false,
    }
}

/// Форматы, где тег ID3v2 читается и пишется отдельно от остальных: MP3, WAV, AIFF, AAC.
pub(crate) fn is_id3v2_file(file_type: FileType) -> bool {
    matches!(file_type, FileType::Mpeg | FileType::Wav | FileType::Aiff | FileType::Aac)
}

/// Тег ID3v2 файла, как он записан, со своими полями. `None` - тега нет.
pub(crate) fn read_id3v2(file: &mut File, file_type: FileType) -> Result<Option<Id3v2Tag>, FileParseError> {
    let options = ParseOptions::new().read_properties(false);
    Ok(match file_type {
        FileType::Mpeg => MpegFile::read_from(file, options)?.id3v2().cloned(),
        FileType::Wav => WavFile::read_from(file, options)?.id3v2().cloned(),
        FileType::Aiff => AiffFile::read_from(file, options)?.id3v2().cloned(),
        FileType::Aac => AacFile::read_from(file, options)?.id3v2().cloned(),
        _ => None,
    })
}

/// Поля из общего тега lofty с подписями из `LABELS`, в их порядке.
fn named_fields(tag: &Tag) -> Vec<TagField> {
    let mut fields: Vec<(usize, TagField)> = tag
        .items()
        .enumerate()
        .filter_map(|(index, item)| {
            let value = text_value(item.value())?;
            let (rank, name) = label(item);
            let source = FieldSource::Item(index);
            let technical = technical_item(item.key(), item.description());
            let key = Some(item.key());
            Some((rank, TagField { name, value, source, key, technical }))
        })
        .collect();
    // Сортировка устойчивая: одинаковые поля (несколько жанров) остаются в порядке файла.
    fields.sort_by_key(|(rank, _)| *rank);
    fields.into_iter().map(|(_, field)| field).collect()
}

/// Место в порядке показа и подпись поля. У комментария и текста песни к подписи добавляется
/// их описание из тега, если оно есть.
fn label(item: &TagItem) -> (usize, String) {
    let key = item.key();
    let Some(rank) = LABELS.iter().position(|(known, ..)| *known == key) else {
        return (LABELS.len(), key_label(key));
    };
    let name = tr(LABELS[rank].1, LABELS[rank].2);
    let description = item.description().trim();
    if description.is_empty() {
        (rank, name.to_string())
    } else {
        (rank, format!("{name} ({description})"))
    }
}

/// Подпись поля без описания: из `LABELS`, а для ключа не из списка - имя ключа у lofty.
pub(crate) fn key_label(key: ItemKey) -> String {
    match LABELS.iter().find(|(known, ..)| *known == key) {
        Some(&(_, ru, en)) => tr(ru, en).to_string(),
        None => format!("{key:?}"),
    }
}

pub(crate) fn text_value(value: &ItemValue) -> Option<String> {
    let text = match value {
        ItemValue::Text(text) | ItemValue::Locator(text) => text,
        ItemValue::Binary(_) => return None,
    };
    // Несколько значений в одном поле ID3v2.4 разделены нулевым символом.
    let text = text.trim_matches(['\0', ' ', '\n', '\r', '\t']).replace('\0', "; ");
    (!text.is_empty()).then_some(text)
}

/// Поля без общего имени у lofty: в `Tag` они не попадают, поэтому читаются из тега формата.
///
/// Это дополнение к основным полям: если не прочиталось, окно покажет только основные.
fn own_fields(path: &Path, file_type: FileType, tag_type: TagType, options: ParseOptions) -> Vec<TagField> {
    let read = || -> Result<Vec<TagField>, FileParseError> {
        let mut file = File::open(path)?;
        let fields = match (tag_type, file_type) {
            (TagType::Id3v2, _) if is_id3v2_file(file_type) => {
                read_id3v2(&mut file, file_type)?.as_ref().map(id3v2_fields)
            }
            (TagType::VorbisComments, FileType::Flac) => {
                FlacFile::read_from(&mut file, options)?.vorbis_comments().map(vorbis_fields)
            }
            (TagType::VorbisComments, FileType::Vorbis) => {
                Some(vorbis_fields(VorbisFile::read_from(&mut file, options)?.vorbis_comments()))
            }
            (TagType::VorbisComments, FileType::Opus) => {
                Some(vorbis_fields(OpusFile::read_from(&mut file, options)?.vorbis_comments()))
            }
            _ => None,
        };
        Ok(fields.unwrap_or_default())
    };
    read().unwrap_or_default()
}

/// Свои поля ID3v2 (`TXXX`, `WXXX`), которые lofty не переводит в общий тег.
fn id3v2_fields(tag: &Id3v2Tag) -> Vec<TagField> {
    tag.into_iter()
        .filter_map(|frame| match frame {
            Frame::UserText(frame) if own_user_text(&frame.description) => {
                let source = FieldSource::UserText(frame.description.to_string());
                own_field(&frame.description, "TXXX", &frame.content, source)
            }
            Frame::UserUrl(frame) if own_user_url(&frame.description) => {
                let source = FieldSource::UserUrl(frame.description.to_string());
                own_field(&frame.description, "WXXX", &frame.content, source)
            }
            _ => None,
        })
        .collect()
}

/// `TXXX` с таким описанием lofty оставляет в теге формата. Условия - как в lofty при разборе.
pub(crate) fn own_user_text(description: &str) -> bool {
    description.is_empty() || ItemKey::from_key(TagType::Id3v2, description).is_none()
}

/// `WXXX` с таким описанием lofty оставляет в теге формата. Описание из четырёх букв
/// lofty тоже не переносит: его не отличить от кода поля.
pub(crate) fn own_user_url(description: &str) -> bool {
    description.len() == 4 || own_user_text(description)
}

/// Поля Vorbis Comments с ключами, которых lofty не знает.
fn vorbis_fields(tag: &VorbisComments) -> Vec<TagField> {
    let mut seen: Vec<&str> = Vec::new();
    tag.items()
        .filter(|(key, value)| own_vorbis(key, value))
        .filter_map(|(key, value)| {
            let nth = seen.iter().filter(|&&other| other == key).count();
            seen.push(key);
            own_field(key, "", value, FieldSource::Vorbis(key.to_string(), nth))
        })
        .collect()
}

/// Поле Vorbis Comments, которое lofty оставляет в теге формата.
pub(crate) fn own_vorbis(key: &str, value: &str) -> bool {
    // Оценка с адресом lofty переводит в общий тег как рейтинг.
    let rating = key.starts_with("RATING:") && value.parse::<u8>().is_ok();
    !rating && ItemKey::from_key(TagType::VorbisComments, key).is_none()
}

fn own_field(name: &str, fallback: &str, value: &str, source: FieldSource) -> Option<TagField> {
    let value = text_value(&ItemValue::Text(value.to_string()))?;
    Some(TagField {
        name: own_name(name, fallback),
        value,
        source,
        key: None,
        technical: name.trim().is_empty() || technical_name(name),
    })
}

/// Подпись своего поля: его имя, а без имени - код поля.
pub(crate) fn own_name(name: &str, fallback: &str) -> String {
    let name = name.trim();
    if name.is_empty() { fallback } else { name }.to_string()
}

/// Название вида тега для показа: «ID3v2», «MP4» и так далее.
pub fn kind_name(tag_type: TagType) -> &'static str {
    match tag_type {
        TagType::Id3v2 => "ID3v2",
        TagType::Id3v1 => "ID3v1",
        TagType::Ape => "APE",
        TagType::Mp4Ilst => "MP4",
        TagType::VorbisComments => "Vorbis Comments",
        TagType::RiffInfo => "RIFF INFO",
        TagType::AiffText => "AIFF",
        TagType::Lyrics3 | TagType::Lyrics3v2 => "Lyrics3",
        _ => tr("другой", "other"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_does_not_depend_on_label_language() {
        let tags = |name: &str| TrackTags {
            fields: vec![TagField {
                name: name.to_string(),
                value: "v".to_string(),
                source: FieldSource::Item(0),
                key: Some(ItemKey::Comment),
                technical: false,
            }],
            ..TrackTags::default()
        };
        assert!(tags("Комментарий (a)").same_content(&tags("Comment (a)")));
        assert!(!tags("Комментарий (a)").same_content(&tags("Comment (b)")));
    }

    #[test]
    fn technical_fields_are_marked() {
        assert!(technical_item(ItemKey::Isrc, ""));
        assert!(technical_item(ItemKey::EncoderSettings, ""));
        assert!(technical_item(ItemKey::MusicBrainzRecordingId, ""));
        assert!(technical_item(ItemKey::Comment, "iTunNORM"));
        assert!(!technical_item(ItemKey::Comment, ""));
        assert!(!technical_item(ItemKey::Comment, "vknext.net"));
        assert!(!technical_item(ItemKey::Publisher, ""));
        for name in ["iTunes_CDDB_1", "MusicBrainz Album Id", "ENCODINGTIME", "Ripping tool", "CATALOG#", "major_brand"] {
            assert!(technical_name(name), "{name}");
        }
        for name in ["description", "RELEASEDATE", "Release type", "LABEL", "Мой тег"] {
            assert!(!technical_name(name), "{name}");
        }
    }

    use lofty::config::WriteOptions;
    use lofty::id3::v2::{ExtendedTextFrame, ExtendedUrlFrame, FrameId, TextInformationFrame};
    use lofty::tag::TagExt;
    use lofty::TextEncoding;

    use crate::library::tests::{tag_file, write_wav};

    fn field(name: &str, value: &str) -> (String, String) {
        (name.to_string(), value.to_string())
    }

    /// Подписи и значения без мест в файле.
    fn pairs(fields: &[TagField]) -> Vec<(String, String)> {
        fields.iter().map(|field| (field.name.clone(), field.value.clone())).collect()
    }

    #[test]
    fn named_fields_follow_label_order_and_skip_empty_and_binary() {
        let mut tag = Tag::new(TagType::Id3v2);
        tag.push(TagItem::new(ItemKey::MusicBrainzRecordingId, ItemValue::Text("abc".into())));
        tag.push(TagItem::new(ItemKey::Genre, ItemValue::Text("Rock".into())));
        tag.push(TagItem::new(ItemKey::Genre, ItemValue::Text("Pop".into())));
        tag.push(TagItem::new(ItemKey::TrackArtist, ItemValue::Text("Artist".into())));
        tag.push(TagItem::new(ItemKey::Publisher, ItemValue::Text("  ".into())));
        tag.push(TagItem::new(ItemKey::EncoderSettings, ItemValue::Binary(vec![1, 2])));
        tag.push(TagItem::new(ItemKey::TrackTitle, ItemValue::Text("Song\0Other".into())));

        let fields = named_fields(&tag);

        assert_eq!(
            pairs(&fields),
            vec![
                field("Название", "Song; Other"),
                field("Исполнитель", "Artist"),
                field("Жанр", "Rock"),
                field("Жанр", "Pop"),
                field("MusicBrainzRecordingId", "abc"),
            ]
        );
        // Номер - место в теге, считая пропущенные пустые и двоичные поля.
        let sources: Vec<_> = fields.iter().map(|field| field.source.clone()).collect();
        assert_eq!(sources, [6, 3, 1, 2, 0].map(FieldSource::Item));
    }

    #[test]
    fn id3v2_custom_fields_are_kept_by_description() {
        let mut tag = Id3v2Tag::new();
        tag.insert(Frame::UserText(ExtendedTextFrame::new(TextEncoding::UTF8, "purl", "https://example.com/v")));
        tag.insert(Frame::UserText(ExtendedTextFrame::new(TextEncoding::UTF8, "REPLAYGAIN_TRACK_GAIN", "-6 dB")));
        tag.insert(Frame::UserText(ExtendedTextFrame::new(TextEncoding::UTF8, "", "no name")));
        tag.insert(Frame::UserUrl(ExtendedUrlFrame::new(TextEncoding::UTF8, "shop", "https://shop")));
        tag.insert(Frame::Text(TextInformationFrame::new(FrameId::new("TIT2").unwrap(), TextEncoding::UTF8, "Song")));

        let fields = id3v2_fields(&tag);

        assert_eq!(
            pairs(&fields),
            vec![
                field("purl", "https://example.com/v"),
                field("TXXX", "no name"),
                field("shop", "https://shop"),
            ]
        );
        assert_eq!(fields[1].source, FieldSource::UserText(String::new()));
        assert_eq!(fields[2].source, FieldSource::UserUrl("shop".into()));
    }

    #[test]
    fn vorbis_custom_fields_are_kept_by_key() {
        let mut tag = VorbisComments::default();
        tag.push("TITLE".to_string(), "Song".to_string());
        tag.push("SOURCE".to_string(), "vinyl".to_string());
        tag.push("RATING:me@example.com".to_string(), "80".to_string());
        tag.push("EMPTY".to_string(), String::new());
        tag.push("SOURCE".to_string(), "tape".to_string());

        let fields = vorbis_fields(&tag);

        assert_eq!(pairs(&fields), vec![field("SOURCE", "vinyl"), field("SOURCE", "tape")]);
        assert_eq!(fields[1].source, FieldSource::Vorbis("SOURCE".into(), 1));
    }

    #[test]
    fn reads_common_and_custom_fields_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wav");
        write_wav(&path, 8000, 1);
        tag_file(&path, |tag| {
            tag.insert_text(ItemKey::TrackArtist, "Artist".into());
            tag.insert_text(ItemKey::TrackTitle, "Song".into());
        });
        let mut id3 = WavFile::read_from(&mut File::open(&path).unwrap(), ParseOptions::new())
            .unwrap()
            .id3v2()
            .cloned()
            .unwrap();
        id3.insert(Frame::UserText(ExtendedTextFrame::new(TextEncoding::UTF8, "Rip date", "2020")));
        id3.save_to_path(&path, WriteOptions::default()).unwrap();

        let tags = read_tags(&path).unwrap();

        assert_eq!(tags.kind, Some("ID3v2"));
        assert_eq!(tags.target, Some(TagType::Id3v2));
        assert!(tags.custom_fields);
        assert_eq!(
            pairs(&tags.fields),
            vec![field("Название", "Song"), field("Исполнитель", "Artist"), field("Rip date", "2020")]
        );
    }

    #[test]
    fn reads_tags_of_file_with_wrong_extension() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("track.wav");
        write_wav(&wav, 8000, 1);
        tag_file(&wav, |tag| {
            tag.insert_text(ItemKey::TrackTitle, "Song".into());
        });
        let mp3 = dir.path().join("track.mp3");
        std::fs::rename(&wav, &mp3).unwrap();

        assert_eq!(pairs(&read_tags(&mp3).unwrap().fields), vec![field("Название", "Song")]);
    }

    #[test]
    fn file_without_tags_has_no_fields_and_missing_file_is_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.wav");
        write_wav(&path, 8000, 1);

        let tags = read_tags(&path).unwrap();
        assert_eq!((tags.kind, tags.fields.len()), (None, 0));
        // Тегов нет - правка пойдёт в основной тег формата.
        assert!(tags.target.is_some());
        assert!(read_tags(&dir.path().join("absent.mp3")).is_err());
    }
}
