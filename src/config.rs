use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MIN_ICON_SCALE: i32 = 50;
pub const MAX_ICON_SCALE: i32 = 140;
pub const DEFAULT_ICON_SCALE: i32 = 100;

pub const MIN_ICON_SPACING: i32 = 4;
pub const MAX_ICON_SPACING: i32 = 24;
pub const DEFAULT_ICON_SPACING: i32 = 10;

pub const MIN_BOTTOM_OFFSET: i32 = 0;
pub const MAX_BOTTOM_OFFSET: i32 = 160;
pub const DEFAULT_BOTTOM_OFFSET: i32 = 10;

pub const MIN_POSITION_OFFSET: i32 = 0;
pub const MAX_POSITION_OFFSET: i32 = 50;

pub const MIN_ISLAND_TOP_OFFSET: i32 = 0;
pub const MAX_ISLAND_TOP_OFFSET: i32 = 60;
pub const DEFAULT_ISLAND_TOP_OFFSET: i32 = 8;

pub const MAX_PINNED: usize = 36;

// Win32 MOD_* bitflags
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeySpec {
    pub modifiers: u32,
    pub vk: u32,
}

impl HotkeySpec {
    pub const fn new(modifiers: u32, vk: u32) -> Self {
        Self { modifiers, vk }
    }

    pub fn is_valid(&self) -> bool {
        self.vk != 0
            && !is_modifier_vk(self.vk)
            && (self.modifiers & (MOD_ALT | MOD_CONTROL | MOD_WIN | MOD_SHIFT)) != 0
    }

    pub fn display_name(&self) -> String {
        if !self.is_valid() {
            return "未设置".to_string();
        }
        let mut parts = Vec::new();
        if self.modifiers & MOD_CONTROL != 0 {
            parts.push("Ctrl".to_string());
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("Alt".to_string());
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("Shift".to_string());
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("Win".to_string());
        }
        parts.push(vk_name(self.vk));
        parts.join(" + ")
    }
}

pub fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        0x10 | 0x11 | 0x12 | 0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5 | 0x5B | 0x5C
    )
}

pub fn vk_name(vk: u32) -> String {
    match vk {
        0x08 => "Backspace".to_string(),
        0x09 => "Tab".to_string(),
        0x0D => "Enter".to_string(),
        0x20 => "Space".to_string(),
        0x21 => "PageUp".to_string(),
        0x22 => "PageDown".to_string(),
        0x23 => "End".to_string(),
        0x24 => "Home".to_string(),
        0x25 => "Left".to_string(),
        0x26 => "Up".to_string(),
        0x27 => "Right".to_string(),
        0x28 => "Down".to_string(),
        0x2D => "Insert".to_string(),
        0x2E => "Delete".to_string(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0xBA => ";".to_string(),
        0xBB => "=".to_string(),
        0xBC => ",".to_string(),
        0xBD => "-".to_string(),
        0xBE => ".".to_string(),
        0xBF => "/".to_string(),
        0xC0 => "`".to_string(),
        0xDB => "[".to_string(),
        0xDC => "\\".to_string(),
        0xDD => "]".to_string(),
        0xDE => "'".to_string(),
        _ => format!("Key(0x{:02X})", vk),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockEdge {
    Bottom,
    Top,
    Left,
    Right,
}

impl DockEdge {
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PositionMode {
    Center,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockMaterial {
    Frosted,
    Acrylic,
    Transparent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileImportMode {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperFit {
    Fill,
    Fit,
    Stretch,
    Center,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperConfig {
    /// Local wallpaper library paths (matches Lume "我的壁纸")
    pub library: Vec<String>,
    /// Per-monitor active wallpaper path keyed by 1-based screen index ("1", "2", ...).
    pub per_screen: BTreeMap<String, String>,
    /// Legacy fallback fields kept only for automatic migration from older config.json.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub path: String,
    pub fit: WallpaperFit,
    pub muted: bool,
    pub volume: i32,
    pub pause_when_covered: bool,
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self {
            library: Vec::new(),
            per_screen: BTreeMap::new(),
            enabled: false,
            path: String::new(),
            fit: WallpaperFit::Fill,
            muted: true,
            volume: 0,
            pause_when_covered: true,
        }
    }
}

impl WallpaperConfig {
    /// Migrates legacy `enabled` + `path` into `library` + `per_screen` and deduplicates `library`.
    pub fn migrate_and_normalize(&mut self) {
        if self.enabled && self.per_screen.is_empty() && !self.path.trim().is_empty() {
            let p = self.path.trim().to_string();
            self.per_screen.insert("1".to_string(), p.clone());
            self.add_to_library(p);
        }
        if !self.path.trim().is_empty() {
            let p = self.path.trim().to_string();
            self.add_to_library(p);
        }
        let active_paths: Vec<String> = self.per_screen.values().cloned().collect();
        for p in active_paths {
            if !p.trim().is_empty() {
                self.add_to_library(p);
            }
        }
        // Deduplicate library case-insensitively while preserving order
        let mut seen = std::collections::HashSet::new();
        self.library.retain(|p| {
            let t = p.trim();
            !t.is_empty() && seen.insert(t.to_ascii_lowercase())
        });
        self.per_screen.retain(|_, v| !v.trim().is_empty());
        self.enabled = !self.per_screen.is_empty();
    }

    pub fn add_to_library(&mut self, media_path: String) -> bool {
        let trimmed = media_path.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self
            .library
            .iter()
            .any(|p| p.eq_ignore_ascii_case(trimmed))
        {
            return false;
        }
        self.library.insert(0, trimmed.to_string());
        true
    }

    pub fn remove_from_library(&mut self, media_path: &str) {
        self.library.retain(|p| !p.eq_ignore_ascii_case(media_path));
        self.per_screen
            .retain(|_, v| !v.eq_ignore_ascii_case(media_path));
        if self.path.eq_ignore_ascii_case(media_path) {
            self.path.clear();
        }
        self.enabled = !self.per_screen.is_empty();
    }

    pub fn effective_path_for_screen(&self, screen_1based: usize) -> Option<&str> {
        self.per_screen
            .get(&screen_1based.to_string())
            .map(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
    }

    pub fn apply_to_screen(&mut self, screen_1based: usize, media_path: String) {
        self.add_to_library(media_path.clone());
        self.per_screen.insert(screen_1based.to_string(), media_path);
        self.enabled = true;
    }

    pub fn stop_screen(&mut self, screen_1based: usize) {
        self.per_screen.remove(&screen_1based.to_string());
        self.enabled = !self.per_screen.is_empty();
    }

    pub fn is_applied_on_screen(&self, screen_1based: usize, media_path: &str) -> bool {
        self.effective_path_for_screen(screen_1based)
            .map(|p| p.eq_ignore_ascii_case(media_path))
            .unwrap_or(false)
    }

    pub fn is_applied_anywhere(&self, media_path: &str) -> bool {
        self.per_screen
            .values()
            .any(|p| p.eq_ignore_ascii_case(media_path))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskbarConfig {
    pub enabled: bool,
    pub transparent: bool,
    pub fully_hidden: bool,
    pub hotkey_enabled: bool,
    pub toggle_hotkey: HotkeySpec,
}

impl Default for TaskbarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            transparent: true,
            fully_hidden: false,
            hotkey_enabled: true,
            toggle_hotkey: HotkeySpec::new(MOD_ALT, 0x54), // Alt + T
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockConfig {
    pub enabled: bool,
    pub material: DockMaterial,
    pub icon_scale: i32,
    pub icon_spacing: i32,
    pub edge: DockEdge,
    pub position_mode: PositionMode,
    pub position_offset: i32,
    pub bottom_offset: i32,
    pub always_on_top: bool,
    pub show_running: bool,
    pub show_background_apps: bool,
    pub hidden_running: Vec<String>,
    pub hotkey_enabled: bool,
    pub summon_hotkey: HotkeySpec,
    pub storage_dir: Option<String>,
    pub pinned: Vec<String>,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            material: DockMaterial::Frosted,
            icon_scale: DEFAULT_ICON_SCALE,
            icon_spacing: DEFAULT_ICON_SPACING,
            edge: DockEdge::Bottom,
            position_mode: PositionMode::Center,
            position_offset: 0,
            bottom_offset: DEFAULT_BOTTOM_OFFSET,
            always_on_top: false,
            show_running: true,
            show_background_apps: true,
            hidden_running: Vec::new(),
            hotkey_enabled: true,
            summon_hotkey: HotkeySpec::new(MOD_ALT, 0x44), // Alt + D
            storage_dir: None,
            pinned: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileGridConfig {
    pub enabled: bool,
    pub icon_scale: i32,
    pub import_mode: FileImportMode,
    pub storage_dir: Option<String>,
    /// Custom per-folder item ordering (relative folder key -> ordered entry names).
    pub custom_order: BTreeMap<String, Vec<String>>,
}

impl Default for FileGridConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            icon_scale: DEFAULT_ICON_SCALE,
            import_mode: FileImportMode::Copy,
            storage_dir: None,
            custom_order: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IslandStyle {
    Obsidian,
    Frosted,
    Transparent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IslandConfig {
    pub enabled: bool,
    pub style: IslandStyle,
    pub top_offset: i32,
    pub custom_position: bool,
    pub screen_index: usize,
    pub pos_x: i32,
    pub pos_y: i32,
    pub ignored_apps: Vec<String>,
}

impl Default for IslandConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            style: IslandStyle::Obsidian,
            top_offset: DEFAULT_ISLAND_TOP_OFFSET,
            custom_position: false,
            screen_index: 1,
            pos_x: 0,
            pos_y: DEFAULT_ISLAND_TOP_OFFSET,
            ignored_apps: Vec::new(),
        }
    }
}

pub fn normalize_app_exe_name(path_or_exe: &str) -> String {
    let trimmed = path_or_exe.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let fname = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    fname.to_ascii_lowercase()
}

impl IslandConfig {
    pub fn is_app_ignored(&self, exe_or_key: &str) -> bool {
        let norm = normalize_app_exe_name(exe_or_key);
        if norm.is_empty() {
            return false;
        }
        self.ignored_apps
            .iter()
            .any(|item| normalize_app_exe_name(item) == norm)
    }

    pub fn add_ignored_app(&mut self, exe_or_key: &str) -> bool {
        let norm = normalize_app_exe_name(exe_or_key);
        if norm.is_empty() {
            return false;
        }
        if self
            .ignored_apps
            .iter()
            .any(|item| normalize_app_exe_name(item) == norm)
        {
            return false;
        }
        self.ignored_apps.push(norm);
        true
    }

    pub fn remove_ignored_app(&mut self, exe_or_key: &str) -> bool {
        let norm = normalize_app_exe_name(exe_or_key);
        let before = self.ignored_apps.len();
        self.ignored_apps
            .retain(|item| normalize_app_exe_name(item) != norm);
        self.ignored_apps.len() != before
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemConfig {
    pub auto_start: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub taskbar: TaskbarConfig,
    pub dock: DockConfig,
    pub file_grid: FileGridConfig,
    pub wallpaper: WallpaperConfig,
    pub island: IslandConfig,
    pub system: SystemConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: 1,
            taskbar: TaskbarConfig::default(),
            dock: DockConfig::default(),
            file_grid: FileGridConfig::default(),
            wallpaper: WallpaperConfig::default(),
            island: IslandConfig::default(),
            system: SystemConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn sanitize(&mut self) {
        self.dock.icon_scale = self.dock.icon_scale.clamp(MIN_ICON_SCALE, MAX_ICON_SCALE);
        self.dock.icon_spacing = self
            .dock
            .icon_spacing
            .clamp(MIN_ICON_SPACING, MAX_ICON_SPACING);
        self.dock.bottom_offset = self
            .dock
            .bottom_offset
            .clamp(MIN_BOTTOM_OFFSET, MAX_BOTTOM_OFFSET);
        self.dock.position_offset = self
            .dock
            .position_offset
            .clamp(MIN_POSITION_OFFSET, MAX_POSITION_OFFSET);
        if self.dock.pinned.len() > MAX_PINNED {
            self.dock.pinned.truncate(MAX_PINNED);
        }
        self.file_grid.icon_scale = self
            .file_grid
            .icon_scale
            .clamp(MIN_ICON_SCALE, MAX_ICON_SCALE);
        self.wallpaper.volume = self.wallpaper.volume.clamp(0, 100);
        self.wallpaper.migrate_and_normalize();
        self.island.top_offset = self
            .island
            .top_offset
            .clamp(MIN_ISLAND_TOP_OFFSET, MAX_ISLAND_TOP_OFFSET);
        self.island.screen_index = self.island.screen_index.max(1);
        self.island.pos_x = self.island.pos_x.max(0);
        self.island.pos_y = self.island.pos_y.max(0);
        let mut seen_ignored = std::collections::HashSet::new();
        self.island.ignored_apps.retain_mut(|item| {
            let norm = normalize_app_exe_name(item);
            if norm.is_empty() || !seen_ignored.insert(norm.clone()) {
                false
            } else {
                *item = norm;
                true
            }
        });
    }

    pub fn resolved_file_grid_dir(&self) -> PathBuf {
        if let Some(dir) = &self.file_grid.storage_dir {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        default_file_grid_dir()
    }

    pub fn resolved_dock_apps_dir(&self) -> PathBuf {
        if let Some(dir) = &self.dock.storage_dir {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        default_dock_apps_dir()
    }
}

pub fn install_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(app_data_dir)
}

pub fn default_file_grid_dir() -> PathBuf {
    install_dir().join("file_grid")
}

pub fn default_dock_apps_dir() -> PathBuf {
    install_dir().join("dock_apps")
}

pub fn app_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.is_empty() {
            return PathBuf::from(local).join("eniu");
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("data")))
        .unwrap_or_else(|| PathBuf::from("eniuData"))
}

fn legacy_lume_config_path() -> Option<PathBuf> {
    let local = std::env::var("LOCALAPPDATA").ok()?;
    if local.is_empty() {
        return None;
    }
    let p = PathBuf::from(local).join("LumeRust").join("config.json");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

pub fn config_file_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn taskbar_recovery_path() -> PathBuf {
    app_data_dir().join("taskbar_recovery.json")
}

pub fn load_config() -> AppConfig {
    let path = config_file_path();
    let raw = fs::read_to_string(&path).or_else(|_| {
        if let Some(legacy) = legacy_lume_config_path() {
            fs::read_to_string(legacy)
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "none"))
        }
    });
    let mut cfg = match raw {
        Ok(text) => serde_json::from_str::<AppConfig>(text.trim_start_matches('\u{feff}'))
            .unwrap_or_default(),
        Err(_) => {
            let mut default_cfg = AppConfig::default();
            default_cfg.dock.pinned = discover_default_pinned();
            default_cfg
        }
    };
    cfg.sanitize();
    let _ = fs::create_dir_all(cfg.resolved_file_grid_dir());
    let _ = fs::create_dir_all(cfg.resolved_dock_apps_dir());
    cfg
}

pub fn save_config(cfg: &AppConfig) -> std::io::Result<()> {
    let mut copy = cfg.clone();
    copy.sanitize();
    let json = serde_json::to_string_pretty(&copy)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    atomic_write(&config_file_path(), json.as_bytes())
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)
}

fn discover_default_pinned() -> Vec<String> {
    let candidates = [
        r"C:\Windows\explorer.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Windows\System32\notepad.exe",
        r"C:\Windows\System32\cmd.exe",
    ];
    let mut result = Vec::new();
    let mut has_edge = false;
    for path in candidates {
        if Path::new(path).exists() {
            if path.ends_with("msedge.exe") {
                if has_edge {
                    continue;
                }
                has_edge = true;
            }
            result.push(path.to_string());
        }
    }
    result
}
