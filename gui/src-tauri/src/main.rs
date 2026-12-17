#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod media;
mod native;
mod plan;
mod queue;
mod settings;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};

use plan::{
    CapabilityTable, InspectResult, PdfOperation, PlanIssue, PlanRequest, PlanResponse, Planner,
    ReasonCode, Section, capability_table,
};
use settings::{
    Language, LanguagePacks, SaveResult, Settings, SettingsErrorCode, SettingsStore, SettingsView,
    language_packs, localized_message,
};

struct AppService {
    settings: Arc<SettingsStore>,
    planner: Arc<Planner>,
    queue: Arc<queue::Queue>,
    engine: Arc<media::MediaEngine>,
    finishing: AtomicBool,
    cleaned: AtomicBool,
    gate: Mutex<()>,
    cleanup_lock: Mutex<()>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    settings: SettingsView,
    language_packs: LanguagePacks,
    capabilities: CapabilityTable,
    running: bool,
    finishing: bool,
}

#[derive(Debug, Clone, Serialize)]
struct DroppedPaths {
    paths: Vec<String>,
}

#[tauri::command]
fn bootstrap(state: State<'_, Arc<AppService>>) -> Result<Bootstrap, PlanIssue> {
    let service = state.inner();
    let packs = language_packs()
        .map_err(|_| PlanIssue::new(ReasonCode::Internal))?
        .clone();
    Ok(Bootstrap {
        settings: service.settings.view(),
        language_packs: packs,
        capabilities: capability_table(),
        running: service.queue.is_running(),
        finishing: service.finishing.load(Ordering::SeqCst),
    })
}

#[tauri::command]
async fn pick_files(
    state: State<'_, Arc<AppService>>,
    section: Section,
    operation: Option<PdfOperation>,
) -> Result<Option<Vec<String>>, PlanIssue> {
    let service = state.inner().clone();
    reject_if_busy(service.as_ref())?;
    if section != Section::Pdf && operation.is_some() {
        return Err(PlanIssue::new(ReasonCode::Args).with_field("operation"));
    }
    let language = service.settings.view().settings.language;
    let (title, label) = file_dialog_texts(language, section, operation);
    let extensions = section
        .inputs()
        .iter()
        .map(|extension| (*extension).to_owned())
        .collect::<Vec<String>>();

    run_blocking(move || {
        let picked = native::pick_files(&title, &label, &extensions)
            .map_err(|error| native_issue(error, ReasonCode::Input))?;
        Ok(picked.map(|paths| {
            paths
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect()
        }))
    })
    .await
}

#[tauri::command]
async fn pick_directory(state: State<'_, Arc<AppService>>) -> Result<Option<String>, PlanIssue> {
    let service = state.inner().clone();
    reject_if_busy(service.as_ref())?;
    let language = service.settings.view().settings.language;
    let title = message_or(
        language,
        &[
            "dialog.pickDirectory",
            "dialog.selectFolder",
            "export.directory",
        ],
        "settings.title",
    );

    run_blocking(move || {
        let picked = native::pick_directory(&title)
            .map_err(|error| native_issue(error, ReasonCode::Output))?;
        Ok(picked.map(|path| path.to_string_lossy().into_owned()))
    })
    .await
}

#[tauri::command]
async fn inspect(
    state: State<'_, Arc<AppService>>,
    section: Section,
    operation: Option<PdfOperation>,
    paths: Vec<String>,
) -> Result<InspectResult, PlanIssue> {
    let service = state.inner().clone();
    run_blocking(move || {
        let _guard = lock_gate(service.as_ref());
        reject_if_busy(service.as_ref())?;
        service.planner.inspect(section, operation, paths)
    })
    .await
}

#[tauri::command]
async fn plan(
    state: State<'_, Arc<AppService>>,
    request: PlanRequest,
) -> Result<PlanResponse, PlanIssue> {
    let service = state.inner().clone();
    run_blocking(move || {
        let _guard = lock_gate(service.as_ref());
        reject_if_busy(service.as_ref())?;
        service.planner.plan(request)
    })
    .await
}

#[tauri::command]
async fn start(
    state: State<'_, Arc<AppService>>,
    request: PlanRequest,
) -> Result<Value, PlanIssue> {
    let service = state.inner().clone();
    run_blocking(move || {
        let _guard = lock_gate(service.as_ref());
        if service.finishing.load(Ordering::SeqCst) {
            return Err(PlanIssue::new(ReasonCode::Args).with_field("finishing"));
        }
        if service.queue.is_running() {
            return Err(PlanIssue::new(ReasonCode::Args).with_field("running"));
        }
        let frozen = service.planner.freeze(request)?;
        let reply = service.queue.start(frozen)?;
        json_value(reply)
    })
    .await
}

#[tauri::command]
fn snapshot(
    state: State<'_, Arc<AppService>>,
    batch_id: Option<u64>,
    revision: Option<u64>,
) -> Result<Value, PlanIssue> {
    let reply = state.queue.snapshot(batch_id, revision);
    json_value(reply)
}

#[tauri::command]
fn cancel(state: State<'_, Arc<AppService>>, batch_id: u64, id: u64) -> Result<(), PlanIssue> {
    state.queue.cancel(batch_id, id).into_command()
}

#[tauri::command]
async fn open_results(
    state: State<'_, Arc<AppService>>,
    batch_id: u64,
    ids: Option<Vec<u64>>,
    id: Option<u64>,
) -> Result<Vec<String>, PlanIssue> {
    let service = state.inner().clone();
    let mut allowed = ids;
    if let Some(single) = id {
        allowed.get_or_insert_with(Vec::new).push(single);
    }

    run_blocking(move || {
        let _guard = lock_gate(service.as_ref());
        if service.queue.is_running() {
            return Err(PlanIssue::new(ReasonCode::Args).with_field("batchId"));
        }
        let reply = service.queue.snapshot(Some(batch_id), None);
        let value = json_value(reply)?;
        let directories = successful_directories(&value, batch_id, allowed)?;
        Ok(open_directories(directories))
    })
    .await
}

#[tauri::command]
async fn save_settings(
    state: State<'_, Arc<AppService>>,
    settings: Option<Settings>,
    recover: Option<bool>,
) -> Result<SaveResult, PlanIssue> {
    let service = state.inner().clone();
    run_blocking(move || {
        let running = service.queue.is_running();
        if recover.unwrap_or(false) {
            if running {
                return Ok(SaveResult {
                    saved: false,
                    error: Some(SettingsErrorCode::RunningOnlyLanguage),
                    view: service.settings.view(),
                });
            }
            let recovery = service.settings.recover_corrupt();
            if !recovery.recovered {
                return Ok(SaveResult {
                    saved: false,
                    error: recovery.error,
                    view: recovery.view,
                });
            }
            if let Some(next) = settings {
                return Ok(service.settings.save(next, running));
            }
            return Ok(SaveResult {
                saved: true,
                error: None,
                view: service.settings.view(),
            });
        }
        match settings {
            Some(next) => Ok(service.settings.save(next, running)),
            None => Ok(service.settings.retry_save()),
        }
    })
    .await
}

#[tauri::command]
fn finish_then_exit(state: State<'_, Arc<AppService>>, app: AppHandle) -> Result<(), PlanIssue> {
    let service = state.inner().clone();
    {
        let _guard = lock_gate(service.as_ref());
        if service.cleaned.load(Ordering::SeqCst) {
            app.exit(0);
            return Ok(());
        }
        if service.finishing.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
    }

    let worker_service = service.clone();
    let exit_app = app.clone();
    let spawned = thread::Builder::new()
        .name("format-forge-exit".to_owned())
        .spawn(move || {
            while worker_service.queue.is_running() {
                thread::sleep(Duration::from_millis(50));
            }
            match cleanup_engine(worker_service.as_ref()) {
                Ok(()) => exit_app.exit(0),
                Err(path) => {
                    worker_service.finishing.store(false, Ordering::SeqCst);
                    notify_cleanup_failure(worker_service.as_ref(), &path);
                }
            }
        });
    if spawned.is_err() {
        service.finishing.store(false, Ordering::SeqCst);
        return Err(PlanIssue::new(ReasonCode::Internal));
    }
    Ok(())
}

fn main() {
    let settings = open_settings();
    let engine = Arc::new(media::MediaEngine::new(
        format_forge::engine::EngineRuntime::new(),
    ));
    let queue = Arc::new(queue::Queue::new(engine.clone()));
    let service = Arc::new(AppService {
        settings: Arc::new(settings),
        planner: Arc::new(Planner::new()),
        queue,
        engine,
        finishing: AtomicBool::new(false),
        cleaned: AtomicBool::new(false),
        gate: Mutex::new(()),
        cleanup_lock: Mutex::new(()),
    });
    let language = service.settings.view().settings.language;

    let app = tauri::Builder::default()
        .manage(service.clone())
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            pick_files,
            pick_directory,
            inspect,
            plan,
            start,
            snapshot,
            cancel,
            open_results,
            save_settings,
            finish_then_exit
        ])
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Enter { .. }) => {
                    let _ = window.emit("files-dragging", true);
                }
                tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Leave) => {
                    let _ = window.emit("files-dragging", false);
                }
                tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
                    let _ = window.emit("files-dragging", false);
                    let payload = DroppedPaths {
                        paths: paths
                            .iter()
                            .map(|path| path.to_string_lossy().into_owned())
                            .collect(),
                    };
                    let _ = window.emit("files-dropped", payload);
                }
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let service = window
                        .app_handle()
                        .state::<Arc<AppService>>()
                        .inner()
                        .clone();
                    if service.queue.is_running() {
                        api.prevent_close();
                        if !service.finishing.load(Ordering::SeqCst) {
                            let _ = window.emit("close-requested", ());
                        }
                        return;
                    }
                    if let Err(path) = cleanup_engine(service.as_ref()) {
                        api.prevent_close();
                        notify_cleanup_failure(service.as_ref(), &path);
                    }
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!());

    let app = match app {
        Ok(app) => app,
        Err(_) => {
            let (caption, message) = startup_failure_text(language);
            let _ = native::show_webview_startup_failure(&caption, &message);
            return;
        }
    };

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { api, .. } => {
            let service = app_handle.state::<Arc<AppService>>().inner().clone();
            if service.queue.is_running() {
                api.prevent_exit();
                if !service.finishing.load(Ordering::SeqCst) {
                    if let Some(window) = app_handle.get_webview_window("main") {
                        let _ = window.emit("close-requested", ());
                    }
                }
                return;
            }
            if let Err(path) = cleanup_engine(service.as_ref()) {
                api.prevent_exit();
                notify_cleanup_failure(service.as_ref(), &path);
            }
        }
        RunEvent::Exit => {
            let service = app_handle.state::<Arc<AppService>>().inner().clone();
            if !service.queue.is_running() {
                let _ = cleanup_engine(service.as_ref());
            }
        }
        _ => {}
    });
}

fn open_settings() -> SettingsStore {
    match SettingsStore::load_default() {
        Ok(store) => store,
        Err(_) => {
            let fallback = std::env::temp_dir()
                .join("format-forge")
                .join("settings.json");
            SettingsStore::load_at(fallback)
        }
    }
}

fn startup_failure_text(language: Language) -> (String, String) {
    let caption = localized_message(language, "app.webviewTitle")
        .unwrap_or("format-forge")
        .to_owned();
    let message = localized_message(language, "app.webview")
        .unwrap_or("format-forge")
        .to_owned();
    (caption, message)
}

async fn run_blocking<T, F>(work: F) -> Result<T, PlanIssue>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, PlanIssue> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| PlanIssue::new(ReasonCode::Internal))?
}

fn json_value<T: Serialize>(value: T) -> Result<Value, PlanIssue> {
    serde_json::to_value(value).map_err(|_| PlanIssue::new(ReasonCode::Internal))
}

fn reject_if_busy(service: &AppService) -> Result<(), PlanIssue> {
    if service.queue.is_running() || service.finishing.load(Ordering::SeqCst) {
        Err(PlanIssue::new(ReasonCode::Args).with_field("running"))
    } else {
        Ok(())
    }
}

fn lock_gate(service: &AppService) -> MutexGuard<'_, ()> {
    service
        .gate
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_cleanup(service: &AppService) -> MutexGuard<'_, ()> {
    service
        .cleanup_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn home_key(section: Section) -> &'static str {
    match section {
        Section::Image => "home.image",
        Section::Audio => "home.audio",
        Section::Video => "home.video",
        Section::Pdf => "home.pdf",
    }
}

fn message_or(language: Language, keys: &[&str], fallback_key: &str) -> String {
    keys.iter()
        .find_map(|key| localized_message(language, *key))
        .or_else(|| localized_message(language, fallback_key))
        .unwrap_or("format-forge")
        .to_owned()
}

fn file_dialog_texts(
    language: Language,
    section: Section,
    operation: Option<PdfOperation>,
) -> (String, String) {
    let section_code = section.code();
    let section_title_key = format!("dialog.pickFiles.{}", section_code);
    let operation_title_key = operation
        .map(|operation| format!("dialog.pickFiles.{}.{}", section_code, operation.code()));
    let mut title_keys = Vec::new();
    if let Some(key) = operation_title_key.as_deref() {
        title_keys.push(key);
    }
    title_keys.push(section_title_key.as_str());
    title_keys.push("dialog.pickFiles");
    let title = message_or(language, &title_keys, "file.add");

    let filter_key = format!("dialog.filter.{}", section_code);
    let filter_keys = [filter_key.as_str(), "dialog.filter", home_key(section)];
    let label = message_or(language, &filter_keys, home_key(section));
    (title, label)
}

fn native_issue(error: native::NativeError, fallback: ReasonCode) -> PlanIssue {
    use native::NativeError;
    match error {
        NativeError::InvalidInput
        | NativeError::InvalidPath
        | NativeError::NonUnicode
        | NativeError::EmbeddedNul => PlanIssue::new(ReasonCode::Path),
        NativeError::RemoteDrive
        | NativeError::DriveUnavailable
        | NativeError::NotRealDirectory => PlanIssue::new(fallback),
        NativeError::ShellExecute(_) | NativeError::Io(_) => PlanIssue::new(ReasonCode::Io),
        NativeError::MessageBox | NativeError::Unsupported => PlanIssue::new(ReasonCode::Internal),
    }
}

fn successful_directories(
    value: &Value,
    batch_id: u64,
    allowed: Option<Vec<u64>>,
) -> Result<Vec<String>, PlanIssue> {
    if let Some(found) = find_batch_id(value) {
        if found != batch_id {
            return Err(PlanIssue::new(ReasonCode::Args).with_field("batchId"));
        }
    }
    let allowed = match allowed {
        Some(ids) => {
            let set: BTreeSet<u64> = ids.into_iter().collect();
            if set.is_empty() {
                return Err(PlanIssue::new(ReasonCode::Args).with_field("ids"));
            }
            Some(set)
        }
        None => None,
    };

    let mut items = Vec::new();
    collect_task_items(value, &mut items);
    let mut used = BTreeSet::new();
    let mut directories = Vec::new();

    for item in items {
        if !is_success_item(item) {
            continue;
        }
        let item_id = item.get("id").and_then(value_u64);
        if let Some(set) = &allowed {
            let Some(id) = item_id else {
                continue;
            };
            if !set.contains(&id) {
                continue;
            }
            used.insert(id);
        }
        let output = item_output(item).ok_or_else(|| PlanIssue::new(ReasonCode::Internal))?;
        directories.push(output_directory(&output));
    }

    if let Some(set) = &allowed {
        if &used != set {
            return Err(PlanIssue::new(ReasonCode::Args).with_field("ids"));
        }
    }
    Ok(directories)
}

fn find_batch_id(value: &Value) -> Option<u64> {
    match value {
        Value::Object(map) => {
            if let Some(found) = map
                .get("batchId")
                .or_else(|| map.get("batch_id"))
                .and_then(value_u64)
            {
                return Some(found);
            }
            map.values().find_map(find_batch_id)
        }
        Value::Array(items) => items.iter().find_map(find_batch_id),
        _ => None,
    }
}

fn value_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse::<u64>().ok(),
        _ => None,
    }
}

fn collect_task_items<'a>(value: &'a Value, output: &mut Vec<&'a Value>) {
    if let Some(items) = value.as_array() {
        if items
            .iter()
            .any(|item| item.get("id").is_some() && item.get("state").is_some())
        {
            output.extend(items.iter());
            return;
        }
        for item in items {
            collect_task_items(item, output);
        }
        return;
    }
    if let Some(map) = value.as_object() {
        if map.get("id").is_some() && map.get("state").is_some() {
            output.push(value);
            return;
        }
        for item in map.values() {
            collect_task_items(item, output);
        }
    }
}

fn is_success_item(item: &Value) -> bool {
    item.get("state")
        .and_then(Value::as_str)
        .is_some_and(|state| state.eq_ignore_ascii_case("success"))
}

fn item_output(item: &Value) -> Option<String> {
    let value = item.get("output")?;
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Object(map) => ["path", "directory", "dir", "value"]
            .iter()
            .find_map(|key| map.get(*key).and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        _ => item
            .get("outputPath")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
    }
}

fn output_directory(output: &str) -> String {
    let path = Path::new(output);
    if path.is_dir() {
        return output.to_owned();
    }
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_string_lossy().into_owned(),
        _ => output.to_owned(),
    }
}

fn open_directories(directories: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut failures = Vec::new();
    for raw in directories {
        let canonical = match checked_directory(&raw) {
            Ok(value) => value,
            Err(value) => {
                failures.push(value);
                continue;
            }
        };
        if !seen.insert(dedupe_key(&canonical)) {
            continue;
        }
        if native::open_directory(Path::new(&canonical)).is_err() {
            failures.push(canonical);
        }
    }
    failures
}

fn checked_directory(raw: &str) -> Result<String, String> {
    let path = Path::new(raw);
    native::validate_local_directory(path).map_err(|_| raw.to_owned())?;
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                current.push(component.as_os_str());
            }
            Component::Normal(_) => {
                current.push(component.as_os_str());
                let metadata = fs::symlink_metadata(&current).map_err(|_| raw.to_owned())?;
                if !metadata.is_dir() || metadata_is_reparse(&metadata) {
                    return Err(raw.to_owned());
                }
            }
            _ => return Err(raw.to_owned()),
        }
    }
    let canonical = fs::canonicalize(&current).map_err(|_| raw.to_owned())?;
    let cleaned = clean_canonical(&canonical).ok_or_else(|| raw.to_owned())?;
    native::validate_local_directory(Path::new(&cleaned)).map_err(|_| raw.to_owned())?;
    Ok(cleaned)
}

fn clean_canonical(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            return Some(rest.to_owned());
        }
    }
    Some(text.to_owned())
}

fn dedupe_key(path: &str) -> String {
    let mut output = String::with_capacity(path.len());
    for character in path.chars() {
        match character {
            '/' => output.push('\\'),
            value if value.is_ascii_uppercase() => {
                output.push(value.to_ascii_lowercase());
            }
            value => output.push(value),
        }
    }
    while output.len() > 3 && output.ends_with('\\') {
        output.pop();
    }
    output
}

#[cfg(windows)]
fn metadata_is_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_type().is_symlink()
        || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn metadata_is_reparse(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn cleanup_engine(service: &AppService) -> Result<(), String> {
    let _guard = lock_cleanup(service);
    if service.cleaned.load(Ordering::SeqCst) {
        return Ok(());
    }
    let mut last = String::new();
    for attempt in 0..3 {
        match service.engine.shutdown().into_cleanup() {
            Ok(()) => {
                service.cleaned.store(true, Ordering::SeqCst);
                return Ok(());
            }
            Err(path) => {
                last = path;
                if attempt < 2 {
                    thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }
    Err(last)
}

fn notify_cleanup_failure(service: &AppService, path: &str) {
    let language = service.settings.view().settings.language;
    if let Some(template) = localized_message(language, "status.cleanupFailed") {
        let message = template.replace("{path}", path);
        let _ = native::message_box_error("format-forge", &message);
    }
}

trait CancelOutcome {
    fn into_command(self) -> Result<(), PlanIssue>;
}

impl CancelOutcome for () {
    fn into_command(self) -> Result<(), PlanIssue> {
        Ok(())
    }
}

impl CancelOutcome for bool {
    fn into_command(self) -> Result<(), PlanIssue> {
        Ok(())
    }
}

impl<T> CancelOutcome for Result<T, PlanIssue> {
    fn into_command(self) -> Result<(), PlanIssue> {
        self.map(|_| ())
    }
}

impl CancelOutcome for queue::CancelOutcome {
    fn into_command(self) -> Result<(), PlanIssue> {
        match self {
            queue::CancelOutcome::Accepted
            | queue::CancelOutcome::AlreadyCancelling
            | queue::CancelOutcome::AlreadyCancelled
            | queue::CancelOutcome::EnteredSave
            | queue::CancelOutcome::Finished => Ok(()),
            queue::CancelOutcome::NotCancellable => {
                Err(PlanIssue::new(ReasonCode::Args).with_field("state"))
            }
            queue::CancelOutcome::InvalidBatch => {
                Err(PlanIssue::new(ReasonCode::Args).with_field("batch"))
            }
            queue::CancelOutcome::ItemNotFound => {
                Err(PlanIssue::new(ReasonCode::Args).with_field("id"))
            }
        }
    }
}

trait CleanupOutcome {
    fn into_cleanup(self) -> Result<(), String>;
}

fn path_text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

impl CleanupOutcome for () {
    fn into_cleanup(self) -> Result<(), String> {
        Ok(())
    }
}

impl CleanupOutcome for bool {
    fn into_cleanup(self) -> Result<(), String> {
        if self { Ok(()) } else { Err(String::new()) }
    }
}

impl CleanupOutcome for PathBuf {
    fn into_cleanup(self) -> Result<(), String> {
        Err(path_text(self))
    }
}

impl CleanupOutcome for Option<PathBuf> {
    fn into_cleanup(self) -> Result<(), String> {
        match self {
            Some(path) => Err(path_text(path)),
            None => Ok(()),
        }
    }
}

impl CleanupOutcome for Option<String> {
    fn into_cleanup(self) -> Result<(), String> {
        match self {
            Some(path) if Path::new(&path).is_absolute() => Err(path),
            _ => Ok(()),
        }
    }
}

impl CleanupOutcome for Result<(), PathBuf> {
    fn into_cleanup(self) -> Result<(), String> {
        self.map_err(path_text)
    }
}

impl CleanupOutcome for Result<bool, PathBuf> {
    fn into_cleanup(self) -> Result<(), String> {
        match self {
            Ok(true) => Ok(()),
            Ok(false) => Err(String::new()),
            Err(path) => Err(path_text(path)),
        }
    }
}

impl CleanupOutcome for Result<Option<PathBuf>, PathBuf> {
    fn into_cleanup(self) -> Result<(), String> {
        match self {
            Ok(Some(path)) => Err(path_text(path)),
            Ok(None) => Ok(()),
            Err(path) => Err(path_text(path)),
        }
    }
}

impl CleanupOutcome for Result<(), String> {
    fn into_cleanup(self) -> Result<(), String> {
        match self {
            Ok(()) => Ok(()),
            Err(path) if Path::new(&path).is_absolute() => Err(path),
            Err(_) => Err(String::new()),
        }
    }
}

impl CleanupOutcome for Result<(), std::io::Error> {
    fn into_cleanup(self) -> Result<(), String> {
        match self {
            Ok(()) => Ok(()),
            Err(_) => Err(String::new()),
        }
    }
}

impl CleanupOutcome for Result<(), ()> {
    fn into_cleanup(self) -> Result<(), String> {
        match self {
            Ok(()) => Ok(()),
            Err(()) => Err(String::new()),
        }
    }
}
