use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui;
use serde::{Deserialize, Serialize};

const CONFIG_FILE_NAME: &str = "emu_config.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoScale {
    X2,
    X4,
    X6,
}

impl VideoScale {
    pub fn factor(self) -> f32 {
        match self {
            VideoScale::X2 => 2.0,
            VideoScale::X4 => 4.0,
            VideoScale::X6 => 6.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            VideoScale::X2 => "2x",
            VideoScale::X4 => "4x (640x576)",
            VideoScale::X6 => "6x",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextureFilter {
    Nearest,
    Linear,
}

impl TextureFilter {
    pub fn label(self) -> &'static str {
        match self {
            TextureFilter::Nearest => "Nearest Pixel (No Blur)",
            TextureFilter::Linear => "Linear (Smooth)",
        }
    }

    pub fn egui_options(self) -> egui::TextureOptions {
        match self {
            TextureFilter::Nearest => egui::TextureOptions::NEAREST,
            TextureFilter::Linear => egui::TextureOptions::LINEAR,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DmgPalette {
    DmgClassic,
    PocketBw,
    LightGreen,
}

impl DmgPalette {
    pub fn label(self) -> &'static str {
        match self {
            DmgPalette::DmgClassic => "DMG Classic",
            DmgPalette::PocketBw => "Pocket B&W",
            DmgPalette::LightGreen => "Light Green",
        }
    }

    /// Returns the 4 RGBA shades (lightest -> darkest) for this palette.
    pub fn shades(self) -> [[u8; 4]; 4] {
        match self {
            DmgPalette::DmgClassic => [
                [0xE0, 0xF8, 0xD0, 0xFF],
                [0x88, 0xC0, 0x70, 0xFF],
                [0x34, 0x68, 0x56, 0xFF],
                [0x08, 0x18, 0x20, 0xFF],
            ],
            DmgPalette::PocketBw => [
                [0xFF, 0xFF, 0xFF, 0xFF],
                [0xB0, 0xB0, 0xB0, 0xFF],
                [0x58, 0x58, 0x58, 0xFF],
                [0x10, 0x10, 0x10, 0xFF],
            ],
            DmgPalette::LightGreen => [
                [0xC4, 0xF0, 0xC2, 0xFF],
                [0x7B, 0xC4, 0x7F, 0xFF],
                [0x3E, 0x7B, 0x53, 0xFF],
                [0x18, 0x38, 0x28, 0xFF],
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlButton {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    Start,
    Select,
}

impl ControlButton {
    pub const ALL: [ControlButton; 8] = [
        ControlButton::Up,
        ControlButton::Down,
        ControlButton::Left,
        ControlButton::Right,
        ControlButton::A,
        ControlButton::B,
        ControlButton::Start,
        ControlButton::Select,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ControlButton::Up => "D-Pad Up",
            ControlButton::Down => "D-Pad Down",
            ControlButton::Left => "D-Pad Left",
            ControlButton::Right => "D-Pad Right",
            ControlButton::A => "Button A",
            ControlButton::B => "Button B",
            ControlButton::Start => "Start",
            ControlButton::Select => "Select",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyBindings {
    pub up: String,
    pub down: String,
    pub left: String,
    pub right: String,
    pub a: String,
    pub b: String,
    pub start: String,
    pub select: String,
}

impl Default for KeyBindings {
    fn default() -> Self {
        Self {
            up: "ArrowUp".to_string(),
            down: "ArrowDown".to_string(),
            left: "ArrowLeft".to_string(),
            right: "ArrowRight".to_string(),
            a: "Z".to_string(),
            b: "X".to_string(),
            start: "Enter".to_string(),
            select: "Backspace".to_string(),
        }
    }
}

impl KeyBindings {
    pub fn get(&self, btn: ControlButton) -> &str {
        match btn {
            ControlButton::Up => &self.up,
            ControlButton::Down => &self.down,
            ControlButton::Left => &self.left,
            ControlButton::Right => &self.right,
            ControlButton::A => &self.a,
            ControlButton::B => &self.b,
            ControlButton::Start => &self.start,
            ControlButton::Select => &self.select,
        }
    }

    pub fn set(&mut self, btn: ControlButton, key: egui::Key) {
        let name = key.name().to_string();
        match btn {
            ControlButton::Up => self.up = name,
            ControlButton::Down => self.down = name,
            ControlButton::Left => self.left = name,
            ControlButton::Right => self.right = name,
            ControlButton::A => self.a = name,
            ControlButton::B => self.b = name,
            ControlButton::Start => self.start = name,
            ControlButton::Select => self.select = name,
        }
    }

    pub fn display_name(&self, btn: ControlButton) -> String {
        match self.get(btn) {
            "ArrowUp" => "Up".to_string(),
            "ArrowDown" => "Down".to_string(),
            "ArrowLeft" => "Left".to_string(),
            "ArrowRight" => "Right".to_string(),
            "Backspace" => "Shift/Bksp".to_string(),
            other => other.to_string(),
        }
    }

    pub fn egui_key(&self, btn: ControlButton) -> Option<egui::Key> {
        egui::Key::from_name(self.get(btn))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub roms_folder: Option<PathBuf>,
    pub ps1_bios: Option<PathBuf>,
    pub recent_roms: Vec<PathBuf>,
    pub favorites: Vec<PathBuf>,
    pub box_art: std::collections::BTreeMap<PathBuf, PathBuf>,
    pub scale: VideoScale,
    pub filter: TextureFilter,
    pub palette: DmgPalette,
    pub integer_scaling: bool,
    pub volume: f32,
    pub key_bindings: KeyBindings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            roms_folder: None,
            ps1_bios: None,
            recent_roms: Vec::new(),
            favorites: Vec::new(),
            box_art: Default::default(),
            scale: VideoScale::X4,
            filter: TextureFilter::Nearest,
            palette: DmgPalette::DmgClassic,
            integer_scaling: false,
            volume: 0.75,
            key_bindings: KeyBindings::default(),
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let path = Path::new(CONFIG_FILE_NAME);
        match fs::read_to_string(path) {
            Ok(contents) => toml::from_str(&contents).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        if let Ok(serialized) = toml::to_string_pretty(self) {
            let _ = fs::write(CONFIG_FILE_NAME, serialized);
        }
    }

    pub fn add_recent_rom(&mut self, path: &Path) {
        self.recent_roms.retain(|p| p != path);
        self.recent_roms.insert(0, path.to_path_buf());
        self.recent_roms.truncate(10);
        self.save();
    }

    pub fn is_favorite(&self, path: &Path) -> bool {
        self.favorites.iter().any(|p| p == path)
    }

    pub fn toggle_favorite(&mut self, path: &Path) {
        if let Some(pos) = self.favorites.iter().position(|p| p == path) {
            self.favorites.remove(pos);
        } else {
            self.favorites.push(path.to_path_buf());
        }
        self.save();
    }
}
