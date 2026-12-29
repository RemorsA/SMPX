//! Запись правки тегов из окна «О треке».
//!
//! Файл не переписывается на месте. Правка пишется в скрытую копию рядом с ним, копия
//! перечитывается и сверяется с ожидаемым: поля - прежние с правкой, картинки на месте,
//! длительность та же. Только после этого копия встаёт на место файла. Если что-то не так,
//! файл остаётся прежним, а играющий трек дочитывает старую версию: она открыта у плеера.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};

use lofty::TextEncoding;
use lofty::config::{ParseOptions, WriteOptions};
use lofty::error::{FileEncodingError, FileParseError};
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::flac::FlacFile;
use lofty::id3::v2::{ExtendedTextFrame, Frame, Id3v2Tag, Id3v2Version};
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OpusFile, VorbisFile};
use lofty::picture::{Picture, PictureType};
use lofty::probe::Probe;
use lofty::tag::items::Timestamp;
use lofty::tag::{ItemKey, ItemValue, MergeTag, SplitTag, Tag, TagExt, TagItem, TagType};

use crate::cover::shown_picture;
use crate::i18n::tr;
use crate::tags::{self, FieldSource, TagField, TrackTags};

/// Поле, которое можно добавить: подпись и ключ. `key: None` - своё поле с именем по выбору.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewField {
    pub label: String,
    pub key: Option<ItemKey>,
}

/// Ключ добавленного поля.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewKey {
    Item(ItemKey),
    /// Своё поле: описание `TXXX` в ID3v2 или ключ Vorbis Comments.
    Own(String),
}

/// Что сделать с обложкой.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CoverChange {
    #[default]
    Keep,
    /// Новая передняя обложка - картинка JPEG или PNG как есть. Прочие картинки остаются.
    Replace(Vec<u8>),
    /// Убрать все картинки: иначе обложкой покажется следующая.
    Remove,
}

/// Правка тегов.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagEdit {
    /// Новые значения полей, что уже были в файле. Пустое значение - поле удаляется.
    pub changed: Vec<(FieldSource, String)>,
    pub added: Vec<(NewKey, String)>,
    pub cover: CoverChange,
}

impl TagEdit {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.added.is_empty() && self.cover == CoverChange::Keep
    }

    /// Новое значение поля, если его правили.
    fn change(&self, source: &FieldSource) -> Option<&str> {
        self.changed
            .iter()
            .rev()
            .find(|(changed, _)| changed == source)
            .map(|(_, value)| value.trim())
    }

    /// Добавленные поля с непустыми значениями.
    fn additions(&self) -> impl Iterator<Item = (&NewKey, &str)> {
        self.added
            .iter()
            .map(|(key, value)| (key, value.trim()))
            .filter(|(_, value)| !value.is_empty())
    }
}

/// Почему правка не записана. Файл при этом остался прежним.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// Теги этого файла не записываются.
    NotWritable,
    /// У файла нет права на запись.
    ReadOnly,
    /// Файл поменялся с тех пор, как его теги прочитали для правки.
    Changed,
    /// Значение не подходит полю; текст - для показа.
    Invalid(String),
    /// После записи поля или картинки вышли не те, что ждали; текст - для показа.
    Mismatch(String),
    /// Ошибка чтения или записи файла.
    Io(String),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotWritable => f.write_str(tr("теги этого файла не записываются", "tags of this file cannot be written")),
            Self::ReadOnly => f.write_str(tr("файл только для чтения", "the file is read-only")),
            Self::Changed => f.write_str(tr("файл изменился, пока шла правка: закройте окно и откройте его снова", "the file changed while you were editing: close the window and open it again")),
            Self::Invalid(text) | Self::Mismatch(text) | Self::Io(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for EditError {}

impl From<io::Error> for EditError {
    fn from(err: io::Error) -> Self {
        Self::Io(match err.kind() {
            io::ErrorKind::PermissionDenied => tr("нет прав на запись в папку с файлом", "no permission to write to the folder with the file").to_string(),
            io::ErrorKind::NotFound => tr("файла больше нет", "the file no longer exists").to_string(),
            io::ErrorKind::StorageFull => tr("на диске не хватает места", "not enough space on the disk").to_string(),
            io::ErrorKind::ReadOnlyFilesystem => tr("диск только для чтения", "the disk is read-only").to_string(),
            _ => tr(format!("ошибка записи: {err}"), format!("write error: {err}")),
        })
    }
}

impl From<FileParseError> for EditError {
    fn from(err: FileParseError) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<FileEncodingError> for EditError {
    fn from(err: FileEncodingError) -> Self {
        Self::Io(err.to_string())
    }
}

/// Поля, которые не предлагаются к добавлению: у них особый формат значения.
const NOT_ADDABLE: &[ItemKey] = &[ItemKey::Popularimeter, ItemKey::Length];
/// Ключи-пары к номеру трека и диска: у формата один код поля на двоих, но это разные поля.
const PAIRED: &[ItemKey] = &[ItemKey::TrackTotal, ItemKey::DiscTotal];
/// Поля-ссылки: значение у них - адрес, а не текст.
const LOCATORS: &[ItemKey] = &[
    ItemKey::TrackArtistUrl,
    ItemKey::AudioFileUrl,
    ItemKey::AudioSourceUrl,
    ItemKey::PublisherUrl,
    ItemKey::CopyrightUrl,
    ItemKey::CommercialInformationUrl,
    ItemKey::PaymentUrl,
    ItemKey::RadioStationUrl,
];

/// Какие поля можно добавить в теги этого файла: сначала своё поле, если формат его держит,
/// потом поля из `LABELS`, которые есть у формата и которых ещё нет в файле. Поля, у которых
/// в формате один код (например «Издатель» и «Лейбл» в ID3v2), предлагаются один раз.
pub fn addable_fields(tags: &TrackTags) -> Vec<NewField> {
    let Some(target) = tags.target else {
        return Vec::new();
    };
    let mut fields = Vec::new();
    if tags.custom_fields {
        fields.push(NewField {
            label: tr("Своё поле", "Custom field").to_string(),
            key: None,
        });
    }
    let mut codes: Vec<&str> = Vec::new();
    let mut labels: Vec<&str> = Vec::new();
    // Повторы подписей отсекаются по русской: набор полей не зависит от языка.
    for &(key, ru, en) in tags::LABELS {
        let Some(code) = key.map_key(target) else {
            continue;
        };
        let present = tags.fields.iter().any(|field| field.key == Some(key));
        let same_code = codes.contains(&code) && !PAIRED.contains(&key);
        let hidden = NOT_ADDABLE.contains(&key) || tags::TECHNICAL_KEYS.contains(&key);
        if hidden || present || labels.contains(&ru) || same_code {
            continue;
        }
        codes.push(code);
        labels.push(ru);
        fields.push(NewField {
            label: tr(ru, en).to_string(),
            key: Some(key),
        });
    }
    fields
}

/// Записывает правку в файл.
///
/// `before` - теги, которые пользователь видел и правил (`tags::read_tags` того же файла):
/// если файл с тех пор поменялся, правка не пишется.
pub fn save_tags(path: &Path, before: &TrackTags, edit: &TagEdit) -> Result<(), EditError> {
    let target = before.target.ok_or(EditError::NotWritable)?;
    let edit = normalize(edit, target, before.custom_fields)?;
    check_values(&edit, before, target)?;

    // По ссылке - к самому файлу: копия встанет на его место, а ссылка останется ссылкой.
    let real = fs::canonicalize(path)?;
    if fs::metadata(&real)?.permissions().readonly() {
        return Err(EditError::ReadOnly);
    }
    let copy = TempCopy::new(&real)?;
    let current = tags::read_tags(copy.path())?;
    if !current.same_content(before) {
        return Err(EditError::Changed);
    }
    // Имена полей берутся из только что прочитанного: язык интерфейса мог смениться после `before`.
    let expected = expected_fields(&current, &edit);
    let pictures_before = all_pictures(copy.path())?;
    let duration_before = duration(copy.path())?;

    write(copy.path(), &edit, target)?;

    check_fields(copy.path(), &expected)?;
    check_pictures(copy.path(), &pictures_before, &edit.cover, target)?;
    if duration(copy.path())?.abs_diff(duration_before) > 1000 {
        return Err(EditError::Mismatch(
            tr("после записи у файла вышла другая длительность", "the file duration changed after writing").to_string(),
        ));
    }
    copy.replace(&real)?;
    Ok(())
}

/// Приводит правку к виду, в котором её запишет формат: своё поле с именем, которое lofty
/// знает (например `REPLAYGAIN_TRACK_GAIN`), становится обычным полем; ключи Vorbis Comments -
/// заглавными буквами. Проверяет имена своих полей.
fn normalize(edit: &TagEdit, target: TagType, custom_fields: bool) -> Result<TagEdit, EditError> {
    let mut normalized = TagEdit {
        changed: edit.changed.clone(),
        added: Vec::new(),
        cover: edit.cover.clone(),
    };
    for (key, value) in &edit.added {
        let key = match key {
            NewKey::Item(key) => NewKey::Item(*key),
            NewKey::Own(name) => {
                if !custom_fields {
                    return Err(EditError::Invalid(tr("в этот формат своё поле не записывается", "this format cannot store custom fields").to_string()));
                }
                let name = name.trim();
                let name = if target == TagType::VorbisComments { name.to_ascii_uppercase() } else { name.to_string() };
                if value.trim().is_empty() {
                    // Пустое поле не записывается, имя у него можно не проверять.
                    NewKey::Own(name)
                } else if let Some(known) = ItemKey::from_key(target, &name) {
                    NewKey::Item(known)
                } else {
                    check_own_name(&name, target)?;
                    NewKey::Own(name)
                }
            }
        };
        normalized.added.push((key, value.clone()));
    }
    Ok(normalized)
}

fn check_own_name(name: &str, target: TagType) -> Result<(), EditError> {
    if name.is_empty() {
        return Err(EditError::Invalid(tr("у своего поля нет имени", "the custom field has no name").to_string()));
    }
    // В Vorbis Comments ключ - латиница, цифры и знаки без «=».
    if target == TagType::VorbisComments && !name.bytes().all(|byte| (0x20..=0x7d).contains(&byte) && byte != b'=') {
        return Err(EditError::Invalid(tr(
            format!("имя поля «{name}»: в этом формате - только латинские буквы, цифры и знаки без «=»"),
            format!("field name “{name}”: this format allows only Latin letters, digits and symbols except “=”"),
        )));
    }
    Ok(())
}

/// Проверяет значения, которые формат запишет иначе или не запишет вовсе.
fn check_values(edit: &TagEdit, before: &TrackTags, target: TagType) -> Result<(), EditError> {
    let mut checks: Vec<(ItemKey, String, &str)> = Vec::new();
    for (source, value) in &edit.changed {
        let field = before.fields.iter().find(|field| &field.source == source);
        if let Some(TagField { key: Some(key), name, .. }) = field {
            checks.push((*key, name.clone(), value.trim()));
        }
    }
    let mut own_names: Vec<&str> = Vec::new();
    for (key, value) in edit.additions() {
        match key {
            NewKey::Item(key) => checks.push((*key, tags::key_label(*key), value)),
            NewKey::Own(name) if target == TagType::Id3v2 => {
                // Два TXXX с одним описанием ID3v2 не держит: второе заменило бы первое.
                let source = FieldSource::UserText(name.clone());
                let taken = before.fields.iter().any(|field| field.source == source && edit.change(&source) != Some(""));
                if taken || own_names.contains(&name.as_str()) {
                    return Err(EditError::Invalid(tr(format!("поле «{name}» уже есть"), format!("field “{name}” already exists"))));
                }
                own_names.push(name);
            }
            NewKey::Own(_) => {}
        }
    }
    for (key, name, value) in checks {
        if value.is_empty() {
            continue;
        }
        let fraction = key == ItemKey::Bpm && value.parse::<f64>().is_ok_and(f64::is_finite);
        if key.is_numeric() && value.parse::<u64>().is_err() && !fraction {
            return Err(EditError::Invalid(tr(format!("«{name}»: нужно число"), format!("“{name}”: a number is required"))));
        }
        if key.is_flag() && value != "0" && value != "1" {
            return Err(EditError::Invalid(tr(format!("«{name}»: 1 - да, 0 - нет"), format!("“{name}”: 1 - yes, 0 - no"))));
        }
        // ID3v2 хранит даты в своём виде: другой текст туда не запишется.
        if key.is_timestamp() && target == TagType::Id3v2 && value.parse::<Timestamp>().is_err() {
            return Err(EditError::Invalid(tr(format!("«{name}»: дата в виде 2024 или 2024-05-17"), format!("“{name}”: use a date like 2024 or 2024-05-17"))));
        }
    }
    Ok(())
}

/// Какие поля должны оказаться в файле после записи: прежние с правкой и добавленные.
fn expected_fields(before: &TrackTags, edit: &TagEdit) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    for field in &before.fields {
        match edit.change(&field.source) {
            None => fields.push((field.name.clone(), field.value.clone())),
            Some("") => {}
            Some(value) => fields.push((field.name.clone(), value.to_string())),
        }
    }
    for (key, value) in edit.additions() {
        let name = match key {
            NewKey::Item(key) => tags::key_label(*key),
            NewKey::Own(name) => tags::own_name(name, "TXXX"),
        };
        fields.push((name, value.to_string()));
    }
    fields
}

/// Пишет правку в файл: в тег `target`, свои поля - в тег формата.
fn write(path: &Path, edit: &TagEdit, target: TagType) -> Result<(), EditError> {
    let tagged = read_file(path, false)?;
    let file_type = tagged.file_type();
    let shown = tags::shown_tag(&tagged);
    let shown_type = shown.map(Tag::tag_type);
    // Поля, номера которых видел пользователь. Если пишем в другой тег (показан был ID3v1),
    // они переносятся туда.
    let seed: Vec<TagItem> = shown.map(|tag| tag.items().cloned().collect()).unwrap_or_default();
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;

    if target == TagType::Id3v2 && tags::is_id3v2_file(file_type) {
        // ID3v2 правится целиком в теге формата: так сохраняются его версия и флаги.
        let mut id3v2 = tags::read_id3v2(&mut file, file_type)?.unwrap_or_default();
        let id3v23 = id3v2.original_version() == Id3v2Version::V3;
        edit_id3v2_own(&mut id3v2, edit);
        let (rest, mut tag) = id3v2.split_tag();
        let items = if shown_type == Some(target) { tag.items().cloned().collect() } else { seed };
        set_items(&mut tag, edit_items(items, edit));
        edit_cover(&mut tag, &edit.cover)?;
        let id3v2 = rest.merge_tag(tag);
        // lofty определяет формат с текущего места в файле, а чтение тега его сдвинуло.
        file.rewind()?;
        id3v2.save_to(&mut file, WriteOptions::new().use_id3v23(id3v23))?;
        return Ok(());
    }

    let generic = edit.changed.iter().any(|(source, _)| matches!(source, FieldSource::Item(_)))
        || edit.additions().any(|(key, _)| matches!(key, NewKey::Item(_)))
        || edit.cover != CoverChange::Keep
        || shown_type != Some(target);
    if generic {
        let mut tag = tagged.tag(target).cloned().unwrap_or_else(|| Tag::new(target));
        let items = if shown_type == Some(target) { tag.items().cloned().collect() } else { seed };
        set_items(&mut tag, edit_items(items, edit));
        edit_cover(&mut tag, &edit.cover)?;
        tag.save_to(&mut file, WriteOptions::new())?;
    }

    let own = edit.changed.iter().any(|(source, _)| matches!(source, FieldSource::Vorbis(..)))
        || edit.additions().any(|(key, _)| matches!(key, NewKey::Own(_)));
    if own && target == TagType::VorbisComments {
        // Свои поля - после общих: запись общего тега переписывает весь тег формата,
        // а свои поля, прочитанные заново, уже в нём.
        drop(file);
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        let options = ParseOptions::new().read_properties(false);
        match file_type {
            FileType::Flac => {
                let mut flac = FlacFile::read_from(&mut file, options)?;
                let mut comments = flac.vorbis_comments().cloned().unwrap_or_default();
                edit_vorbis_own(&mut comments, edit);
                flac.set_vorbis_comments(comments);
                file.rewind()?;
                flac.save_to(&mut file, WriteOptions::new())?;
            }
            FileType::Vorbis => {
                let mut ogg = VorbisFile::read_from(&mut file, options)?;
                edit_vorbis_own(ogg.vorbis_comments_mut(), edit);
                file.rewind()?;
                ogg.save_to(&mut file, WriteOptions::new())?;
            }
            FileType::Opus => {
                let mut ogg = OpusFile::read_from(&mut file, options)?;
                edit_vorbis_own(ogg.vorbis_comments_mut(), edit);
                file.rewind()?;
                ogg.save_to(&mut file, WriteOptions::new())?;
            }
            _ => return Err(EditError::NotWritable),
        }
    }
    Ok(())
}

/// Поля общего тега после правки: изменённые - с новым значением (язык и описание
/// комментария остаются), удалённые - выброшены, добавленные - в конце.
fn edit_items(items: Vec<TagItem>, edit: &TagEdit) -> Vec<TagItem> {
    let mut edited = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        match edit.change(&FieldSource::Item(index)) {
            None => edited.push(item),
            Some("") => {}
            Some(value) => {
                let value = match item.value() {
                    ItemValue::Locator(_) => ItemValue::Locator(value.to_string()),
                    _ => ItemValue::Text(value.to_string()),
                };
                let mut changed = TagItem::new(item.key(), value);
                changed.set_lang(*item.lang());
                changed.set_description(item.description().to_string());
                edited.push(changed);
            }
        }
    }
    for (key, value) in edit.additions() {
        if let NewKey::Item(key) = key {
            let value = if LOCATORS.contains(key) {
                ItemValue::Locator(value.to_string())
            } else {
                ItemValue::Text(value.to_string())
            };
            edited.push(TagItem::new(*key, value));
        }
    }
    edited
}

/// Заменяет поля тега. Поля пишутся без проверки ключа: прежние пришли из этого же тега
/// (или из показанного, для переноса), а добавленные выбраны из `addable_fields`.
/// Чего формат не держит, не запишется, и это покажет сверка после записи.
fn set_items(tag: &mut Tag, items: Vec<TagItem>) {
    tag.retain(|_| false);
    for item in items {
        tag.push_unchecked(item);
    }
}

fn edit_cover(tag: &mut Tag, cover: &CoverChange) -> Result<(), EditError> {
    match cover {
        CoverChange::Keep => {}
        CoverChange::Replace(bytes) => {
            let mut picture = Picture::from_reader(&mut bytes.as_slice())
                .map_err(|_| EditError::Invalid(tr("обложка - не картинка JPEG или PNG", "the cover is not a JPEG or PNG image").to_string()))?;
            picture.set_pic_type(PictureType::CoverFront);
            if keeps_picture_types(tag.tag_type()) {
                tag.remove_picture_type(PictureType::CoverFront);
            } else {
                remove_pictures(tag);
            }
            tag.push_picture(picture);
        }
        CoverChange::Remove => remove_pictures(tag),
    }
    Ok(())
}

fn remove_pictures(tag: &mut Tag) {
    while !tag.pictures().is_empty() {
        tag.remove_picture(0);
    }
}

/// Помнит ли тег, какая картинка - обложка. В MP4 у картинок нет вида: там обложка -
/// единственная картинка, и при замене прочие убираются.
fn keeps_picture_types(tag_type: TagType) -> bool {
    tag_type != TagType::Mp4Ilst
}

/// Свои поля ID3v2: `TXXX` и `WXXX` по описанию.
fn edit_id3v2_own(tag: &mut Id3v2Tag, edit: &TagEdit) {
    let mut done: Vec<FieldSource> = Vec::new();
    tag.retain_mut(|frame| {
        let (source, content) = match frame {
            Frame::UserText(frame) if tags::own_user_text(&frame.description) => {
                (FieldSource::UserText(frame.description.to_string()), &mut frame.content)
            }
            Frame::UserUrl(frame) if tags::own_user_url(&frame.description) => {
                (FieldSource::UserUrl(frame.description.to_string()), &mut frame.content)
            }
            _ => return true,
        };
        // Одно поле с таким описанием - одно, как его показали.
        if done.contains(&source) {
            return true;
        }
        let Some(value) = edit.change(&source) else {
            return true;
        };
        done.push(source);
        if value.is_empty() {
            return false;
        }
        *content = value.to_string().into();
        true
    });
    for (key, value) in edit.additions() {
        if let NewKey::Own(name) = key {
            tag.insert(Frame::UserText(ExtendedTextFrame::new(
                TextEncoding::UTF8,
                name.clone(),
                value.to_string(),
            )));
        }
    }
}

/// Свои поля Vorbis Comments: по ключу и номеру среди полей с тем же ключом.
fn edit_vorbis_own(comments: &mut VorbisComments, edit: &TagEdit) {
    let items: Vec<(String, String)> = comments.take_items().collect();
    let mut seen: Vec<String> = Vec::new();
    for (key, value) in items {
        if !tags::own_vorbis(&key, &value) {
            comments.push(key, value);
            continue;
        }
        let nth = seen.iter().filter(|other| **other == key).count();
        seen.push(key.clone());
        match edit.change(&FieldSource::Vorbis(key.clone(), nth)) {
            None => comments.push(key, value),
            Some("") => {}
            Some(changed) => comments.push(key, changed.to_string()),
        }
    }
    for (key, value) in edit.additions() {
        if let NewKey::Own(name) = key {
            comments.push(name.clone(), value.to_string());
        }
    }
}

/// Сверяет поля после записи с ожидаемыми. Числа сравниваются как числа: «03» и «3» - одно.
fn check_fields(path: &Path, expected: &[(String, String)]) -> Result<(), EditError> {
    let after = tags::read_tags(path)?;
    let normal = |(name, value): &(String, String)| {
        let value = value.trim();
        let value = value.parse::<u64>().map_or_else(|_| value.to_string(), |number| number.to_string());
        (name.clone(), value)
    };
    let mut want: Vec<(String, String)> = expected.iter().map(normal).collect();
    let mut got: Vec<(String, String)> = after
        .fields
        .into_iter()
        .map(|field| normal(&(field.name, field.value)))
        .collect();
    want.sort();
    got.sort();
    if want == got {
        return Ok(());
    }
    let missing: Vec<String> = want
        .iter()
        .filter(|field| !got.contains(field))
        .map(|(name, value)| tr(format!("«{name}: {value}»"), format!("“{name}: {value}”")))
        .collect();
    let extra: Vec<String> = got
        .iter()
        .filter(|field| !want.contains(field))
        .map(|(name, value)| tr(format!("«{name}: {value}»"), format!("“{name}: {value}”")))
        .collect();
    let mut text = String::from(tr("формат записал поля не так", "the format saved the fields incorrectly"));
    if !missing.is_empty() {
        let list = missing.join(", ");
        text += &tr(format!(": не записалось {list}"), format!(": missing {list}"));
    }
    if !extra.is_empty() {
        let (mark, list) = (if missing.is_empty() { ":" } else { ";" }, extra.join(", "));
        text += &tr(format!("{mark} вышло {list}"), format!("{mark} got {list}"));
    }
    Err(EditError::Mismatch(text))
}

/// Картинка: вид и данные.
type PictureData = (PictureType, Vec<u8>);

fn all_pictures(path: &Path) -> Result<Vec<PictureData>, EditError> {
    let tagged = read_file(path, false)?;
    let mut pictures: Vec<PictureData> = tagged
        .tags()
        .iter()
        .flat_map(|tag| tag.pictures())
        .map(|picture| (picture.pic_type(), picture.data().to_vec()))
        .collect();
    pictures.sort_by(|a, b| (a.0.as_u8(), &a.1).cmp(&(b.0.as_u8(), &b.1)));
    Ok(pictures)
}

/// Сверяет картинки после записи: без правки обложки - все прежние; новая обложка -
/// показывается она, а прочие картинки остались; убрали - картинок нет.
fn check_pictures(path: &Path, before: &[PictureData], cover: &CoverChange, target: TagType) -> Result<(), EditError> {
    let after = all_pictures(path)?;
    let others = |pictures: &[PictureData]| -> Vec<PictureData> {
        pictures.iter().filter(|(kind, _)| *kind != PictureType::CoverFront).cloned().collect()
    };
    let ok = match cover {
        CoverChange::Keep => after == before,
        CoverChange::Replace(bytes) => {
            let tagged = read_file(path, false)?;
            let shown = shown_picture(&tagged).map(|picture| picture.data().to_vec());
            let rest_kept = if keeps_picture_types(target) { others(&after) == others(before) } else { after.len() == 1 };
            shown.as_ref() == Some(bytes) && rest_kept
        }
        CoverChange::Remove => after.is_empty(),
    };
    if ok {
        return Ok(());
    }
    Err(EditError::Mismatch(match cover {
        CoverChange::Keep => tr("после записи картинки в файле не те, что были", "the pictures in the file changed after writing"),
        CoverChange::Replace(_) => tr("новая обложка не записалась", "the new cover was not saved"),
        CoverChange::Remove => tr("картинка осталась в другом теге файла", "the picture remains in another tag of the file"),
    }
    .to_string()))
}

/// Длительность в миллисекундах.
fn duration(path: &Path) -> Result<u128, EditError> {
    Ok(read_file(path, true)?.properties().duration().as_millis())
}

/// Читает файл, определяя формат по содержимому.
fn read_file(path: &Path, properties: bool) -> Result<TaggedFile, EditError> {
    let options = ParseOptions::new().read_properties(properties).read_cover_art(!properties);
    Ok(Probe::open(path)?.options(options).guess_file_type()?.read()?)
}

/// Скрытая копия файла рядом с ним. Удаляется, если её не поставили на место файла.
struct TempCopy {
    path: PathBuf,
    placed: bool,
}

impl TempCopy {
    fn new(real: &Path) -> io::Result<Self> {
        let dir = real.parent().ok_or_else(|| io::Error::other(tr("у файла нет папки", "the file has no folder")))?;
        let stem = real.file_stem().unwrap_or_default().to_string_lossy();
        // Расширение то же: по нему формат определяется, если по содержимому не вышло.
        // Скрытые файлы библиотека не читает, поэтому копия не попадёт в список.
        let ext = real.extension().map(|ext| format!(".{}", ext.to_string_lossy())).unwrap_or_default();
        let path = dir.join(format!(".{stem}.tag-edit-{}{ext}", std::process::id()));
        fs::copy(real, &path)?;
        Ok(Self { path, placed: false })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// Ставит копию на место файла одним переименованием: файл или прежний, или новый целиком.
    fn replace(mut self, real: &Path) -> io::Result<()> {
        File::open(&self.path)?.sync_all()?;
        fs::rename(&self.path, real)?;
        self.placed = true;
        if let Some(dir) = real.parent() {
            // Чтобы переименование пережило отключение питания. Не вышло - не беда.
            let _ = File::open(dir).and_then(|dir| dir.sync_all());
        }
        Ok(())
    }
}

impl Drop for TempCopy {
    fn drop(&mut self) {
        if !self.placed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Cursor;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use lofty::ogg::OggPictureStorage;
    use lofty::tag::Accessor;

    use crate::library::tests::{tag_file, write_wav};
    use crate::tags::read_tags;

    /// Подписи и значения полей файла.
    fn pairs(path: &Path) -> Vec<(String, String)> {
        read_tags(path).unwrap().fields.into_iter().map(|field| (field.name, field.value)).collect()
    }

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.to_string(), value.to_string())
    }

    fn source(tags: &TrackTags, name: &str) -> FieldSource {
        tags.fields.iter().find(|field| field.name == name).unwrap().source.clone()
    }

    /// Картинка PNG 2x2 одного цвета.
    fn png(shade: u8) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(2, 2, image::Rgb([shade, 0, 0]));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn picture(kind: PictureType, bytes: Vec<u8>) -> Picture {
        let mut picture = Picture::from_reader(&mut bytes.as_slice()).unwrap();
        picture.set_pic_type(kind);
        picture
    }

    /// WAV с ID3v2: название, исполнитель, жанр и своё поле «Rip date».
    fn tagged_wav(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        write_wav(&path, 8000, 2);
        tag_file(&path, |tag| {
            tag.insert_text(ItemKey::TrackTitle, "Song".into());
            tag.insert_text(ItemKey::TrackArtist, "Artist".into());
            tag.insert_text(ItemKey::Genre, "Rock".into());
        });
        edit_id3v2(&path, |id3| {
            id3.insert(Frame::UserText(ExtendedTextFrame::new(TextEncoding::UTF8, "Rip date", "2020")));
        });
        path
    }

    fn edit_id3v2(path: &Path, change: impl FnOnce(&mut Id3v2Tag)) {
        let mut file = OpenOptions::new().read(true).write(true).open(path).unwrap();
        let mut id3 = tags::read_id3v2(&mut file, FileType::Wav).unwrap().unwrap_or_default();
        change(&mut id3);
        file.rewind().unwrap();
        id3.save_to(&mut file, WriteOptions::new()).unwrap();
    }

    /// Минимальный FLAC: STREAMINFO на 2 секунды без звуковых кадров.
    fn write_flac(path: &Path) {
        let mut bytes = b"fLaC".to_vec();
        bytes.push(0x80); // последний блок, STREAMINFO
        bytes.extend_from_slice(&[0, 0, 34]);
        bytes.extend_from_slice(&4096u16.to_be_bytes());
        bytes.extend_from_slice(&4096u16.to_be_bytes());
        bytes.extend_from_slice(&[0; 6]); // размеры кадров неизвестны
        // 20 бит частоты (8000), 3 бита каналов - 1, 5 бит глубины - 1, 36 бит числа сэмплов (16000).
        let packed: u64 = (8000u64 << 44) | (15u64 << 36) | 16000;
        bytes.extend_from_slice(&packed.to_be_bytes());
        bytes.extend_from_slice(&[0; 16]); // MD5
        fs::write(path, bytes).unwrap();
    }

    fn no_temp_files(dir: &Path) {
        let left: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(left.is_empty(), "остались копии: {left:?}");
    }

    #[test]
    fn edits_removes_and_adds_id3v2_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = tagged_wav(dir.path(), "track.wav");
        let before = read_tags(&path).unwrap();
        let edit = TagEdit {
            changed: vec![
                (source(&before, "Название"), "  New song ".into()),
                (source(&before, "Исполнитель"), String::new()),
                (source(&before, "Rip date"), "2021".into()),
            ],
            added: vec![
                (NewKey::Item(ItemKey::AlbumTitle), "Album".into()),
                (NewKey::Item(ItemKey::TrackNumber), "03".into()),
                (NewKey::Own("Source".into()), "vinyl".into()),
                // Имя, которое lofty знает, пишется как обычное поле.
                (NewKey::Own("ARTISTS".into()), "A; B".into()),
                (NewKey::Own("Пустое".into()), "  ".into()),
            ],
            cover: CoverChange::Keep,
        };

        save_tags(&path, &before, &edit).unwrap();

        let mut fields = pairs(&path);
        fields.sort();
        let mut want = vec![
            pair("Название", "New song"),
            pair("Альбом", "Album"),
            pair("Жанр", "Rock"),
            pair("Номер трека", "3"),
            pair("Исполнители", "A; B"),
            pair("Rip date", "2021"),
            pair("Source", "vinyl"),
        ];
        want.sort();
        assert_eq!(fields, want);
        assert_eq!(duration(&path).unwrap(), 2000);
        no_temp_files(dir.path());
    }

    #[test]
    fn keeps_id3v23_and_other_frames() {
        let dir = tempfile::tempdir().unwrap();
        let path = tagged_wav(dir.path(), "track.wav");
        let mut file = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut id3 = tags::read_id3v2(&mut file, FileType::Wav).unwrap().unwrap();
        id3.insert(Frame::UserUrl(lofty::id3::v2::ExtendedUrlFrame::new(
            TextEncoding::UTF8,
            "shop",
            "https://shop",
        )));
        file.rewind().unwrap();
        id3.save_to(&mut file, WriteOptions::new().use_id3v23(true)).unwrap();
        drop(file);
        let before = read_tags(&path).unwrap();
        let edit = TagEdit {
            changed: vec![(source(&before, "Название"), "Other".into())],
            ..TagEdit::default()
        };

        save_tags(&path, &before, &edit).unwrap();

        let id3 = tags::read_id3v2(&mut File::open(&path).unwrap(), FileType::Wav).unwrap().unwrap();
        assert_eq!(id3.original_version(), Id3v2Version::V3);
        assert!(pairs(&path).contains(&pair("shop", "https://shop")));
        assert!(pairs(&path).contains(&pair("Название", "Other")));
    }

    #[test]
    fn replaces_and_removes_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wav");
        write_wav(&path, 8000, 1);
        tag_file(&path, |tag| {
            tag.insert_text(ItemKey::TrackTitle, "Song".into());
            tag.push_picture(picture(PictureType::CoverFront, png(10)));
            tag.push_picture(picture(PictureType::Artist, png(20)));
        });
        let before = read_tags(&path).unwrap();

        let edit = TagEdit {
            cover: CoverChange::Replace(png(30)),
            ..TagEdit::default()
        };
        save_tags(&path, &before, &edit).unwrap();

        let pictures = all_pictures(&path).unwrap();
        assert_eq!(pictures.len(), 2);
        assert!(pictures.contains(&(PictureType::CoverFront, png(30))));
        assert!(pictures.contains(&(PictureType::Artist, png(20))));
        assert_eq!(pairs(&path), vec![pair("Название", "Song")]);

        let edit = TagEdit {
            cover: CoverChange::Remove,
            ..TagEdit::default()
        };
        save_tags(&path, &before, &edit).unwrap();
        assert!(all_pictures(&path).unwrap().is_empty());

        let edit = TagEdit {
            cover: CoverChange::Replace(b"not a picture".to_vec()),
            ..TagEdit::default()
        };
        assert!(matches!(save_tags(&path, &before, &edit), Err(EditError::Invalid(_))));
        no_temp_files(dir.path());
    }

    #[test]
    fn edits_flac_vorbis_fields_and_keeps_pictures() {
        let dir = tempfile::tempdir().unwrap();
        // Расширение чужое: формат определяется по содержимому.
        let path = dir.path().join("track.mp3");
        write_flac(&path);
        let mut file = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut flac = FlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
        let mut comments = VorbisComments::default();
        comments.push("TITLE".into(), "Song".into());
        comments.push("SOURCE".into(), "vinyl".into());
        comments.push("SOURCE".into(), "tape".into());
        comments.push("XFIELD".into(), "calm".into());
        flac.set_vorbis_comments(comments);
        flac.insert_picture(picture(PictureType::CoverFront, png(40)), None).unwrap();
        file.rewind().unwrap();
        flac.save_to(&mut file, WriteOptions::new()).unwrap();
        drop(file);
        let before = read_tags(&path).unwrap();
        assert_eq!(before.target, Some(TagType::VorbisComments));
        assert!(before.custom_fields);
        let edit = TagEdit {
            changed: vec![
                (FieldSource::Vorbis("SOURCE".into(), 1), "cd".into()),
                (source(&before, "XFIELD"), String::new()),
                (source(&before, "Название"), "New".into()),
            ],
            added: vec![
                (NewKey::Own("label code".into()), "LC 123".into()),
                (NewKey::Item(ItemKey::Genre), "Jazz".into()),
            ],
            cover: CoverChange::Keep,
        };

        save_tags(&path, &before, &edit).unwrap();

        let mut fields = pairs(&path);
        fields.sort();
        let mut want = vec![
            pair("Название", "New"),
            pair("Жанр", "Jazz"),
            pair("SOURCE", "vinyl"),
            pair("SOURCE", "cd"),
            pair("LABEL CODE", "LC 123"),
        ];
        want.sort();
        assert_eq!(fields, want);
        assert_eq!(all_pictures(&path).unwrap(), vec![(PictureType::CoverFront, png(40))]);
        no_temp_files(dir.path());
    }

    #[test]
    fn refuses_changed_file_and_bad_values_without_touching_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = tagged_wav(dir.path(), "track.wav");
        let before = read_tags(&path).unwrap();
        let original = fs::read(&path).unwrap();

        let number = TagEdit {
            added: vec![(NewKey::Item(ItemKey::TrackNumber), "три".into())],
            ..TagEdit::default()
        };
        assert!(matches!(save_tags(&path, &before, &number), Err(EditError::Invalid(_))));
        let duplicate = TagEdit {
            added: vec![(NewKey::Own("Rip date".into()), "1999".into())],
            ..TagEdit::default()
        };
        assert!(matches!(save_tags(&path, &before, &duplicate), Err(EditError::Invalid(_))));
        assert_eq!(fs::read(&path).unwrap(), original);

        edit_id3v2(&path, |id3| {
            id3.set_title("Changed elsewhere".into());
        });
        let changed = fs::read(&path).unwrap();
        let edit = TagEdit {
            changed: vec![(source(&before, "Название"), "Mine".into())],
            ..TagEdit::default()
        };
        assert_eq!(save_tags(&path, &before, &edit), Err(EditError::Changed));
        assert_eq!(fs::read(&path).unwrap(), changed);
        no_temp_files(dir.path());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_read_only_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = tagged_wav(dir.path(), "track.wav");
        let before = read_tags(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let edit = TagEdit {
            changed: vec![(source(&before, "Название"), "Mine".into())],
            ..TagEdit::default()
        };

        assert_eq!(save_tags(&path, &before, &edit), Err(EditError::ReadOnly));
        assert_eq!(pairs(&path)[0], pair("Название", "Song"));
    }

    #[cfg(unix)]
    #[test]
    fn writes_through_symlink_to_the_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let real = tagged_wav(dir.path(), "real.wav");
        let link = dir.path().join("link.wav");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let before = read_tags(&link).unwrap();
        let edit = TagEdit {
            changed: vec![(source(&before, "Название"), "Mine".into())],
            ..TagEdit::default()
        };

        save_tags(&link, &before, &edit).unwrap();

        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert!(pairs(&real).contains(&pair("Название", "Mine")));
    }

    #[test]
    fn addable_fields_skip_present_and_duplicate_codes() {
        let dir = tempfile::tempdir().unwrap();
        let path = tagged_wav(dir.path(), "track.wav");
        let tags = read_tags(&path).unwrap();

        let fields = addable_fields(&tags);

        assert_eq!(fields[0].key, None);
        let labels: Vec<&str> = fields.iter().map(|field| field.label.as_str()).collect();
        assert!(labels.contains(&"Альбом"));
        assert!(labels.contains(&"Номер трека") && labels.contains(&"Всего треков"));
        assert!(!labels.contains(&"Название") && !labels.contains(&"Жанр"));
        // У «Издателя» и «Лейбла» в ID3v2 один код TPUB: предлагается один из них.
        let tpub = fields.iter().filter(|field| field.key.and_then(|key| key.map_key(TagType::Id3v2)) == Some("TPUB"));
        assert_eq!(tpub.count(), 1);
        let unique: std::collections::HashSet<&str> = labels.iter().copied().collect();
        assert_eq!(unique.len(), labels.len());
    }
}
