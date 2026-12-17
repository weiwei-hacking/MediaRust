#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, RichText, Rounding, Stroke,
    TextureHandle, Vec2,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
enum ThemeMode {
    Dark,
    Light,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum IconKind {
    Gear,
    Sun,
    Moon,
    Monitor,
    Folder,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DownloadKind {
    Audio,
    Video,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct LocaleFile {
    native_name: String,
    english_name: String,
    strings: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
struct LoadedLocale {
    code: String,
    native_name: String,
    english_name: String,
    strings: BTreeMap<String, String>,
}

impl LoadedLocale {
    fn display_label(&self) -> String {
        if self.native_name == self.english_name {
            self.native_name.clone()
        } else {
            format!("{} ({})", self.native_name, self.english_name)
        }
    }

    fn get<'a>(&self, key: &str, fallback: &'a str) -> String {
        self.strings
            .get(key)
            .cloned()
            .unwrap_or_else(|| fallback.to_string())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
struct AppSettings {
    theme: ThemeMode,
    locale: String,
    download_dir: String,
}

const LOCALE_SYSTEM: &str = "system";

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            locale: LOCALE_SYSTEM.to_string(),
            download_dir: default_downloads_dir_string(),
        }
    }
}

#[derive(Deserialize, Debug)]
struct GitHubContentEntry {
    name: String,
    #[serde(rename = "type")]
    entry_type: String,
    download_url: Option<String>,
}

enum WorkerMsg {
    DownloadOutput { text: String, is_cr: bool },
    DownloadCompleted(Result<(), String>),
    DoneDialogClosed,
    LocalesSynced,
    FontsReady,
}

struct AppState {
    settings: AppSettings,
    saved_snapshot: AppSettings,
    system_is_light: bool,
    system_locale: String,
    is_settings_open: bool,
    is_lang_dropdown_open: bool,
    locales: Vec<LoadedLocale>,
    url_input: String,
    is_log_mode: bool,
    is_download_running: bool,
    is_download_failed: bool,
    waiting_for_done_dialog: bool,
    copied_notice_until: f64,
    active_download_kind: Option<DownloadKind>,
    download_logs: Vec<String>,
    last_line_is_cr: bool,
    download_progress: f32,
    is_post_processing: bool,
    post_stage_label: String,
    download_child: Option<Child>,
    updater_child: Arc<Mutex<Option<Child>>>,
    download_started_at: Option<SystemTime>,
    completed_file_path: Option<String>,
    done_dialog_hwnd: Arc<AtomicIsize>,
    ui_icons: HashMap<IconKind, TextureHandle>,
    log_view_progress: f32,
    rx: Option<Receiver<WorkerMsg>>,
    tx: Option<Sender<WorkerMsg>>,
    bg_rx: Option<Receiver<WorkerMsg>>,
}

fn make_hidden_command<S: AsRef<OsStr>>(program: S) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn app_data_root_dir() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local_app_data).join("MediaRust");
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("MediaRust")
}

fn locales_dir() -> PathBuf {
    app_data_root_dir().join("Locales")
}

fn fonts_cache_dir() -> PathBuf {
    app_data_root_dir().join("Fonts")
}

fn settings_file_path() -> PathBuf {
    app_data_root_dir().join("Settings.json")
}

fn default_downloads_dir_string() -> String {
    if let Ok(profile) = env::var("USERPROFILE") {
        let p = PathBuf::from(profile).join("Downloads");
        if !p.as_os_str().is_empty() {
            return p.to_string_lossy().to_string();
        }
    }
    env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .to_string_lossy()
        .to_string()
}

fn build_default_en_us_locale() -> LocaleFile {
    let mut s = BTreeMap::new();
    s.insert("settings".into(), "Settings".into());
    s.insert("settings_title".into(), "Application Settings".into());
    s.insert("theme_label".into(), "Theme".into());
    s.insert("theme_dark".into(), "Dark".into());
    s.insert("theme_light".into(), "Light".into());
    s.insert("theme_system".into(), "System".into());
    s.insert("language_label".into(), "Language".into());
    s.insert("language_system".into(), "System".into());
    s.insert("open_folder".into(), "Open Folder".into());
    s.insert("download_dir_label".into(), "Download Folder".into());
    s.insert("browse".into(), "Browse...".into());
    s.insert("save".into(), "Save".into());
    s.insert("cancel".into(), "Cancel".into());
    s.insert("url_placeholder".into(), "Paste video URL...".into());
    s.insert("video".into(), "Video".into());
    s.insert("audio".into(), "Audio".into());
    s.insert("copy".into(), "Copy".into());
    s.insert("copied".into(), "Copied".into());
    s.insert("waiting_output".into(), "Waiting for yt-dlp output...".into());
    s.insert("merging_mp4".into(), "Merging to MP4...".into());
    s.insert("converting_mp3".into(), "Converting to MP3...".into());
    s.insert("embedding_meta".into(), "Embedding thumbnail & metadata...".into());
    s.insert("processing".into(), "Processing...".into());
    s.insert("download_failed".into(), "Download Failed".into());
    s.insert(
        "done_log_hint".into(),
        "[Done] Completed. Close the notification dialog to return.".into(),
    );
    s.insert("done_title".into(), "Download Complete".into());
    s.insert("done_audio_default".into(), "Audio download complete".into());
    s.insert("done_video_default".into(), "Video download complete".into());
    s.insert(
        "waiting_close_dialog".into(),
        "100.0% (Close notification dialog)".into(),
    );
    s.insert("done_btn".into(), "Done".into());
    s.insert("open_file_location".into(), "Open File Location".into());
    s.insert("ok".into(), "OK".into());

    LocaleFile {
        native_name: "English".into(),
        english_name: "English".into(),
        strings: s,
    }
}

fn sync_locale_defaults(
    path: &PathBuf,
    mut parsed: LocaleFile,
    fallback_defaults: &LocaleFile,
) -> LocaleFile {
    let mut updated = false;
    for (k, v) in &fallback_defaults.strings {
        if !parsed.strings.contains_key(k) {
            parsed.strings.insert(k.clone(), v.clone());
            updated = true;
        }
    }
    if updated {
        if let Ok(json) = serde_json::to_string_pretty(&parsed) {
            let _ = fs::write(path, json);
        }
    }
    parsed
}

fn ensure_en_locale_and_load() -> Vec<LoadedLocale> {
    let dir = locales_dir();
    let _ = fs::create_dir_all(&dir);

    let default_en = build_default_en_us_locale();
    let en_path = dir.join("en-US.json");
    if !en_path.exists() {
        if let Ok(json) = serde_json::to_string_pretty(&default_en) {
            let _ = fs::write(&en_path, json);
        }
    }

    let mut loaded = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("json"))
                    .unwrap_or(false)
            {
                if let Ok(content) = fs::read_to_string(&path) {
                    if let Ok(parsed) = serde_json::from_str::<LocaleFile>(&content) {
                        let code = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("unknown")
                            .to_string();
                        let synced = sync_locale_defaults(&path, parsed, &default_en);
                        loaded.push(LoadedLocale {
                            code,
                            native_name: synced.native_name,
                            english_name: synced.english_name,
                            strings: synced.strings,
                        });
                    }
                }
            }
        }
    }

    if loaded.is_empty() {
        loaded.push(LoadedLocale {
            code: "en-US".into(),
            native_name: default_en.native_name,
            english_name: default_en.english_name,
            strings: default_en.strings,
        });
    }

    loaded.sort_by(|a, b| a.code.cmp(&b.code));
    loaded
}

fn spawn_github_locales_sync(tx: Sender<WorkerMsg>) {
    thread::spawn(move || {
        let api_url = "https://api.github.com/repos/weiwei-hacking/MediaRust/contents/Locales";
        let Ok(resp) = ureq::get(api_url)
            .set("User-Agent", "MediaRust-App")
            .timeout(std::time::Duration::from_secs(5))
            .call()
        else {
            return;
        };

        let mut body = String::new();
        if resp.into_reader().read_to_string(&mut body).is_err() {
            return;
        }

        let Ok(entries) = serde_json::from_str::<Vec<GitHubContentEntry>>(&body) else {
            return;
        };

        let target_dir = locales_dir();
        let _ = fs::create_dir_all(&target_dir);
        let mut downloaded_any = false;

        for item in entries {
            if item.entry_type != "file" || !item.name.to_ascii_lowercase().ends_with(".json") {
                continue;
            }
            let raw_url = item.download_url.unwrap_or_else(|| {
                format!(
                    "https://raw.githubusercontent.com/weiwei-hacking/MediaRust/main/Locales/{}",
                    item.name
                )
            });

            if let Ok(file_resp) = ureq::get(&raw_url)
                .set("User-Agent", "MediaRust-App")
                .timeout(std::time::Duration::from_secs(5))
                .call()
            {
                let mut json_text = String::new();
                if file_resp.into_reader().read_to_string(&mut json_text).is_ok() {
                    if serde_json::from_str::<LocaleFile>(&json_text).is_ok() {
                        let out_path = target_dir.join(&item.name);
                        if fs::write(&out_path, json_text).is_ok() {
                            downloaded_any = true;
                        }
                    }
                }
            }
        }

        if downloaded_any {
            let _ = tx.send(WorkerMsg::LocalesSynced);
        }
    });
}

/// 線上字型來源（Google Fonts / Noto 字型鏡像）：
/// 包含韓文（Noto Sans KR）、日文（Noto Sans JP）、繁中/簡中（Noto Sans TC / SC）與阿拉伯文（Noto Sans Arabic）
fn online_font_sources() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "NotoSansKR-Regular.ttf",
            "https://github.com/google/fonts/raw/main/ofl/notosanskr/NotoSansKR%5Bwght%5D.ttf",
        ),
        (
            "NotoSansJP-Regular.ttf",
            "https://github.com/google/fonts/raw/main/ofl/notosansjp/NotoSansJP%5Bwght%5D.ttf",
        ),
        (
            "NotoSansTC-Regular.ttf",
            "https://github.com/google/fonts/raw/main/ofl/notosanstc/NotoSansTC%5Bwght%5D.ttf",
        ),
        (
            "NotoSansArabic-Regular.ttf",
            "https://github.com/google/fonts/raw/main/ofl/notosansarabic/NotoSansArabic%5Bwght%5D.ttf",
        ),
    ]
}

fn apply_loaded_fonts_to_context(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut prop_priority: Vec<String> = Vec::new();
    let mut mono_priority: Vec<String> = Vec::new();

    // 1. 優先載入具備一定粗度（Semibold / Medium / Bold）的系統字型，
    //    置於 egui 預設的 Ubuntu-Light 之前，避免中英文字重不一或反鋸齒發糊
    let proportional_candidates = [
        r"C:\Windows\Fonts\seguisb.ttf",   // Segoe UI Semibold（拉丁字母清晰粗細適中）
        r"C:\Windows\Fonts\msjhbd.ttc",    // 微軟正黑體 粗體（繁體中文）
        r"C:\Windows\Fonts\msyhbd.ttc",    // 微軟雅黑 粗體（簡體中文）
        r"C:\Windows\Fonts\YuGothB.ttc",   // Yu Gothic Bold（日文）
        r"C:\Windows\Fonts\meiryob.ttc",   // Meiryo Bold（日文備援）
        r"C:\Windows\Fonts\malgunbd.ttf",  // Malgun Gothic Bold（韓文）
        r"C:\Windows\Fonts\arialbd.ttf",   // Arial Bold（多語系備援）
        r"C:\Windows\Fonts\tahomabd.ttf",  // Tahoma Bold（阿拉伯文等備援）
        r"C:\Windows\Fonts\msjh.ttc",
        r"C:\Windows\Fonts\malgun.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    ];

    for (idx, path) in proportional_candidates.iter().enumerate() {
        if let Ok(bytes) = fs::read(path) {
            if !bytes.is_empty() {
                let name = format!("ui_bold_font_{idx}");
                fonts
                    .font_data
                    .insert(name.clone(), FontData::from_owned(bytes));
                prop_priority.push(name);
            }
        }
    }

    // 2. 等寬日誌區字型（Consolas Bold / Cascadia Mono 優先，再接續粗體 CJK）
    let mono_candidates = [
        r"C:\Windows\Fonts\consolab.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ];
    for (idx, path) in mono_candidates.iter().enumerate() {
        if let Ok(bytes) = fs::read(path) {
            if !bytes.is_empty() {
                let name = format!("mono_bold_font_{idx}");
                fonts
                    .font_data
                    .insert(name.clone(), FontData::from_owned(bytes));
                mono_priority.push(name);
            }
        }
    }
    mono_priority.extend(prop_priority.iter().cloned());

    // 3. 線上快取字型作為後備（補齊本機可能缺少的罕見語系字元）
    let mut online_fallbacks: Vec<String> = Vec::new();
    let cache_dir = fonts_cache_dir();
    if let Ok(entries) = fs::read_dir(&cache_dir) {
        for (idx, entry) in entries.flatten().enumerate() {
            let path = entry.path();
            if path.is_file() {
                if let Ok(bytes) = fs::read(&path) {
                    if !bytes.is_empty() {
                        let name = format!("online_font_{idx}");
                        fonts
                            .font_data
                            .insert(name.clone(), FontData::from_owned(bytes));
                        online_fallbacks.push(name);
                    }
                }
            }
        }
    }

    if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
        let existing = std::mem::take(fam);
        fam.extend(prop_priority);
        fam.extend(online_fallbacks.iter().cloned());
        fam.extend(existing);
    }

    if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
        let existing = std::mem::take(fam);
        fam.extend(mono_priority);
        fam.extend(online_fallbacks);
        fam.extend(existing);
    }

    ctx.set_fonts(fonts);
}

fn spawn_online_fonts_sync(tx: Sender<WorkerMsg>) {
    thread::spawn(move || {
        let dir = fonts_cache_dir();
        let _ = fs::create_dir_all(&dir);
        let mut downloaded_any = false;

        for (file_name, url) in online_font_sources() {
            let out_path = dir.join(file_name);
            if out_path.exists() {
                if let Ok(meta) = fs::metadata(&out_path) {
                    if meta.len() > 10_000 {
                        continue;
                    }
                }
            }

            if let Ok(resp) = ureq::get(url)
                .set("User-Agent", "MediaRust-App")
                .timeout(std::time::Duration::from_secs(8))
                .call()
            {
                let mut bytes = Vec::new();
                if resp.into_reader().read_to_end(&mut bytes).is_ok() && bytes.len() > 10_000 {
                    if fs::write(&out_path, bytes).is_ok() {
                        downloaded_any = true;
                    }
                }
            }
        }

        if downloaded_any {
            let _ = tx.send(WorkerMsg::FontsReady);
        }
    });
}

fn spawn_yt_dlp_silent_update(updater_slot: Arc<Mutex<Option<Child>>>) {
    thread::spawn(move || {
        let Ok(child) = make_hidden_command("yt-dlp")
            .arg("-U")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };

        if let Ok(mut guard) = updater_slot.lock() {
            *guard = Some(child);
        }

        // 等待背景更新結束（若主執行緒要開始下載會先主動終止它）
        loop {
            let done = match updater_slot.lock() {
                Ok(mut guard) => match guard.as_mut() {
                    Some(c) => match c.try_wait() {
                        Ok(Some(_)) | Err(_) => {
                            *guard = None;
                            true
                        }
                        Ok(None) => false,
                    },
                    None => true,
                },
                Err(_) => true,
            };
            if done {
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }
    });
}

fn stop_updater_if_running(updater_slot: &Arc<Mutex<Option<Child>>>) {
    if let Ok(mut guard) = updater_slot.lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn open_folder_in_explorer(dir_path: &PathBuf) {
    let _ = fs::create_dir_all(dir_path);
    #[cfg(windows)]
    {
        let _ = make_hidden_command("explorer.exe").arg(dir_path).spawn();
    }
}

fn open_file_location_and_select(path: &str) {
    #[cfg(windows)]
    {
        let normalized = path.replace('/', "\\");
        let p = PathBuf::from(&normalized);
        if p.is_file() {
            let _ = make_hidden_command("explorer.exe")
                .raw_arg(format!("/select,\"{}\"", normalized))
                .spawn();
        } else if p.is_dir() {
            let _ = make_hidden_command("explorer.exe").arg(&normalized).spawn();
        } else if let Some(parent) = p.parent() {
            let _ = make_hidden_command("explorer.exe").arg(parent).spawn();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

fn load_or_create_settings(locales: &[LoadedLocale]) -> AppSettings {
    let root = app_data_root_dir();
    let _ = fs::create_dir_all(&root);
    let path = settings_file_path();

    let mut settings = if path.exists() {
        fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
            .unwrap_or_default()
    } else {
        let def = AppSettings::default();
        save_settings_to_disk(&def);
        def
    };

    if settings.download_dir.trim().is_empty() {
        settings.download_dir = default_downloads_dir_string();
    }

    if !settings.locale.eq_ignore_ascii_case(LOCALE_SYSTEM)
        && !locales.iter().any(|l| l.code == settings.locale)
    {
        settings.locale = LOCALE_SYSTEM.to_string();
    }

    settings
}

fn save_settings_to_disk(settings: &AppSettings) {
    let root = app_data_root_dir();
    let _ = fs::create_dir_all(&root);
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(settings_file_path(), json);
    }
}

#[cfg(windows)]
fn query_system_is_light_once() -> bool {
    let out = make_hidden_command("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .output();

    if let Ok(res) = out {
        if res.status.success() {
            let text = String::from_utf8_lossy(&res.stdout);
            if let Some(line) = text.lines().find(|l| l.contains("AppsUseLightTheme")) {
                if let Some(val_part) = line.split_whitespace().last() {
                    let trimmed = val_part.trim_start_matches("0x").trim_start_matches("0X");
                    if let Ok(v) = u32::from_str_radix(trimmed, 16) {
                        return v != 0;
                    }
                }
            }
        }
    }
    false
}

#[cfg(not(windows))]
fn query_system_is_light_once() -> bool {
    false
}

#[cfg(windows)]
fn query_system_locale_once() -> String {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
    }

    let mut buf = [0u16; 85];
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len > 1 {
        let s = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
        if !s.trim().is_empty() {
            return s;
        }
    }
    "en-US".to_string()
}

#[cfg(not(windows))]
fn query_system_locale_once() -> String {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = env::var(var) {
            let trimmed = val.split('.').next().unwrap_or("").trim();
            if !trimmed.is_empty() && trimmed != "C" && trimmed != "POSIX" {
                return trimmed.replace('_', "-");
            }
        }
    }
    "en-US".to_string()
}

fn normalize_locale_code(code: &str) -> String {
    code.trim().replace('_', "-").to_ascii_lowercase()
}

fn resolve_locale_index(locales: &[LoadedLocale], setting: &str, system_locale: &str) -> usize {
    let fallback_en = || {
        locales
            .iter()
            .position(|l| normalize_locale_code(&l.code) == "en-us")
            .or_else(|| {
                locales
                    .iter()
                    .position(|l| normalize_locale_code(&l.code).starts_with("en"))
            })
            .unwrap_or(0)
    };

    if !setting.eq_ignore_ascii_case(LOCALE_SYSTEM) {
        let target = normalize_locale_code(setting);
        if let Some(idx) = locales
            .iter()
            .position(|l| normalize_locale_code(&l.code) == target)
        {
            return idx;
        }
        return fallback_en();
    }

    let sys_norm = normalize_locale_code(system_locale);
    if sys_norm.is_empty() {
        return fallback_en();
    }

    // 1. 完全比對（忽略大小寫與 _ / - 差異，例如 zh-TW 與 zh_TW）
    if let Some(idx) = locales
        .iter()
        .position(|l| normalize_locale_code(&l.code) == sys_norm)
    {
        return idx;
    }

    // 2. 處理繁體 / 簡體中文常見變體（如 zh-hant-tw / zh-hans-cn）
    if sys_norm.starts_with("zh") {
        let preferred: &[&str] = if sys_norm.contains("hant")
            || sys_norm.contains("tw")
            || sys_norm.contains("hk")
            || sys_norm.contains("mo")
        {
            &["zh-tw", "zh-hk", "zh-hant"]
        } else if sys_norm.contains("hans")
            || sys_norm.contains("cn")
            || sys_norm.contains("sg")
        {
            &["zh-cn", "zh-sg", "zh-hans"]
        } else {
            &[]
        };
        for cand in preferred {
            if let Some(idx) = locales
                .iter()
                .position(|l| normalize_locale_code(&l.code) == *cand)
            {
                return idx;
            }
        }
    }

    // 3. 主語系比對（例如 ja-jp 對應 ja，或 en-gb 對應 en-us）
    let sys_lang = sys_norm.split('-').next().unwrap_or("");
    if !sys_lang.is_empty() {
        if let Some(idx) = locales.iter().position(|l| {
            let c = normalize_locale_code(&l.code);
            c == sys_lang || c.split('-').next() == Some(sys_lang)
        }) {
            return idx;
        }
    }

    // 4. 都找不到時回退預設 English
    fallback_en()
}

fn is_dark_theme(mode: ThemeMode, system_is_light: bool) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => !system_is_light,
    }
}

#[cfg(windows)]
fn pick_folder_dialog(initial_path: &str) -> Option<String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    #[repr(C)]
    struct GUID {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct ComString(*mut u16);

    const CLSCTX_INPROC_SERVER: u32 = 1;
    const FOS_PICKFOLDERS: u32 = 0x0000_0020;
    const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
    const SIGDN_FILESYSTEMPATH: u32 = 0x8005_8000;

    const CLSID_FILE_OPEN_DIALOG: GUID = GUID {
        data1: 0xDC1C_5A9C,
        data2: 0xE88A,
        data3: 0x4dde,
        data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
    };

    const IID_I_FILE_OPEN_DIALOG: GUID = GUID {
        data1: 0xd57c_7288,
        data2: 0xd4ad,
        data3: 0x4768,
        data4: [0xbe, 0x02, 0x9d, 0x96, 0x95, 0x32, 0xd9, 0x60],
    };

    #[repr(C)]
    struct IFileOpenDialogVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        show: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
        set_file_types: usize,
        set_file_type_index: usize,
        get_file_type_index: usize,
        advise: usize,
        unadvise: usize,
        set_options: unsafe extern "system" fn(*mut c_void, u32) -> i32,
        get_options: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
        set_default_folder: usize,
        set_folder: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
        get_folder: usize,
        get_current_selection: usize,
        set_file_name: usize,
        get_file_name: usize,
        set_title: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        set_ok_button_label: usize,
        set_file_name_label: usize,
        get_result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    struct IShellItemVtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        bind_to_handler: usize,
        get_parent: usize,
        get_display_name: unsafe extern "system" fn(*mut c_void, u32, *mut ComString) -> i32,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoCreateInstance(
            rclsid: *const GUID,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const GUID,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut c_void);
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHCreateItemFromParsingName(
            psz_path: *const u16,
            pbc: *mut c_void,
            riid: *const GUID,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    const IID_I_SHELL_ITEM: GUID = GUID {
        data1: 0x4382_6d1e,
        data2: 0xe718,
        data3: 0x42ee,
        data4: [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
    };

    unsafe {
        let _ = CoInitializeEx(ptr::null_mut(), 0x2);
        let mut dialog_ptr: *mut c_void = ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_I_FILE_OPEN_DIALOG,
            &mut dialog_ptr,
        );
        if hr < 0 || dialog_ptr.is_null() {
            return None;
        }

        let vtbl = *(dialog_ptr as *const *const IFileOpenDialogVtbl);
        let mut opts: u32 = 0;
        let _ = ((*vtbl).get_options)(dialog_ptr, &mut opts);
        let _ = ((*vtbl).set_options)(dialog_ptr, opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);

        let title_w: Vec<u16> = OsStr::new("Select Download Folder")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let _ = ((*vtbl).set_title)(dialog_ptr, title_w.as_ptr());

        if !initial_path.trim().is_empty() {
            let path_w: Vec<u16> = OsStr::new(initial_path.trim())
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut folder_item: *mut c_void = ptr::null_mut();
            if SHCreateItemFromParsingName(
                path_w.as_ptr(),
                ptr::null_mut(),
                &IID_I_SHELL_ITEM,
                &mut folder_item,
            ) >= 0
                && !folder_item.is_null()
            {
                let _ = ((*vtbl).set_folder)(dialog_ptr, folder_item);
                let item_vtbl = *(folder_item as *const *const IShellItemVtbl);
                let _ = ((*item_vtbl).release)(folder_item);
            }
        }

        let show_hr = ((*vtbl).show)(dialog_ptr, ptr::null_mut());
        let mut picked: Option<String> = None;

        if show_hr >= 0 {
            let mut shell_item: *mut c_void = ptr::null_mut();
            if ((*vtbl).get_result)(dialog_ptr, &mut shell_item) >= 0 && !shell_item.is_null() {
                let item_vtbl = *(shell_item as *const *const IShellItemVtbl);
                let mut name_buf = ComString(ptr::null_mut());
                if ((*item_vtbl).get_display_name)(
                    shell_item,
                    SIGDN_FILESYSTEMPATH,
                    &mut name_buf,
                ) >= 0
                    && !name_buf.0.is_null()
                {
                    let mut len = 0usize;
                    while *name_buf.0.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(name_buf.0, len);
                    picked = Some(String::from_utf16_lossy(slice));
                    CoTaskMemFree(name_buf.0 as *mut c_void);
                }
                let _ = ((*item_vtbl).release)(shell_item);
            }
        }

        let _ = ((*vtbl).release)(dialog_ptr);
        picked
    }
}

#[cfg(not(windows))]
fn pick_folder_dialog(initial_path: &str) -> Option<String> {
    if initial_path.trim().is_empty() {
        None
    } else {
        Some(initial_path.trim().to_string())
    }
}

impl Default for AppState {
    fn default() -> Self {
        let locales = ensure_en_locale_and_load();
        let settings = load_or_create_settings(&locales);
        let saved_snapshot = settings.clone();
        let system_is_light = query_system_is_light_once();
        let system_locale = query_system_locale_once();
        let (bg_tx, bg_rx) = mpsc::channel();
        let updater_child = Arc::new(Mutex::new(None));
        spawn_github_locales_sync(bg_tx.clone());
        spawn_online_fonts_sync(bg_tx);
        spawn_yt_dlp_silent_update(updater_child.clone());

        Self {
            settings,
            saved_snapshot,
            system_is_light,
            system_locale,
            is_settings_open: false,
            is_lang_dropdown_open: false,
            locales,
            url_input: String::new(),
            is_log_mode: false,
            is_download_running: false,
            is_download_failed: false,
            waiting_for_done_dialog: false,
            copied_notice_until: 0.0,
            active_download_kind: None,
            download_logs: Vec::new(),
            last_line_is_cr: false,
            download_progress: 0.0,
            is_post_processing: false,
            post_stage_label: String::new(),
            download_child: None,
            updater_child,
            download_started_at: None,
            completed_file_path: None,
            done_dialog_hwnd: Arc::new(AtomicIsize::new(0)),
            ui_icons: HashMap::new(),
            log_view_progress: 0.0,
            rx: None,
            tx: None,
            bg_rx: Some(bg_rx),
        }
    }
}

fn parse_download_percent(line: &str) -> Option<f32> {
    let trimmed = line.trim();
    if !trimmed.starts_with("[download]") {
        return None;
    }
    let pct_idx = trimmed.find('%')?;
    let before = &trimmed[..pct_idx];
    let num_str = before.split_whitespace().last()?;
    let val: f32 = num_str.parse().ok()?;
    Some((val / 100.0).clamp(0.0, 1.0))
}

fn spawn_stream_reader<R: Read + Send + 'static>(reader: R, tx: Sender<WorkerMsg>) {
    thread::spawn(move || {
        let mut buf_reader = BufReader::new(reader);
        let mut chunk = [0u8; 64];
        let mut line_buf: Vec<u8> = Vec::new();

        loop {
            match buf_reader.read(&mut chunk) {
                Ok(0) => {
                    if !line_buf.is_empty() {
                        let text = String::from_utf8_lossy(&line_buf).to_string();
                        if !text.trim().is_empty() {
                            let _ = tx.send(WorkerMsg::DownloadOutput { text, is_cr: false });
                        }
                    }
                    break;
                }
                Ok(n) => {
                    for &b in &chunk[..n] {
                        if b == b'\n' {
                            let text = String::from_utf8_lossy(&line_buf).to_string();
                            line_buf.clear();
                            if !text.trim().is_empty() {
                                let _ = tx.send(WorkerMsg::DownloadOutput { text, is_cr: false });
                            }
                        } else if b == b'\r' {
                            let text = String::from_utf8_lossy(&line_buf).to_string();
                            line_buf.clear();
                            if !text.trim().is_empty() {
                                let _ = tx.send(WorkerMsg::DownloadOutput { text, is_cr: true });
                            }
                        } else {
                            line_buf.push(b);
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });
}

#[cfg(windows)]
fn close_native_dialog(hwnd_store: &Arc<AtomicIsize>) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn PostMessageW(
            hwnd: *mut core::ffi::c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
        ) -> i32;
    }

    const WM_COMMAND: u32 = 0x0111;
    const IDNO: usize = 7;
    let raw = hwnd_store.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            PostMessageW(raw as *mut core::ffi::c_void, WM_COMMAND, IDNO, 0);
        }
    }
}

#[cfg(not(windows))]
fn close_native_dialog(_hwnd_store: &Arc<AtomicIsize>) {}

#[cfg(windows)]
fn show_completion_dialog_and_notify(
    title: String,
    message: String,
    file_path: String,
    open_btn_label: String,
    ok_btn_label: String,
    hwnd_store: Arc<AtomicIsize>,
    tx: Sender<WorkerMsg>,
) {
    use std::cell::RefCell;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            utype: u32,
        ) -> i32;
        fn SetWindowsHookExW(
            id_hook: i32,
            lpfn: unsafe extern "system" fn(i32, usize, isize) -> isize,
            hmod: *mut core::ffi::c_void,
            dw_thread_id: u32,
        ) -> *mut core::ffi::c_void;
        fn UnhookWindowsHookEx(hhk: *mut core::ffi::c_void) -> i32;
        fn CallNextHookEx(
            hhk: *mut core::ffi::c_void,
            ncode: i32,
            wparam: usize,
            lparam: isize,
        ) -> isize;
        fn SetDlgItemTextW(
            hdlg: *mut core::ffi::c_void,
            nid_dlg_item: i32,
            lp_string: *const u16,
        ) -> i32;
        fn GetDlgItem(hdlg: *mut core::ffi::c_void, nid_dlg_item: i32) -> *mut core::ffi::c_void;
        fn GetWindowRect(hwnd: *mut core::ffi::c_void, lp_rect: *mut Rect) -> i32;
        fn ScreenToClient(hwnd: *mut core::ffi::c_void, lp_point: *mut Point) -> i32;
        fn MoveWindow(
            hwnd: *mut core::ffi::c_void,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            b_repaint: i32,
        ) -> i32;
        fn GetDC(hwnd: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
        fn ReleaseDC(hwnd: *mut core::ffi::c_void, hdc: *mut core::ffi::c_void) -> i32;
        fn SendMessageW(
            hwnd: *mut core::ffi::c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
        ) -> isize;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn SelectObject(
            hdc: *mut core::ffi::c_void,
            h: *mut core::ffi::c_void,
        ) -> *mut core::ffi::c_void;
        fn GetTextExtentPoint32W(
            hdc: *mut core::ffi::c_void,
            lp_string: *const u16,
            c: i32,
            psizl: *mut Size,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Size {
        cx: i32,
        cy: i32,
    }

    struct HookCtx {
        hook: *mut core::ffi::c_void,
        open_label_w: Vec<u16>,
        ok_label_w: Vec<u16>,
        hwnd_store: Arc<AtomicIsize>,
    }

    thread_local! {
        static HOOK_CTX: RefCell<Option<HookCtx>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn cbt_proc(ncode: i32, wparam: usize, lparam: isize) -> isize {
        const HCBT_ACTIVATE: i32 = 5;
        const IDYES: i32 = 6;
        const IDNO: i32 = 7;
        const WM_GETFONT: u32 = 0x0031;

        let mut next_hook = std::ptr::null_mut();
        HOOK_CTX.with(|cell| {
            if let Some(ctx) = cell.borrow().as_ref() {
                next_hook = ctx.hook;
                if ncode == HCBT_ACTIVATE {
                    let hwnd = wparam as *mut core::ffi::c_void;
                    ctx.hwnd_store.store(hwnd as isize, Ordering::SeqCst);
                    unsafe {
                        SetDlgItemTextW(hwnd, IDYES, ctx.open_label_w.as_ptr());
                        SetDlgItemTextW(hwnd, IDNO, ctx.ok_label_w.as_ptr());

                        // 依實際文字寬度自動加寬左側「開啟檔案位置」按鈕，避免文字被裁切
                        let btn_yes = GetDlgItem(hwnd, IDYES);
                        if !btn_yes.is_null() {
                            let mut rc = Rect {
                                left: 0,
                                top: 0,
                                right: 0,
                                bottom: 0,
                            };
                            if GetWindowRect(btn_yes, &mut rc) != 0 {
                                let cur_w = rc.right - rc.left;
                                let cur_h = rc.bottom - rc.top;
                                let mut pt = Point {
                                    x: rc.left,
                                    y: rc.top,
                                };
                                ScreenToClient(hwnd, &mut pt);

                                let mut needed_w = cur_w;
                                let hdc = GetDC(btn_yes);
                                if !hdc.is_null() {
                                    let hfont = SendMessageW(btn_yes, WM_GETFONT, 0, 0)
                                        as *mut core::ffi::c_void;
                                    let old_font = if !hfont.is_null() {
                                        SelectObject(hdc, hfont)
                                    } else {
                                        std::ptr::null_mut()
                                    };
                                    let mut sz = Size { cx: 0, cy: 0 };
                                    let text_len = ctx.open_label_w.len().saturating_sub(1) as i32;
                                    if GetTextExtentPoint32W(
                                        hdc,
                                        ctx.open_label_w.as_ptr(),
                                        text_len,
                                        &mut sz,
                                    ) != 0
                                    {
                                        needed_w = (sz.cx + 28).max(cur_w);
                                    }
                                    if !old_font.is_null() {
                                        SelectObject(hdc, old_font);
                                    }
                                    ReleaseDC(btn_yes, hdc);
                                }

                                if needed_w > cur_w {
                                    let extra = needed_w - cur_w;
                                    let new_x = (pt.x - extra).max(12);
                                    let final_w = (pt.x + cur_w - new_x).max(cur_w);
                                    MoveWindow(btn_yes, new_x, pt.y, final_w, cur_h, 1);
                                }
                            }
                        }
                    }
                }
            }
        });
        unsafe { CallNextHookEx(next_hook, ncode, wparam, lparam) }
    }

    thread::spawn(move || {
        const WH_CBT: i32 = 5;
        const MB_YESNO: u32 = 0x0000_0004;
        const MB_ICONINFORMATION: u32 = 0x0000_0040;
        const MB_DEFBUTTON2: u32 = 0x0000_0100;
        const IDYES: i32 = 6;

        let wide_title: Vec<u16> = OsStr::new(&title)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let wide_msg: Vec<u16> = OsStr::new(&message)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let open_label_w: Vec<u16> = OsStr::new(&open_btn_label)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let ok_label_w: Vec<u16> = OsStr::new(&ok_btn_label)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let hook = unsafe {
            SetWindowsHookExW(WH_CBT, cbt_proc, std::ptr::null_mut(), GetCurrentThreadId())
        };

        HOOK_CTX.with(|cell| {
            *cell.borrow_mut() = Some(HookCtx {
                hook,
                open_label_w,
                ok_label_w,
                hwnd_store: hwnd_store.clone(),
            });
        });

        let result = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide_msg.as_ptr(),
                wide_title.as_ptr(),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            )
        };

        HOOK_CTX.with(|cell| {
            *cell.borrow_mut() = None;
        });
        if !hook.is_null() {
            unsafe {
                UnhookWindowsHookEx(hook);
            }
        }
        hwnd_store.store(0, Ordering::SeqCst);

        if result == IDYES {
            open_file_location_and_select(&file_path);
        }
        let _ = tx.send(WorkerMsg::DoneDialogClosed);
    });
}

#[cfg(not(windows))]
fn show_completion_dialog_and_notify(
    _title: String,
    _message: String,
    _file_path: String,
    _open_btn_label: String,
    _ok_btn_label: String,
    _hwnd_store: Arc<AtomicIsize>,
    tx: Sender<WorkerMsg>,
) {
    let _ = tx.send(WorkerMsg::DoneDialogClosed);
}

fn build_icon_rgba(kind: IconKind) -> (Vec<u8>, [usize; 2]) {
    let w = 24usize;
    let h = 24usize;
    let mut img = image::RgbaImage::new(w as u32, h as u32);

    let set_px = |img: &mut image::RgbaImage, x: i32, y: i32, c: [u8; 4]| {
        if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
            img.put_pixel(x as u32, y as u32, image::Rgba(c));
        }
    };

    match kind {
        IconKind::Gear => {
            let col = [180u8, 196, 224, 255];
            let cx = 12.0f32;
            let cy = 12.0f32;
            for y in 0..24 {
                for x in 0..24 {
                    let dx = x as f32 - cx;
                    let dy = y as f32 - cy;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let angle = dy.atan2(dx);
                    let tooth = ((angle * 6.0).cos()).abs() > 0.72;
                    let outer_r = if tooth { 9.8 } else { 7.8 };
                    if dist >= 3.2 && dist <= outer_r {
                        set_px(&mut img, x, y, col);
                    }
                }
            }
        }
        IconKind::Sun => {
            let sun_col = [255u8, 196, 38, 255];
            let ray_col = [255u8, 214, 78, 255];
            let cx = 12.0f32;
            let cy = 12.0f32;
            for y in 0..24 {
                for x in 0..24 {
                    let dx = x as f32 - cx;
                    let dy = y as f32 - cy;
                    let dist = (dx * dx + dy * dy).sqrt();
                    if dist <= 5.2 {
                        set_px(&mut img, x, y, sun_col);
                    } else if dist >= 6.8 && dist <= 9.6 {
                        let angle = dy.atan2(dx);
                        if ((angle * 4.0).cos()).abs() > 0.92 {
                            set_px(&mut img, x, y, ray_col);
                        }
                    }
                }
            }
        }
        IconKind::Moon => {
            let moon_col = [248u8, 206, 78, 255];
            for y in 0..24 {
                for x in 0..24 {
                    let d1 = ((x as f32 - 11.5).powi(2) + (y as f32 - 12.0).powi(2)).sqrt();
                    let d2 = ((x as f32 - 15.2).powi(2) + (y as f32 - 9.8).powi(2)).sqrt();
                    if d1 <= 7.5 && d2 > 6.4 {
                        set_px(&mut img, x, y, moon_col);
                    }
                }
            }
        }
        IconKind::Monitor => {
            let col = [148u8, 178, 232, 255];
            for y in 4..16 {
                for x in 3..21 {
                    if y == 4 || y == 15 || x == 3 || x == 20 {
                        set_px(&mut img, x, y, col);
                    }
                }
            }
            for y in 16..19 {
                for x in 10..14 {
                    set_px(&mut img, x, y, col);
                }
            }
            for x in 8..16 {
                set_px(&mut img, x, 19, col);
            }
        }
        IconKind::Folder => {
            let col = [245u8, 185, 66, 255];
            for x in 3..10 {
                for y in 5..8 {
                    set_px(&mut img, x, y, col);
                }
            }
            for x in 3..21 {
                for y in 7..19 {
                    set_px(&mut img, x, y, col);
                }
            }
        }
    }

    (img.into_raw(), [w, h])
}

fn ensure_ui_icons(app: &mut AppState, ctx: &egui::Context) {
    if !app.ui_icons.is_empty() {
        return;
    }
    for kind in [
        IconKind::Gear,
        IconKind::Sun,
        IconKind::Moon,
        IconKind::Monitor,
        IconKind::Folder,
    ] {
        let (rgba, size) = build_icon_rgba(kind);
        let color_image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
        let tex = ctx.load_texture(
            match kind {
                IconKind::Gear => "icon_gear",
                IconKind::Sun => "icon_sun",
                IconKind::Moon => "icon_moon",
                IconKind::Monitor => "icon_monitor",
                IconKind::Folder => "icon_folder",
            },
            color_image,
            egui::TextureOptions::LINEAR,
        );
        app.ui_icons.insert(kind, tex);
    }
}

struct Palette {
    bg: Color32,
    surface: Color32,
    surface_alt: Color32,
    border: Color32,
    text: Color32,
    accent: Color32,
    disabled_bg: Color32,
    disabled_text: Color32,
    disabled_border: Color32,
    cancel_red: Color32,
    done_green: Color32,
}

fn get_palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: Color32::from_rgb(15, 18, 25),
            surface: Color32::from_rgb(24, 29, 40),
            surface_alt: Color32::from_rgb(33, 40, 55),
            border: Color32::from_rgb(52, 62, 84),
            text: Color32::from_rgb(248, 250, 255),
            accent: Color32::from_rgb(79, 140, 255),
            disabled_bg: Color32::from_rgb(24, 28, 37),
            disabled_text: Color32::from_rgb(112, 124, 148),
            disabled_border: Color32::from_rgb(38, 45, 60),
            cancel_red: Color32::from_rgb(214, 62, 78),
            done_green: Color32::from_rgb(34, 168, 92),
        }
    } else {
        Palette {
            bg: Color32::from_rgb(244, 246, 250),
            surface: Color32::from_rgb(255, 255, 255),
            surface_alt: Color32::from_rgb(235, 240, 248),
            border: Color32::from_rgb(206, 214, 228),
            text: Color32::from_rgb(14, 18, 26),
            accent: Color32::from_rgb(37, 99, 235),
            disabled_bg: Color32::from_rgb(238, 241, 247),
            disabled_text: Color32::from_rgb(132, 142, 158),
            disabled_border: Color32::from_rgb(220, 226, 236),
            cancel_red: Color32::from_rgb(208, 48, 66),
            done_green: Color32::from_rgb(22, 163, 74),
        }
    }
}

fn icon_text_button(
    ui: &mut egui::Ui,
    icon: Option<&TextureHandle>,
    label: &str,
    text_color: Color32,
    fill: Color32,
    stroke: Stroke,
    size: Vec2,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let draw_rect = rect.shrink(0.5);
        let actual_fill = if resp.hovered() {
            Color32::from_rgb(
                fill.r().saturating_add(10),
                fill.g().saturating_add(10),
                fill.b().saturating_add(12),
            )
        } else {
            fill
        };
        ui.painter()
            .rect_filled(draw_rect, Rounding::same(8.0), actual_fill);
        ui.painter()
            .rect_stroke(draw_rect, Rounding::same(8.0), stroke);

        let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
        let gap = if icon.is_some() { 5.0 } else { 0.0 };
        let galley = ui.painter().layout_no_wrap(
            label.to_string(),
            FontId::proportional(12.5),
            text_color,
        );
        let content_w = icon_w + gap + galley.size().x;
        let start_x = draw_rect.center().x - content_w * 0.5;

        if let Some(tex) = icon {
            let img_rect = egui::Rect::from_center_size(
                egui::pos2(start_x + icon_w * 0.5, draw_rect.center().y),
                Vec2::new(icon_w, icon_w),
            );
            egui::Image::new(tex).paint_at(ui, img_rect);
        }

        let text_pos = egui::pos2(
            start_x + icon_w + gap,
            draw_rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, text_color);
    }
    resp.clicked()
}

impl AppState {
    fn active_locale(&self) -> &LoadedLocale {
        let idx = resolve_locale_index(&self.locales, &self.settings.locale, &self.system_locale);
        &self.locales[idx]
    }

    fn t(&self, key: &str, fallback: &str) -> String {
        self.active_locale().get(key, fallback)
    }

    fn open_settings(&mut self) {
        self.locales = ensure_en_locale_and_load();
        self.system_is_light = query_system_is_light_once();
        self.system_locale = query_system_locale_once();
        if !self.settings.locale.eq_ignore_ascii_case(LOCALE_SYSTEM)
            && !self.locales.iter().any(|l| l.code == self.settings.locale)
        {
            self.settings.locale = LOCALE_SYSTEM.to_string();
        }
        self.saved_snapshot = self.settings.clone();
        self.is_lang_dropdown_open = false;
        self.is_settings_open = true;
    }

    fn save_settings(&mut self) {
        if self.settings.download_dir.trim().is_empty() {
            self.settings.download_dir = default_downloads_dir_string();
        }
        save_settings_to_disk(&self.settings);
        self.saved_snapshot = self.settings.clone();
        self.is_lang_dropdown_open = false;
        self.is_settings_open = false;
    }

    fn cancel_settings(&mut self) {
        self.settings = self.saved_snapshot.clone();
        self.is_lang_dropdown_open = false;
        self.is_settings_open = false;
    }

    fn stop_download_child(&mut self) {
        if let Some(mut child) = self.download_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn cancel_download_to_main(&mut self) {
        close_native_dialog(&self.done_dialog_hwnd);
        self.stop_download_child();
        self.is_log_mode = false;
        self.is_download_running = false;
        self.is_download_failed = false;
        self.waiting_for_done_dialog = false;
        self.active_download_kind = None;
        self.download_started_at = None;
        self.completed_file_path = None;
        self.download_logs.clear();
        self.last_line_is_cr = false;
        self.download_progress = 0.0;
        self.is_post_processing = false;
        self.post_stage_label.clear();
        self.rx = None;
        self.tx = None;
    }

    fn reset_all(&mut self) {
        close_native_dialog(&self.done_dialog_hwnd);
        self.stop_download_child();
        self.url_input.clear();
        self.is_log_mode = false;
        self.is_download_running = false;
        self.is_download_failed = false;
        self.waiting_for_done_dialog = false;
        self.active_download_kind = None;
        self.download_started_at = None;
        self.completed_file_path = None;
        self.download_logs.clear();
        self.last_line_is_cr = false;
        self.download_progress = 0.0;
        self.is_post_processing = false;
        self.post_stage_label.clear();
        self.rx = None;
        self.tx = None;
    }

    fn start_download(&mut self, kind: DownloadKind) {
        let trimmed = self.url_input.trim().to_string();
        if trimmed.is_empty() || self.is_download_running || self.waiting_for_done_dialog {
            return;
        }

        let target_dir = if self.settings.download_dir.trim().is_empty() {
            default_downloads_dir_string()
        } else {
            self.settings.download_dir.trim().to_string()
        };
        let _ = fs::create_dir_all(&target_dir);

        // 若背景 yt-dlp -U 還在執行，先終止它避免與下載行程搶檔案鎖定或頻寬
        stop_updater_if_running(&self.updater_child);
        self.stop_download_child();
        self.is_log_mode = true;
        self.is_download_running = true;
        self.is_download_failed = false;
        self.waiting_for_done_dialog = false;
        self.active_download_kind = Some(kind);
        self.download_started_at = Some(SystemTime::now());
        self.completed_file_path = None;
        self.download_logs.clear();
        self.last_line_is_cr = false;
        self.download_progress = 0.0;
        self.is_post_processing = false;
        self.post_stage_label.clear();

        let args: Vec<String> = match kind {
            DownloadKind::Audio => vec![
                "--newline".into(),
                "--windows-filenames".into(),
                "--force-overwrites".into(),
                "--concurrent-fragments".into(),
                "4".into(),
                "-x".into(),
                "--audio-format".into(),
                "mp3".into(),
                "--audio-quality".into(),
                "0".into(),
                "-o".into(),
                "%(title)s.%(ext)s".into(),
                "--no-playlist".into(),
                "--embed-thumbnail".into(),
                "--embed-metadata".into(),
                "-P".into(),
                target_dir.clone(),
                trimmed.clone(),
            ],
            DownloadKind::Video => vec![
                "--newline".into(),
                "--windows-filenames".into(),
                "--force-overwrites".into(),
                "--concurrent-fragments".into(),
                "4".into(),
                "-f".into(),
                "bv*+ba/b".into(),
                "--merge-output-format".into(),
                "mp4".into(),
                "-o".into(),
                "%(title)s.%(ext)s".into(),
                "--no-playlist".into(),
                "--embed-metadata".into(),
                "-P".into(),
                target_dir.clone(),
                trimmed.clone(),
            ],
        };

        let preview_args = args
            .iter()
            .map(|a| {
                if a.contains(' ') || a.contains('/') || a.contains('&') || a.contains('?') {
                    format!("\"{a}\"")
                } else {
                    a.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        self.download_logs.push(format!("yt-dlp {preview_args}"));

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.tx = Some(tx.clone());

        let spawned = make_hidden_command("yt-dlp")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();

        match spawned {
            Ok(mut child) => {
                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                self.download_child = Some(child);

                if let Some(out) = stdout {
                    spawn_stream_reader(out, tx.clone());
                }
                if let Some(err) = stderr {
                    spawn_stream_reader(err, tx.clone());
                }
            }
            Err(e) => {
                self.is_download_running = false;
                self.download_logs
                    .push(format!("Failed to start yt-dlp: {e}"));
                let _ = tx.send(WorkerMsg::DownloadCompleted(Err(e.to_string())));
            }
        }
    }

    fn resolve_completed_file_path(&self) -> String {
        if let Some(p) = &self.completed_file_path {
            if PathBuf::from(p).is_file() {
                return p.clone();
            }
        }

        let dir = PathBuf::from(if self.settings.download_dir.trim().is_empty() {
            default_downloads_dir_string()
        } else {
            self.settings.download_dir.trim().to_string()
        });

        let expected_ext = match self.active_download_kind {
            Some(DownloadKind::Audio) => Some("mp3"),
            Some(DownloadKind::Video) => Some("mp4"),
            None => None,
        };
        let cutoff = self
            .download_started_at
            .and_then(|t| t.checked_sub(Duration::from_secs(2)));

        let mut best_preferred: Option<(SystemTime, PathBuf)> = None;
        let mut best_any: Option<(SystemTime, PathBuf)> = None;

        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                let Ok(modified) = meta.modified() else {
                    continue;
                };
                if let Some(c) = cutoff {
                    if modified < c {
                        continue;
                    }
                }
                let is_preferred = expected_ext
                    .map(|ext| {
                        path.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case(ext))
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);

                if is_preferred {
                    if best_preferred
                        .as_ref()
                        .map(|(t, _)| modified > *t)
                        .unwrap_or(true)
                    {
                        best_preferred = Some((modified, path.clone()));
                    }
                }
                if best_any
                    .as_ref()
                    .map(|(t, _)| modified > *t)
                    .unwrap_or(true)
                {
                    best_any = Some((modified, path));
                }
            }
        }

        if let Some((_, p)) = best_preferred.or(best_any) {
            return p.to_string_lossy().to_string();
        }

        self.completed_file_path
            .clone()
            .unwrap_or_else(|| self.settings.download_dir.clone())
    }

    fn handle_log_line(&mut self, text: String, is_cr: bool) {
        let trimmed = text.trim();
        if let Some(rest) = trimmed.strip_prefix("[ExtractAudio] Destination:") {
            let p = rest.trim().trim_matches('"');
            if !p.is_empty() {
                self.completed_file_path = Some(p.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("[Merger] Merging formats into ") {
            let p = rest.trim().trim_matches('"');
            if !p.is_empty() {
                self.completed_file_path = Some(p.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("[Metadata] Adding metadata to ") {
            let p = rest.trim().trim_matches('"');
            if !p.is_empty() {
                self.completed_file_path = Some(p.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("[EmbedThumbnail] ffmpeg: Adding thumbnail to ") {
            let p = rest.trim().trim_matches('"');
            if !p.is_empty() {
                self.completed_file_path = Some(p.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("[download] Destination:") {
            let p = rest.trim().trim_matches('"');
            if !p.is_empty() {
                self.completed_file_path = Some(p.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("[download] ") {
            if let Some(p) = rest.strip_suffix(" has already been downloaded") {
                let clean = p.trim().trim_matches('"');
                if !clean.is_empty() {
                    self.completed_file_path = Some(clean.to_string());
                }
            }
        }

        if let Some(pct) = parse_download_percent(&text) {
            self.download_progress = pct;
            if pct >= 1.0 {
                self.is_post_processing = true;
                if self.post_stage_label.is_empty() {
                    self.post_stage_label = self.t("processing", "Processing...");
                }
            } else {
                self.is_post_processing = false;
            }
        } else if text.contains("[Merger]") {
            self.download_progress = 1.0;
            self.is_post_processing = true;
            self.post_stage_label = self.t("merging_mp4", "Merging to MP4...");
        } else if text.contains("[ExtractAudio]") {
            self.download_progress = 1.0;
            self.is_post_processing = true;
            self.post_stage_label = self.t("converting_mp3", "Converting to MP3...");
        } else if text.contains("[EmbedThumbnail]") || text.contains("[Metadata]") {
            self.download_progress = 1.0;
            self.is_post_processing = true;
            self.post_stage_label =
                self.t("embedding_meta", "Embedding thumbnail & metadata...");
        }

        if is_cr && self.last_line_is_cr {
            if let Some(last) = self.download_logs.last_mut() {
                *last = text;
            }
        } else {
            self.download_logs.push(text);
        }
        self.last_line_is_cr = is_cr;
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        if let Some(bg_rx) = &mut self.bg_rx {
            while let Ok(msg) = bg_rx.try_recv() {
                match msg {
                    WorkerMsg::LocalesSynced => {
                        self.locales = ensure_en_locale_and_load();
                        if !self.settings.locale.eq_ignore_ascii_case(LOCALE_SYSTEM)
                            && !self.locales.iter().any(|l| l.code == self.settings.locale)
                        {
                            self.settings.locale = LOCALE_SYSTEM.to_string();
                        }
                        ctx.request_repaint();
                    }
                    WorkerMsg::FontsReady => {
                        apply_loaded_fonts_to_context(ctx);
                        ctx.request_repaint();
                    }
                    _ => {}
                }
            }
        }

        let mut rx_opt = self.rx.take();
        let mut completed_result: Option<Result<(), String>> = None;
        let mut dialog_closed = false;

        if let Some(rx) = &mut rx_opt {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    WorkerMsg::DownloadOutput { text, is_cr } => {
                        self.handle_log_line(text, is_cr);
                        ctx.request_repaint();
                    }
                    WorkerMsg::DownloadCompleted(res) => {
                        completed_result = Some(res);
                    }
                    WorkerMsg::DoneDialogClosed => {
                        dialog_closed = true;
                    }
                    WorkerMsg::LocalesSynced | WorkerMsg::FontsReady => {}
                }
            }
        }

        if let Some(child) = &mut self.download_child {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.download_child = None;
                    self.is_download_running = false;
                    if status.success() {
                        completed_result = Some(Ok(()));
                    } else {
                        completed_result =
                            Some(Err(format!("yt-dlp exited with status: {status}")));
                    }
                }
                Ok(None) => {
                    if self.is_download_running {
                        ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    }
                }
                Err(e) => {
                    self.download_child = None;
                    self.is_download_running = false;
                    completed_result = Some(Err(format!("Process error: {e}")));
                }
            }
        }

        if let Some(res) = completed_result {
            match res {
                Ok(()) => {
                    self.download_progress = 1.0;
                    self.is_post_processing = false;
                    self.waiting_for_done_dialog = true;
                    self.download_logs.push(self.t(
                        "done_log_hint",
                        "[Done] Completed. Close the notification dialog to return.",
                    ));

                    let kind_label = match self.active_download_kind {
                        Some(DownloadKind::Video) => {
                            self.t("done_video_default", "Video download complete")
                        }
                        Some(DownloadKind::Audio) | None => {
                            self.t("done_audio_default", "Audio download complete")
                        }
                    };
                    let display_path = self.resolve_completed_file_path();
                    let notif_title = self.t("done_title", "Download Complete");
                    let notif_body = format!("{kind_label}\n{display_path}");
                    let open_btn_label = self.t("open_file_location", "Open File Location");
                    let ok_btn_label = self.t("ok", "OK");

                    if let Some(tx) = &self.tx {
                        show_completion_dialog_and_notify(
                            notif_title,
                            notif_body,
                            display_path,
                            open_btn_label,
                            ok_btn_label,
                            self.done_dialog_hwnd.clone(),
                            tx.clone(),
                        );
                    } else {
                        dialog_closed = true;
                    }
                    ctx.request_repaint();
                }
                Err(err) => {
                    self.is_post_processing = false;
                    self.is_download_failed = true;
                    self.download_logs.push(format!("[{err}]"));
                    ctx.request_repaint();
                }
            }
        }

        if dialog_closed {
            self.reset_all();
            ctx.request_repaint();
            return;
        }

        self.rx = rx_opt;
    }

    fn render_settings_view(
        &mut self,
        ui: &mut egui::Ui,
        total_rect: egui::Rect,
        palette: &Palette,
    ) {
        let card_rect = total_rect.shrink(6.0);
        ui.painter()
            .rect_filled(card_rect, Rounding::same(12.0), palette.surface);
        ui.painter()
            .rect_stroke(card_rect, Rounding::same(12.0), Stroke::new(1.0_f32, palette.border));

        let inner = card_rect.shrink(22.0);
        let mut chosen_locale: Option<String> = None;
        let mut toggle_dropdown = false;
        let mut dropdown_anchor = egui::Rect::NOTHING;

        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(inner);

            ui.label(
                RichText::new(self.t("settings_title", "Application Settings"))
                    .size(18.0)
                    .strong()
                    .color(palette.text),
            );
            ui.add_space(16.0);

            ui.label(
                RichText::new(self.t("theme_label", "Theme"))
                    .size(13.5)
                    .strong()
                    .color(palette.text),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                for (mode, key, fb, icon_k) in [
                    (ThemeMode::Dark, "theme_dark", "Dark", IconKind::Moon),
                    (ThemeMode::Light, "theme_light", "Light", IconKind::Sun),
                    (ThemeMode::System, "theme_system", "System", IconKind::Monitor),
                ] {
                    let selected = self.settings.theme == mode;
                    let fill = if selected {
                        palette.accent
                    } else {
                        palette.surface_alt
                    };
                    let fg = if selected {
                        Color32::WHITE
                    } else {
                        palette.text
                    };
                    let stroke = if selected {
                        Stroke::NONE
                    } else {
                        Stroke::new(1.0_f32, palette.border)
                    };
                    let label = self.t(key, fb);
                    if icon_text_button(
                        ui,
                        self.ui_icons.get(&icon_k),
                        &label,
                        fg,
                        fill,
                        stroke,
                        Vec2::new(108.0, 34.0),
                    ) {
                        self.settings.theme = mode;
                    }
                }
            });

            ui.add_space(18.0);

            let btn_w = 104.0;
            let row_gap = 14.0;
            let left_w = (inner.width() - btn_w - row_gap - 2.0).max(140.0);

            ui.label(
                RichText::new(self.t("language_label", "Language"))
                    .size(13.5)
                    .strong()
                    .color(palette.text),
            );
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = row_gap;

                let (drop_rect, drop_resp) =
                    ui.allocate_exact_size(Vec2::new(left_w, 34.0), egui::Sense::click());
                dropdown_anchor = drop_rect;

                let actual_fill = if drop_resp.hovered() || self.is_lang_dropdown_open {
                    Color32::from_rgb(
                        palette.surface_alt.r().saturating_add(8),
                        palette.surface_alt.g().saturating_add(8),
                        palette.surface_alt.b().saturating_add(10),
                    )
                } else {
                    palette.surface_alt
                };
                let border_col = if self.is_lang_dropdown_open {
                    palette.accent
                } else {
                    palette.border
                };

                ui.painter()
                    .rect_filled(drop_rect, Rounding::same(8.0), actual_fill);
                ui.painter()
                    .rect_stroke(drop_rect, Rounding::same(8.0), Stroke::new(1.0_f32, border_col));

                let current_label = if self.settings.locale.eq_ignore_ascii_case(LOCALE_SYSTEM) {
                    let resolved = self.active_locale().display_label();
                    format!("{} ({})", self.t("language_system", "System"), resolved)
                } else {
                    self.locales
                        .iter()
                        .find(|l| l.code == self.settings.locale)
                        .map(|l| l.display_label())
                        .unwrap_or_else(|| self.settings.locale.clone())
                };

                let galley = ui.painter().layout_no_wrap(
                    current_label,
                    FontId::proportional(13.0),
                    palette.text,
                );
                let text_pos = egui::pos2(
                    drop_rect.min.x + 12.0,
                    drop_rect.center().y - galley.size().y * 0.5,
                );
                ui.painter().galley(text_pos, galley, palette.text);

                let ax = drop_rect.max.x - 16.0;
                let ay = drop_rect.center().y;
                let arrow_stroke = Stroke::new(1.5_f32, palette.text);
                if self.is_lang_dropdown_open {
                    ui.painter().line_segment(
                        [egui::pos2(ax - 4.0, ay + 2.0), egui::pos2(ax, ay - 2.0)],
                        arrow_stroke,
                    );
                    ui.painter().line_segment(
                        [egui::pos2(ax, ay - 2.0), egui::pos2(ax + 4.0, ay + 2.0)],
                        arrow_stroke,
                    );
                } else {
                    ui.painter().line_segment(
                        [egui::pos2(ax - 4.0, ay - 2.0), egui::pos2(ax, ay + 2.0)],
                        arrow_stroke,
                    );
                    ui.painter().line_segment(
                        [egui::pos2(ax, ay + 2.0), egui::pos2(ax + 4.0, ay - 2.0)],
                        arrow_stroke,
                    );
                }

                if drop_resp.clicked() {
                    toggle_dropdown = true;
                }

                let open_folder_label = self.t("open_folder", "Open Folder");
                if icon_text_button(
                    ui,
                    self.ui_icons.get(&IconKind::Folder),
                    &open_folder_label,
                    palette.text,
                    palette.surface_alt,
                    Stroke::new(1.0_f32, palette.accent),
                    Vec2::new(btn_w, 34.0),
                ) {
                    open_folder_in_explorer(&locales_dir());
                }
            });

            ui.add_space(18.0);

            ui.label(
                RichText::new(self.t("download_dir_label", "Download Folder"))
                    .size(13.5)
                    .strong()
                    .color(palette.text),
            );
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = row_gap;

                let (path_rect, _) =
                    ui.allocate_exact_size(Vec2::new(left_w, 34.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(path_rect, Rounding::same(8.0), palette.surface_alt);
                ui.painter().rect_stroke(
                    path_rect,
                    Rounding::same(8.0),
                    Stroke::new(1.0_f32, palette.border),
                );
                let text_rect = path_rect.shrink2(Vec2::new(12.0, 6.0));
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.download_dir)
                            .desired_width(text_rect.width())
                            .font(FontId::proportional(13.0))
                            .text_color(palette.text)
                            .frame(false),
                    );
                });

                let browse_label = self.t("browse", "Browse...");
                if icon_text_button(
                    ui,
                    self.ui_icons.get(&IconKind::Folder),
                    &browse_label,
                    palette.text,
                    palette.surface_alt,
                    Stroke::new(1.0_f32, palette.accent),
                    Vec2::new(btn_w, 34.0),
                ) {
                    if let Some(picked) = pick_folder_dialog(&self.settings.download_dir) {
                        self.settings.download_dir = picked;
                    }
                }
            });

            let bottom_y = inner.max.y - 38.0;
            let action_w = 96.0;
            let btn_h = 36.0;

            let cancel_rect = egui::Rect::from_min_size(
                egui::pos2(inner.max.x - action_w, bottom_y),
                Vec2::new(action_w, btn_h),
            );
            let save_rect = egui::Rect::from_min_size(
                egui::pos2(cancel_rect.min.x - 10.0 - action_w, bottom_y),
                Vec2::new(action_w, btn_h),
            );

            let save_btn = egui::Button::new(
                RichText::new(self.t("save", "Save"))
                    .size(14.0)
                    .strong()
                    .color(Color32::WHITE),
            )
            .fill(palette.accent)
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(8.0));

            if ui.put(save_rect, save_btn).clicked() {
                self.save_settings();
            }

            let cancel_btn = egui::Button::new(
                RichText::new(self.t("cancel", "Cancel"))
                    .size(14.0)
                    .strong()
                    .color(palette.text),
            )
            .fill(palette.surface_alt)
            .stroke(Stroke::new(1.0_f32, palette.border))
            .rounding(Rounding::same(8.0));

            if ui.put(cancel_rect, cancel_btn).clicked() {
                self.cancel_settings();
            }
        });

        if self.is_lang_dropdown_open && dropdown_anchor != egui::Rect::NOTHING {
            let item_h = 34.0;
            let total_items = self.locales.len() + 1;
            let menu_h = (total_items as f32) * item_h + 8.0;
            let menu_rect = egui::Rect::from_min_size(
                egui::pos2(dropdown_anchor.min.x, dropdown_anchor.max.y + 4.0),
                Vec2::new(dropdown_anchor.width(), menu_h),
            );

            let sys_resolved = self.active_locale().display_label();
            let sys_opt_label = format!("{} ({})", self.t("language_system", "System"), sys_resolved);

            let _ = egui::Area::new(egui::Id::new("lang_dropdown_popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(menu_rect.min)
                .show(ui.ctx(), |ui| {
                    let (bg_rect, _) =
                        ui.allocate_exact_size(menu_rect.size(), egui::Sense::hover());

                    ui.painter()
                        .rect_filled(bg_rect, Rounding::same(8.0), palette.surface);
                    ui.painter().rect_stroke(
                        bg_rect,
                        Rounding::same(8.0),
                        Stroke::new(1.2_f32, palette.accent),
                    );

                    // 第 0 項：依系統語言自動選擇 (System)
                    {
                        let row_rect = egui::Rect::from_min_size(
                            egui::pos2(bg_rect.min.x + 4.0, bg_rect.min.y + 4.0),
                            Vec2::new(bg_rect.width() - 8.0, item_h),
                        );
                        let resp = ui.interact(
                            row_rect,
                            egui::Id::new("lang_opt_system"),
                            egui::Sense::click(),
                        );
                        let is_cur = self.settings.locale.eq_ignore_ascii_case(LOCALE_SYSTEM);
                        if is_cur {
                            ui.painter().rect_filled(
                                row_rect,
                                Rounding::same(6.0),
                                palette.accent.linear_multiply(0.25),
                            );
                        } else if resp.hovered() {
                            ui.painter().rect_filled(
                                row_rect,
                                Rounding::same(6.0),
                                palette.surface_alt,
                            );
                        }
                        let txt_col = if is_cur {
                            palette.accent
                        } else {
                            palette.text
                        };
                        let g = ui.painter().layout_no_wrap(
                            sys_opt_label.clone(),
                            FontId::proportional(13.0),
                            txt_col,
                        );
                        ui.painter().galley(
                            egui::pos2(
                                row_rect.min.x + 12.0,
                                row_rect.center().y - g.size().y * 0.5,
                            ),
                            g,
                            txt_col,
                        );
                        if resp.clicked() {
                            chosen_locale = Some(LOCALE_SYSTEM.to_string());
                        }
                    }

                    for (idx, loc) in self.locales.iter().enumerate() {
                        let row_rect = egui::Rect::from_min_size(
                            egui::pos2(
                                bg_rect.min.x + 4.0,
                                bg_rect.min.y + 4.0 + (idx + 1) as f32 * item_h,
                            ),
                            Vec2::new(bg_rect.width() - 8.0, item_h),
                        );

                        let resp = ui.interact(
                            row_rect,
                            egui::Id::new(("lang_opt", idx)),
                            egui::Sense::click(),
                        );

                        let is_cur = loc.code == self.settings.locale;
                        if is_cur {
                            ui.painter().rect_filled(
                                row_rect,
                                Rounding::same(6.0),
                                palette.accent.linear_multiply(0.25),
                            );
                        } else if resp.hovered() {
                            ui.painter().rect_filled(
                                row_rect,
                                Rounding::same(6.0),
                                palette.surface_alt,
                            );
                        }

                        let txt_col = if is_cur {
                            palette.accent
                        } else {
                            palette.text
                        };
                        let g = ui.painter().layout_no_wrap(
                            loc.display_label(),
                            FontId::proportional(13.0),
                            txt_col,
                        );
                        ui.painter().galley(
                            egui::pos2(
                                row_rect.min.x + 12.0,
                                row_rect.center().y - g.size().y * 0.5,
                            ),
                            g,
                            txt_col,
                        );

                        if resp.clicked() {
                            chosen_locale = Some(loc.code.clone());
                        }
                    }
                });

            let clicked_outside = ui.input(|i| {
                i.pointer.primary_clicked()
                    && i.pointer
                        .interact_pos()
                        .map(|p| !menu_rect.contains(p) && !dropdown_anchor.contains(p))
                        .unwrap_or(false)
            });
            if clicked_outside && chosen_locale.is_none() {
                self.is_lang_dropdown_open = false;
            }
        }

        if toggle_dropdown {
            self.is_lang_dropdown_open = !self.is_lang_dropdown_open;
        }
        if let Some(code) = chosen_locale {
            self.settings.locale = code;
            self.is_lang_dropdown_open = false;
        }
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        self.stop_download_child();
        stop_updater_if_running(&self.updater_child);
    }
}

impl eframe::App for AppState {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ensure_ui_icons(self, ctx);
        self.poll_worker(ctx);

        let dark = is_dark_theme(self.settings.theme, self.system_is_light);
        let palette = get_palette(dark);

        let target_log_view = if self.is_log_mode { 1.0 } else { 0.0 };
        let dt = ctx.input(|i| i.stable_dt).min(0.05);
        let speed = 9.0;
        let animating = (self.log_view_progress - target_log_view).abs() > 0.001;
        if animating {
            self.log_view_progress +=
                (target_log_view - self.log_view_progress) * (speed * dt).min(1.0);
            ctx.request_repaint();
        } else {
            self.log_view_progress = target_log_view;
        }

        let mut style = (*ctx.style()).clone();
        style.visuals.dark_mode = dark;
        style.visuals.panel_fill = palette.bg;
        style.visuals.window_fill = palette.bg;
        style.visuals.override_text_color = Some(palette.text);
        ctx.set_style(style);

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(palette.bg).inner_margin(18.0))
            .show(ctx, |ui| {
                let total_rect = ui.max_rect();

                if self.is_settings_open {
                    self.render_settings_view(ui, total_rect, &palette);
                    return;
                }

                let main_alpha = (1.0 - self.log_view_progress).clamp(0.0, 1.0);
                let log_alpha = self.log_view_progress.clamp(0.0, 1.0);

                if main_alpha > 0.01 {
                    let y_offset = 24.0 * self.log_view_progress;

                    let top_bar_rect = egui::Rect::from_min_max(
                        egui::pos2(total_rect.min.x, total_rect.min.y - y_offset),
                        egui::pos2(total_rect.max.x, total_rect.min.y + 38.0 - y_offset),
                    );
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(top_bar_rect), |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let settings_label = self.t("settings", "Settings");
                            if icon_text_button(
                                ui,
                                self.ui_icons.get(&IconKind::Gear),
                                &settings_label,
                                palette.text.linear_multiply(main_alpha),
                                palette.surface.linear_multiply(main_alpha),
                                Stroke::new(1.0_f32, palette.border.linear_multiply(main_alpha)),
                                Vec2::new(88.0, 30.0),
                            ) {
                                self.open_settings();
                            }
                        });
                    });

                    let has_link = !self.url_input.trim().is_empty();
                    let hint_text = self.t("url_placeholder", "Paste video URL...");
                    let group_width = 456.0;
                    let group_height = 96.0;
                    let gap = 8.0;

                    let current_y = total_rect.center().y - group_height * 0.5 + y_offset;
                    let current_x = total_rect.center().x - group_width * 0.5;

                    let group_rect = egui::Rect::from_min_size(
                        egui::pos2(current_x, current_y),
                        Vec2::new(group_width, group_height),
                    );

                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(group_rect), |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, gap);

                        let row_h = 42.0;
                        let pad_x = 12.0;
                        let pad_y = 8.0;

                        let input_box_rect = egui::Rect::from_min_size(
                            egui::pos2(group_rect.min.x, group_rect.min.y),
                            Vec2::new(group_width, row_h),
                        );

                        ui.painter().rect_filled(
                            input_box_rect,
                            Rounding::same(8.0),
                            palette.surface.linear_multiply(main_alpha),
                        );
                        ui.painter().rect_stroke(
                            input_box_rect,
                            Rounding::same(8.0),
                            Stroke::new(1.0_f32, palette.border.linear_multiply(main_alpha)),
                        );

                        let text_inner_rect = input_box_rect.shrink2(Vec2::new(pad_x, pad_y));
                        ui.allocate_new_ui(
                            egui::UiBuilder::new().max_rect(text_inner_rect),
                            |ui| {
                                ui.add_enabled(
                                    !self.is_download_running && self.log_view_progress < 0.1,
                                    egui::TextEdit::singleline(&mut self.url_input)
                                        .desired_width(text_inner_rect.width())
                                        .hint_text(hint_text)
                                        .font(FontId::proportional(14.0))
                                        .text_color(palette.text.linear_multiply(main_alpha))
                                        .frame(false),
                                );
                            },
                        );

                        let can_use_media_btns = has_link
                            && !self.is_download_running
                            && !self.waiting_for_done_dialog
                            && self.log_view_progress < 0.1;

                        let sub_btn_w = (group_width - gap) * 0.5;
                        let sub_btn_h = 40.0;
                        let row2_y = group_rect.min.y + row_h + gap;

                        let video_rect = egui::Rect::from_min_size(
                            egui::pos2(group_rect.min.x, row2_y),
                            Vec2::new(sub_btn_w, sub_btn_h),
                        );
                        let audio_rect = egui::Rect::from_min_size(
                            egui::pos2(group_rect.min.x + sub_btn_w + gap, row2_y),
                            Vec2::new(sub_btn_w, sub_btn_h),
                        );

                        let (sub_bg, sub_fg, sub_stroke) = if can_use_media_btns {
                            (
                                palette.surface_alt.linear_multiply(main_alpha),
                                palette.text.linear_multiply(main_alpha),
                                Stroke::new(1.0_f32, palette.accent.linear_multiply(main_alpha)),
                            )
                        } else {
                            (
                                palette.disabled_bg.linear_multiply(main_alpha),
                                palette.disabled_text.linear_multiply(main_alpha),
                                Stroke::new(
                                    1.0_f32,
                                    palette.disabled_border.linear_multiply(main_alpha),
                                ),
                            )
                        };

                        let video_label = self.t("video", "Video");
                        let audio_label = self.t("audio", "Audio");

                        let video_btn = egui::Button::new(
                            RichText::new(video_label)
                                .size(14.0)
                                .strong()
                                .color(sub_fg),
                        )
                        .fill(sub_bg)
                        .stroke(sub_stroke)
                        .rounding(Rounding::same(8.0));

                        let audio_btn = egui::Button::new(
                            RichText::new(audio_label)
                                .size(14.0)
                                .strong()
                                .color(sub_fg),
                        )
                        .fill(sub_bg)
                        .stroke(sub_stroke)
                        .rounding(Rounding::same(8.0));

                        let _ = ui.add_enabled_ui(can_use_media_btns, |ui| {
                            if ui.put(video_rect, video_btn).clicked() {
                                self.start_download(DownloadKind::Video);
                            }
                            if ui.put(audio_rect, audio_btn).clicked() {
                                self.start_download(DownloadKind::Audio);
                            }
                        });
                    });
                }

                if log_alpha > 0.01 {
                    let y_slide = (1.0 - log_alpha) * 20.0;
                    let footer_h = 40.0;
                    let progress_h = 22.0;
                    let gap_v = 10.0;

                    let footer_rect = egui::Rect::from_min_max(
                        egui::pos2(total_rect.min.x, total_rect.max.y - footer_h + y_slide),
                        egui::pos2(total_rect.max.x, total_rect.max.y + y_slide),
                    );
                    let progress_rect = egui::Rect::from_min_max(
                        egui::pos2(
                            total_rect.min.x,
                            footer_rect.min.y - gap_v - progress_h,
                        ),
                        egui::pos2(total_rect.max.x, footer_rect.min.y - gap_v),
                    );
                    let log_rect = egui::Rect::from_min_max(
                        egui::pos2(total_rect.min.x, total_rect.min.y + y_slide),
                        egui::pos2(total_rect.max.x, progress_rect.min.y - gap_v),
                    );

                    ui.painter().rect_filled(
                        log_rect,
                        Rounding::same(10.0),
                        palette.surface.linear_multiply(log_alpha),
                    );
                    ui.painter().rect_stroke(
                        log_rect,
                        Rounding::same(10.0),
                        Stroke::new(1.0_f32, palette.border.linear_multiply(log_alpha)),
                    );

                    let now = ctx.input(|i| i.time);
                    let is_copied = now < self.copied_notice_until;
                    let copy_label = if is_copied {
                        self.t("copied", "Copied")
                    } else {
                        self.t("copy", "Copy")
                    };
                    let copy_btn_rect = egui::Rect::from_min_size(
                        egui::pos2(log_rect.max.x - 78.0, log_rect.min.y + 8.0),
                        Vec2::new(70.0, 24.0),
                    );
                    let copy_btn = egui::Button::new(
                        RichText::new(copy_label)
                            .size(11.5)
                            .strong()
                            .color(if is_copied {
                                Color32::WHITE.linear_multiply(log_alpha)
                            } else {
                                palette.text.linear_multiply(log_alpha)
                            }),
                    )
                    .fill(if is_copied {
                        palette.accent.linear_multiply(log_alpha)
                    } else {
                        palette.surface_alt.linear_multiply(log_alpha)
                    })
                    .stroke(Stroke::new(1.0_f32, palette.border.linear_multiply(log_alpha)))
                    .rounding(Rounding::same(6.0));

                    if ui.put(copy_btn_rect, copy_btn).clicked() {
                        let all_logs = self.download_logs.join("\n");
                        ctx.copy_text(all_logs);
                        self.copied_notice_until = now + 1.5;
                    }
                    if is_copied {
                        ctx.request_repaint_after(std::time::Duration::from_millis(120));
                    }

                    let log_inner = egui::Rect::from_min_max(
                        egui::pos2(log_rect.min.x + 12.0, log_rect.min.y + 36.0),
                        egui::pos2(log_rect.max.x - 12.0, log_rect.max.y - 12.0),
                    );
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(log_inner), |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                if self.download_logs.is_empty() {
                                    ui.label(
                                        RichText::new(self.t(
                                            "waiting_output",
                                            "Waiting for yt-dlp output...",
                                        ))
                                        .font(FontId::monospace(12.5))
                                        .color(palette.disabled_text.linear_multiply(log_alpha)),
                                    );
                                } else {
                                    for line in &self.download_logs {
                                        ui.label(
                                            RichText::new(line)
                                                .font(FontId::monospace(12.0))
                                                .color(palette.text.linear_multiply(log_alpha)),
                                        );
                                    }
                                }
                            });
                    });

                    ui.painter().rect_filled(
                        progress_rect,
                        Rounding::same(6.0),
                        palette.surface_alt.linear_multiply(log_alpha),
                    );
                    ui.painter().rect_stroke(
                        progress_rect,
                        Rounding::same(6.0),
                        Stroke::new(1.0_f32, palette.border.linear_multiply(log_alpha)),
                    );

                    if self.is_post_processing && self.is_download_running {
                        let t = ctx.input(|i| i.time) as f32;
                        let bar_w = progress_rect.width() * 0.28;
                        let travel = (progress_rect.width() - bar_w).max(1.0);
                        let phase = ((t * 1.4).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
                        let x0 = progress_rect.min.x + travel * phase;
                        let fill_rect = egui::Rect::from_min_size(
                            egui::pos2(x0, progress_rect.min.y),
                            Vec2::new(bar_w, progress_rect.height()),
                        );
                        ui.painter().rect_filled(
                            fill_rect,
                            Rounding::same(6.0),
                            palette.accent.linear_multiply(log_alpha),
                        );

                        let status_text = if self.post_stage_label.is_empty() {
                            self.t("processing", "Processing...")
                        } else {
                            self.post_stage_label.clone()
                        };
                        ui.painter().text(
                            progress_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            status_text,
                            FontId::proportional(11.5),
                            Color32::WHITE.linear_multiply(log_alpha),
                        );
                        ctx.request_repaint_after(std::time::Duration::from_millis(33));
                    } else if self.is_download_failed {
                        ui.painter().rect_filled(
                            progress_rect,
                            Rounding::same(6.0),
                            palette.cancel_red.linear_multiply(log_alpha),
                        );
                        ui.painter().text(
                            progress_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            self.t("download_failed", "Download Failed"),
                            FontId::proportional(11.5),
                            Color32::WHITE.linear_multiply(log_alpha),
                        );
                    } else {
                        let pct = self.download_progress.clamp(0.0, 1.0);
                        let fill_w = progress_rect.width() * pct;
                        if fill_w > 1.0 {
                            let fill_rect = egui::Rect::from_min_size(
                                progress_rect.min,
                                Vec2::new(fill_w, progress_rect.height()),
                            );
                            ui.painter().rect_filled(
                                fill_rect,
                                Rounding::same(6.0),
                                palette.accent.linear_multiply(log_alpha),
                            );
                        }
                        let display_pct = if self.waiting_for_done_dialog {
                            self.t(
                                "waiting_close_dialog",
                                "100.0% (Close notification dialog)",
                            )
                        } else {
                            format!("{:.1}%", pct * 100.0)
                        };
                        ui.painter().text(
                            progress_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            display_pct,
                            FontId::proportional(11.5),
                            palette.text.linear_multiply(log_alpha),
                        );
                    }

                    let cancel_w = 88.0;
                    let cancel_rect = egui::Rect::from_min_size(
                        egui::pos2(footer_rect.max.x - cancel_w, footer_rect.min.y),
                        Vec2::new(cancel_w, footer_h),
                    );
                    let meta_rect = egui::Rect::from_min_max(
                        footer_rect.min,
                        egui::pos2(cancel_rect.min.x - 12.0, footer_rect.max.y),
                    );

                    let meta_text = self.url_input.trim().to_string();

                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(meta_rect), |ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(meta_text)
                                    .size(13.0)
                                    .strong()
                                    .color(palette.text.linear_multiply(log_alpha)),
                            );
                        });
                    });

                    let (action_label, action_color) = if self.waiting_for_done_dialog {
                        (self.t("done_btn", "Done"), palette.done_green)
                    } else {
                        (self.t("cancel", "Cancel"), palette.cancel_red)
                    };

                    let action_btn = egui::Button::new(
                        RichText::new(action_label)
                            .size(14.0)
                            .strong()
                            .color(Color32::WHITE.linear_multiply(log_alpha)),
                    )
                    .fill(action_color.linear_multiply(log_alpha))
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0));

                    if ui.put(cancel_rect, action_btn).clicked() {
                        if self.waiting_for_done_dialog {
                            self.reset_all();
                        } else {
                            self.cancel_download_to_main();
                        }
                    }
                }
            });
    }
}

fn load_app_icon() -> egui::IconData {
    let png_bytes = include_bytes!("../assets/icon.png");
    let img = image::load_from_memory(png_bytes)
        .expect("Failed to decode assets/icon.png")
        .to_rgba8();
    let (width, height) = img.dimensions();
    egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 460.0])
            .with_min_inner_size([560.0, 460.0])
            .with_max_inner_size([560.0, 460.0])
            .with_resizable(false)
            .with_icon(load_app_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "MediaRust",
        options,
        Box::new(|cc| {
            apply_loaded_fonts_to_context(&cc.egui_ctx);
            Ok(Box::new(AppState::default()))
        }),
    )
}
