use std::collections::BTreeMap;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const SETTINGS_SCHEMA: u32 = 1;
pub const IMAGE_TARGETS: [&str; 7] = ["png", "jpg", "webp", "gif", "bmp", "tiff", "avif"];
pub const AUDIO_TARGETS: [&str; 7] = ["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"];
pub const VIDEO_TARGETS: [&str; 5] = ["mp4", "mkv", "webm", "mov", "avi"];
pub const PDF_TARGETS: [&str; 5] = ["merge", "split", "rotate", "extract", "compress"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en-US")]
    EnUs,
}

impl Default for Language {
    fn default() -> Self {
        Self::ZhCn
    }
}

impl Language {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "zh-CN" => Some(Self::ZhCn),
            "en-US" => Some(Self::EnUs),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    pub image: String,
    pub audio: String,
    pub video: String,
    pub pdf: String,
}

impl Default for Targets {
    fn default() -> Self {
        Self {
            image: "jpg".to_owned(),
            audio: "mp3".to_owned(),
            video: "mp4".to_owned(),
            pdf: "merge".to_owned(),
        }
    }
}

impl Targets {
    fn valid(&self) -> bool {
        IMAGE_TARGETS.contains(&self.image.as_str())
            && AUDIO_TARGETS.contains(&self.audio.as_str())
            && VIDEO_TARGETS.contains(&self.video.as_str())
            && PDF_TARGETS.contains(&self.pdf.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportMode {
    Source,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportSettings {
    pub mode: ExportMode,
    pub directory: Option<String>,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            mode: ExportMode::Source,
            directory: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamingSettings {
    pub prefix: String,
    pub suffix: String,
}

impl Default for NamingSettings {
    fn default() -> Self {
        Self {
            prefix: String::new(),
            suffix: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub schema: u32,
    pub language: Language,
    pub targets: Targets,
    pub export: ExportSettings,
    pub naming: NamingSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema: SETTINGS_SCHEMA,
            language: Language::default(),
            targets: Targets::default(),
            export: ExportSettings::default(),
            naming: NamingSettings::default(),
        }
    }
}

impl Settings {
    fn normalized_for_save(mut self) -> Result<Self, SettingsErrorCode> {
        if self.schema != SETTINGS_SCHEMA || !self.targets.valid() {
            return Err(SettingsErrorCode::Invalid);
        }
        match self.export.mode {
            ExportMode::Source => self.export.directory = None,
            ExportMode::Custom => match self.export.directory.as_deref() {
                Some(directory) if valid_local_absolute_path(directory) => {}
                _ => return Err(SettingsErrorCode::Invalid),
            },
        }
        Ok(self)
    }

    fn differs_besides_language(&self, other: &Self) -> bool {
        self.schema != other.schema
            || self.targets != other.targets
            || self.export != other.export
            || self.naming != other.naming
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingsErrorCode {
    Invalid,
    RunningOnlyLanguage,
    RecoveryRequired,
    LoadFailed,
    SaveFailed,
    BackupFailed,
}

#[derive(Debug, Clone, Serialize)]
pub struct SettingsView {
    pub settings: Settings,
    pub needs_recovery: bool,
    pub field_fallback: bool,
    pub unsaved: bool,
    pub missing_directory: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SaveResult {
    pub saved: bool,
    pub error: Option<SettingsErrorCode>,
    pub view: SettingsView,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoveryResult {
    pub recovered: bool,
    pub backup_name: Option<String>,
    pub error: Option<SettingsErrorCode>,
    pub view: SettingsView,
}

struct Inner {
    current: Settings,
    needs_recovery: bool,
    backup_path: Option<PathBuf>,
    field_fallback: bool,
    unsaved: bool,
    missing_directory: bool,
}

impl Inner {
    fn clean() -> Self {
        Self {
            current: Settings::default(),
            needs_recovery: false,
            backup_path: None,
            field_fallback: false,
            unsaved: false,
            missing_directory: false,
        }
    }

    fn corrupted() -> Self {
        let mut inner = Self::clean();
        inner.needs_recovery = true;
        inner
    }
}

pub struct SettingsStore {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl SettingsStore {
    pub fn load_default() -> Result<Self, SettingsErrorCode> {
        Ok(Self::load_at(default_settings_path()?))
    }

    pub fn load_at(path: PathBuf) -> Self {
        let inner = match fs::read(&path) {
            Ok(bytes) => match parse_document(&bytes) {
                Ok((current, field_fallback)) => {
                    let mut inner = Inner::clean();
                    inner.current = current;
                    inner.field_fallback = field_fallback;
                    inner.missing_directory = missing_for(&inner.current);
                    inner
                }
                Err(()) => Inner::corrupted(),
            },
            Err(error) if error.kind() == ErrorKind::NotFound => Inner::clean(),
            Err(_) => Inner::corrupted(),
        };
        Self {
            path,
            inner: Mutex::new(inner),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn view(&self) -> SettingsView {
        let inner = self.lock();
        view_of(&inner)
    }

    pub fn save(&self, next: Settings, tasks_running: bool) -> SaveResult {
        let mut inner = self.lock();
        if inner.needs_recovery {
            return save_failure(&inner, SettingsErrorCode::RecoveryRequired);
        }
        let normalized = match next.normalized_for_save() {
            Ok(settings) => settings,
            Err(error) => return save_failure(&inner, error),
        };
        if tasks_running && inner.current.differs_besides_language(&normalized) {
            return save_failure(&inner, SettingsErrorCode::RunningOnlyLanguage);
        }
        inner.current = normalized;
        inner.missing_directory = missing_for(&inner.current);
        persist_inner(&self.path, &mut inner)
    }

    pub fn retry_save(&self) -> SaveResult {
        let mut inner = self.lock();
        if inner.needs_recovery {
            return save_failure(&inner, SettingsErrorCode::RecoveryRequired);
        }
        if !inner.unsaved {
            return SaveResult {
                saved: true,
                error: None,
                view: view_of(&inner),
            };
        }
        inner.missing_directory = missing_for(&inner.current);
        persist_inner(&self.path, &mut inner)
    }

    pub fn recover_corrupt(&self) -> RecoveryResult {
        let mut inner = self.lock();
        if !inner.needs_recovery {
            return RecoveryResult {
                recovered: true,
                backup_name: None,
                error: None,
                view: view_of(&inner),
            };
        }
        let backup = match inner.backup_path.clone() {
            Some(path) => path,
            None => {
                let original = match fs::read(&self.path) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return recovery_failure(&inner, None, SettingsErrorCode::BackupFailed);
                    }
                };
                let path = match backup_corrupt(&self.path, &original) {
                    Ok(path) => path,
                    Err(()) => {
                        return recovery_failure(&inner, None, SettingsErrorCode::BackupFailed);
                    }
                };
                inner.backup_path = Some(path.clone());
                path
            }
        };
        let backup_name = backup
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let defaults = Settings::default();
        if write_settings_atomic(&self.path, &defaults).is_err() {
            inner.unsaved = true;
            return recovery_failure(
                &inner,
                backup_name,
                SettingsErrorCode::SaveFailed,
            );
        }
        inner.current = defaults;
        inner.needs_recovery = false;
        inner.backup_path = None;
        inner.field_fallback = false;
        inner.unsaved = false;
        inner.missing_directory = false;
        RecoveryResult {
            recovered: true,
            backup_name,
            error: None,
            view: view_of(&inner),
        }
    }
}

pub fn default_settings_path() -> Result<PathBuf, SettingsErrorCode> {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or(SettingsErrorCode::LoadFailed)?;
    let base = PathBuf::from(base);
    if !base.is_absolute() {
        return Err(SettingsErrorCode::LoadFailed);
    }
    Ok(base.join("format-forge").join("settings.json"))
}

fn view_of(inner: &Inner) -> SettingsView {
    SettingsView {
        settings: inner.current.clone(),
        needs_recovery: inner.needs_recovery,
        field_fallback: inner.field_fallback,
        unsaved: inner.unsaved,
        missing_directory: inner.missing_directory,
    }
}

fn save_failure(inner: &Inner, error: SettingsErrorCode) -> SaveResult {
    SaveResult {
        saved: false,
        error: Some(error),
        view: view_of(inner),
    }
}

fn recovery_failure(
    inner: &Inner,
    backup_name: Option<String>,
    error: SettingsErrorCode,
) -> RecoveryResult {
    RecoveryResult {
        recovered: false,
        backup_name,
        error: Some(error),
        view: view_of(inner),
    }
}

fn persist_inner(path: &Path, inner: &mut Inner) -> SaveResult {
    if write_settings_atomic(path, &inner.current).is_ok() {
        inner.unsaved = false;
        inner.field_fallback = false;
    } else {
        inner.unsaved = true;
    }
    if inner.unsaved {
        save_failure(inner, SettingsErrorCode::SaveFailed)
    } else {
        SaveResult {
            saved: true,
            error: None,
            view: view_of(inner),
        }
    }
}

fn parse_document(bytes: &[u8]) -> Result<(Settings, bool), ()> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| ())?;
    let value: Value = serde_json::from_str(text).map_err(|_| ())?;
    let object = value.as_object().ok_or(())?;
    if object
        .get("schema")
        .and_then(Value::as_u64)
        != Some(u64::from(SETTINGS_SCHEMA))
    {
        return Err(());
    }

    let mut settings = Settings::default();
    let mut fallback = false;

    match object
        .get("language")
        .and_then(Value::as_str)
        .and_then(Language::parse)
    {
        Some(language) => settings.language = language,
        None => fallback = true,
    }

    let target_map = object.get("targets").and_then(Value::as_object);
    parse_target(
        target_map,
        "image",
        &IMAGE_TARGETS,
        "jpg",
        &mut settings.targets.image,
        &mut fallback,
    );
    parse_target(
        target_map,
        "audio",
        &AUDIO_TARGETS,
        "mp3",
        &mut settings.targets.audio,
        &mut fallback,
    );
    parse_target(
        target_map,
        "video",
        &VIDEO_TARGETS,
        "mp4",
        &mut settings.targets.video,
        &mut fallback,
    );
    parse_target(
        target_map,
        "pdf",
        &PDF_TARGETS,
        "merge",
        &mut settings.targets.pdf,
        &mut fallback,
    );

    settings.export = parse_export(object.get("export"), &mut fallback);
    settings.naming = parse_naming(object.get("naming"), &mut fallback);
    Ok((settings, fallback))
}

fn parse_target(
    targets: Option<&Map<String, Value>>,
    key: &str,
    allowed: &[&str],
    replacement: &str,
    current: &mut String,
    fallback: &mut bool,
) {
    match targets.and_then(|targets| targets.get(key)).and_then(Value::as_str) {
        Some(value) if allowed.contains(&value) => *current = value.to_owned(),
        _ => {
            *current = replacement.to_owned();
            *fallback = true;
        }
    }
}

fn parse_export(value: Option<&Value>, fallback: &mut bool) -> ExportSettings {
    let Some(object) = value.and_then(Value::as_object) else {
        *fallback = true;
        return ExportSettings::default();
    };
    match object.get("mode").and_then(Value::as_str) {
        Some("source") => {
            if matches!(object.get("directory"), Some(Value::Null)) {
                ExportSettings {
                    mode: ExportMode::Source,
                    directory: None,
                }
            } else {
                *fallback = true;
                ExportSettings::default()
            }
        }
        Some("custom") => {
            let directory = object.get("directory").and_then(Value::as_str);
            match directory {
                Some(directory) if valid_local_absolute_path(directory) => ExportSettings {
                    mode: ExportMode::Custom,
                    directory: Some(directory.to_owned()),
                },
                _ => {
                    *fallback = true;
                    ExportSettings::default()
                }
            }
        }
        _ => {
            *fallback = true;
            ExportSettings::default()
        }
    }
}

fn parse_naming(value: Option<&Value>, fallback: &mut bool) -> NamingSettings {
    let Some(object) = value.and_then(Value::as_object) else {
        *fallback = true;
        return NamingSettings::default();
    };
    let mut naming = NamingSettings::default();
    match object.get("prefix").and_then(Value::as_str) {
        Some(prefix) => naming.prefix = prefix.to_owned(),
        None => *fallback = true,
    }
    match object.get("suffix").and_then(Value::as_str) {
        Some(suffix) => naming.suffix = suffix.to_owned(),
        None => *fallback = true,
    }
    naming
}

#[cfg(windows)]
fn valid_local_absolute_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return false;
    }
    for (index, ch) in path.char_indices() {
        if index < 2 {
            continue;
        }
        if (ch as u32) < 0x20
            || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        {
            return false;
        }
    }
    true
}

#[cfg(not(windows))]
fn valid_local_absolute_path(path: &str) -> bool {
    path.starts_with('/') && path.chars().all(|ch| ch != '\0')
}

#[cfg(windows)]
fn ordinary_directory(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let attributes = metadata.file_attributes();
    (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0
        && (attributes & FILE_ATTRIBUTE_REPARSE_POINT) == 0
}

#[cfg(not(windows))]
fn ordinary_directory(metadata: &Metadata) -> bool {
    let file_type = metadata.file_type();
    file_type.is_dir() && !file_type.is_symlink()
}

fn directory_available(value: &str) -> bool {
    if !valid_local_absolute_path(value) {
        return false;
    }
    match fs::symlink_metadata(Path::new(value)) {
        Ok(metadata) => ordinary_directory(&metadata),
        Err(_) => false,
    }
}

fn missing_for(settings: &Settings) -> bool {
    if settings.export.mode != ExportMode::Custom {
        return false;
    }
    settings
        .export
        .directory
        .as_deref()
        .is_none_or(|directory| !directory_available(directory))
}

fn write_settings_atomic(path: &Path, settings: &Settings) -> Result<(), ()> {
    let parent = path.parent().ok_or(())?;
    fs::create_dir_all(parent).map_err(|_| ())?;
    let mut bytes = serde_json::to_vec_pretty(settings).map_err(|_| ())?;
    bytes.push(b'\n');
    let mut temporary = tempfile::Builder::new()
        .prefix(".format-forge-settings-")
        .tempfile_in(parent)
        .map_err(|_| ())?;
    temporary.as_file_mut().write_all(&bytes).map_err(|_| ())?;
    temporary.as_file_mut().flush().map_err(|_| ())?;
    temporary.as_file().sync_all().map_err(|_| ())?;
    let _persisted = temporary.persist(path).map_err(|_| ())?;
    Ok(())
}

fn backup_corrupt(settings_path: &Path, original: &[u8]) -> Result<PathBuf, ()> {
    let parent = settings_path.parent().ok_or(())?;
    let mut sequence = 1_u64;
    loop {
        let candidate = parent.join(format!("settings.bad-{sequence}.json"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                let result = (|| -> std::io::Result<()> {
                    file.write_all(original)?;
                    file.flush()?;
                    file.sync_all()
                })();
                if result.is_err() {
                    drop(file);
                    let _ = fs::remove_file(&candidate);
                    return Err(());
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                sequence = sequence.checked_add(1).ok_or(())?;
            }
            Err(_) => return Err(()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LanguagePack {
    pub locale: Language,
    pub messages: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LanguagePacks {
    pub locales: [LanguagePack; 2],
}

impl LanguagePacks {
    pub fn pack(&self, language: Language) -> &LanguagePack {
        match language {
            Language::ZhCn => &self.locales[0],
            Language::EnUs => &self.locales[1],
        }
    }
}

#[derive(Debug, Clone)]
pub struct LanguagePackError(String);

const ZH_CN_JSON: &str = include_str!("../../locales/zh-CN.json");
const EN_US_JSON: &str = include_str!("../../locales/en-US.json");
const DIAGNOSTIC_CODES: &str = concat!(
    "ARGS INPUT OUTPUT POOL SPECIAL UNSUPPORTED EXISTS PATH COLLISION IO ",
    "LIMIT ENGINE TRANSCODE INVALID_IMAGE ENCODE INVALID_PDF ENCRYPTED ",
    "PAGE_RANGE PDF_WRITE INTERNAL"
);

static LANGUAGE_PACK_CACHE: OnceLock<Result<LanguagePacks, LanguagePackError>> =
    OnceLock::new();

pub fn language_packs() -> Result<&'static LanguagePacks, &'static LanguagePackError> {
    LANGUAGE_PACK_CACHE.get_or_init(build_language_packs).as_ref()
}

pub fn localized_message(language: Language, key: &str) -> Option<&'static str> {
    language_packs()
        .ok()?
        .pack(language)
        .messages
        .get(key)
        .map(String::as_str)
}

fn pack_error(message: impl Into<String>) -> LanguagePackError {
    LanguagePackError(message.into())
}

fn parse_pack(raw: &str) -> Result<BTreeMap<String, String>, LanguagePackError> {
    let messages: BTreeMap<String, String> =
        serde_json::from_str(raw).map_err(|_| pack_error("json"))?;
    if messages.is_empty()
        || messages
            .iter()
            .any(|(key, value)| key.is_empty() || value.trim().is_empty())
    {
        return Err(pack_error("entry"));
    }
    Ok(messages)
}

fn placeholders(text: &str) -> Result<Vec<String>, ()> {
    let mut names = Vec::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                let mut name = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    match next {
                        '}' => {
                            closed = true;
                            break;
                        }
                        value if value.is_ascii_alphanumeric() || value == '_' => {
                            name.push(value);
                        }
                        _ => return Err(()),
                    }
                }
                if !closed || name.is_empty() {
                    return Err(());
                }
                names.push(name);
            }
            '}' => return Err(()),
            _ => {}
        }
    }
    names.sort();
    Ok(names)
}

fn build_language_packs() -> Result<LanguagePacks, LanguagePackError> {
    let zh = parse_pack(ZH_CN_JSON)?;
    let en = parse_pack(EN_US_JSON)?;

    for (key, zh_text) in &zh {
        let en_text = en
            .get(key)
            .ok_or_else(|| pack_error(format!("key {key}")))?;
        let zh_names =
            placeholders(zh_text).map_err(|_| pack_error(format!("placeholder {key}")))?;
        let en_names =
            placeholders(en_text).map_err(|_| pack_error(format!("placeholder {key}")))?;
        if zh_names != en_names {
            return Err(pack_error(format!("placeholder {key}")));
        }
    }
    for key in en.keys() {
        if !zh.contains_key(key) {
            return Err(pack_error(format!("key {key}")));
        }
    }

    for code in DIAGNOSTIC_CODES.split_ascii_whitespace() {
        for suffix in ["reason", "action"] {
            let key = format!("error.{code}.{suffix}");
            if !zh.contains_key(&key) || !en.contains_key(&key) {
                return Err(pack_error(key));
            }
        }
    }
    for key in ["app.webview", "app.webviewTitle"] {
        if !zh.contains_key(key) || !en.contains_key(key) {
            return Err(pack_error(key));
        }
    }
    for map in [&zh, &en] {
        let text = map
            .get("error.LIMIT.reason")
            .ok_or_else(|| pack_error("error.LIMIT.reason"))?;
        placeholders(text).map_err(|_| pack_error("error.LIMIT.reason"))?;
        if !text.contains("{limits}") {
            return Err(pack_error("error.LIMIT.reason"));
        }
    }

    Ok(LanguagePacks {
        locales: [
            LanguagePack {
                locale: Language::ZhCn,
                messages: zh,
            },
            LanguagePack {
                locale: Language::EnUs,
                messages: en,
            },
        ],
    })
}
