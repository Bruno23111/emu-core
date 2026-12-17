use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, FontId, Margin, RichText, Rounding, Sense, Stroke, Vec2};
use emu_core::{EmulatorCore, JoypadState, RGBA_BYTES_PER_PIXEL};
use emu_gb::GameBoy;
use emu_n64::N64;
use emu_snes::{Snes, NTSC_FRAME_DURATION_SECS};

use crate::audio::AudioOutput;
use crate::config::{AppConfig, ControlButton, DmgPalette, TextureFilter, VideoScale};
use crate::game_state;

mod big_picture;

const BG_CANVAS: Color32 = Color32::from_rgb(0x13, 0x15, 0x18);
const BG_PANEL: Color32 = Color32::from_rgb(0x18, 0x1B, 0x20);
const BG_CARD: Color32 = Color32::from_rgb(0x1F, 0x23, 0x2A);
const BG_SELECTED: Color32 = Color32::from_rgb(0x2B, 0x1D, 0x1E);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(0x2D, 0x33, 0x3D);
const ACCENT_GREEN: Color32 = Color32::from_rgb(0xE0, 0x31, 0x31);
const ACCENT_HOVER: Color32 = Color32::from_rgb(0xC9, 0x2A, 0x2A);
const ACCENT_LIGHT: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);
const ACCENT_GREEN_TEXT: Color32 = Color32::WHITE;
const BADGE_TEAL_FG: Color32 = ACCENT_LIGHT;
const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xE6, 0xEB, 0xF0);
const TEXT_MUTED: Color32 = Color32::from_rgb(0x8B, 0x94, 0x9E);

const FAVORITE_GOLD: Color32 = Color32::from_rgb(0xFF, 0xCD, 0x65);

const DMG_FRAME_DURATION_SECS: f64 = 1.0 / 59.7275;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HubTab {
    Library,
    Cores,
    Controllers,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConsoleKind {
    GameBoyDmg,
    GameBoyAdvance,
    Snes,
    Ps1,
    N64,
}

impl ConsoleKind {
    fn from_path(path: &Path) -> Self {
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
        if extension.eq_ignore_ascii_case("cue") {
            Self::Ps1
        } else if extension.eq_ignore_ascii_case("gba") {
            Self::GameBoyAdvance
        } else if extension.eq_ignore_ascii_case("z64") {
            Self::N64
        } else if extension.eq_ignore_ascii_case("sfc") || extension.eq_ignore_ascii_case("smc") {
            Self::Snes
        } else {
            Self::GameBoyDmg
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::GameBoyDmg => "Game Boy (DMG)",
            Self::GameBoyAdvance => "Game Boy Advance",
            Self::Snes => "Super Nintendo (SNES)",
            Self::Ps1 => "PlayStation (PS1)",
            Self::N64 => "Nintendo 64",
        }
    }

    fn short_tag(self) -> &'static str {
        match self {
            Self::GameBoyDmg => "DMG",
            Self::GameBoyAdvance => "GBA",
            Self::Snes => "SNES",
            Self::Ps1 => "PS1",
            Self::N64 => "N64",
        }
    }

    fn media_label(self, size_kib: u64) -> String {
        if self == Self::Ps1 { "BIN/CUE".into() } else { format!("{size_kib} KB") }
    }

    fn engine_label(self) -> &'static str {
        match self {
            Self::GameBoyDmg => "emu-gb v0.1.0",
            Self::GameBoyAdvance if crate::mgba_library().is_some() => "mGBA (Libretro)",
            Self::GameBoyAdvance => "emu-gba experimental",
            Self::Snes => "emu-snes v0.1.0",
            Self::Ps1 => "emu-ps1 v0.1.0",
            Self::N64 => "emu-n64 experimental",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlatformFilter {
    AllGames,
    GameBoyDmg,
    GameBoyAdvance,
    Snes,
    Ps1,
    N64,
    RecentPlayed,
    Favorites,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortMode {
    NameAsc,
    RecentFirst,
}

#[derive(Debug, Clone)]
struct RomEntry {
    path: PathBuf,
    title: String,
    size_bytes: usize,
    console: ConsoleKind,
}

pub struct EmuApp {
    core: Box<dyn EmulatorCore>,
    ps1_window: Option<Child>,
    active_console: ConsoleKind,
    audio: AudioOutput,
    gamepads: Option<gilrs::Gilrs>,
    active_gamepad: Option<gilrs::GamepadId>,
    shortcut_gamepad: Option<gilrs::GamepadId>,
    gamepad_presses: Vec<gilrs::Button>,
    config: AppConfig,
    active_tab: HubTab,
    platform_filter: PlatformFilter,
    sort_mode: SortMode,
    grid_view: bool,
    in_game: bool,
    fullscreen: bool,
    big_picture: big_picture::BigPicture,
    selected_rom: Option<PathBuf>,
    rom_path: Option<PathBuf>,
    rom_size_bytes: usize,
    rom_loaded: bool,
    running: bool,
    fast_forward: bool,
    search_query: String,
    library_roms: Vec<RomEntry>,
    capturing_key: Option<ControlButton>,
    error_message: Option<String>,
    state_feedback: Option<(String, bool, Instant)>,
    texture: Option<egui::TextureHandle>,
    texture_settings: (DmgPalette, TextureFilter),
    app_icon: Option<egui::TextureHandle>,
    cover_textures: HashMap<PathBuf, Option<egui::TextureHandle>>,
    pending_cover: Option<(PathBuf, Receiver<Option<egui::TextureHandle>>)>,
    last_tick: Instant,
    frame_accumulator: f64,
    fps_estimate: f32,
    fps_sample_time: f64,
    fps_sample_frames: u32,
}

impl EmuApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_rom: Option<PathBuf>) -> Self {
        apply_theme(&cc.egui_ctx);

        let config = AppConfig::load();
        let audio = AudioOutput::new(config.volume);
        let app_icon = load_app_icon_texture(&cc.egui_ctx);
        let texture_settings = (config.palette, config.filter);
        let mut app = Self {
            core: Box::new(GameBoy::new()),
            ps1_window: None,
            active_console: ConsoleKind::GameBoyDmg,
            audio,
            gamepads: match gilrs::Gilrs::new() {
                Ok(gamepads) => Some(gamepads),
                Err(error) => {
                    eprintln!("Não foi possível iniciar o suporte a controles: {error}");
                    None
                }
            },
            active_gamepad: None,
            shortcut_gamepad: None,
            gamepad_presses: Vec::new(),
            config,
            active_tab: HubTab::Library,
            platform_filter: PlatformFilter::AllGames,
            sort_mode: SortMode::NameAsc,
            grid_view: true,
            in_game: false,
            fullscreen: false,
            big_picture: Default::default(),
            selected_rom: None,
            rom_path: None,
            rom_size_bytes: 0,
            rom_loaded: false,
            running: false,
            fast_forward: false,
            search_query: String::new(),
            library_roms: Vec::new(),
            capturing_key: None,
            error_message: None,
            state_feedback: None,
            texture: None,
            texture_settings,
            app_icon,
            cover_textures: HashMap::new(),
            pending_cover: None,
            last_tick: Instant::now(),
            frame_accumulator: 0.0,
            fps_estimate: 60.0,
            fps_sample_time: 0.0,
            fps_sample_frames: 0,
        };

        app.refresh_library();
        if let Some(first) = app.library_roms.first() {
            app.selected_rom = Some(first.path.clone());
        }

        if let Some(path) = initial_rom {
            app.launch_rom(&path);
        }

        app
    }

    fn refresh_library(&mut self) {
        let mut paths = Vec::new();
        let mut directories: Vec<_> = self.config.roms_folder.iter().cloned().collect();
        while let Some(directory) = directories.pop() {
            let Ok(entries) = fs::read_dir(directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    directories.push(path);
                } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    ["gb", "gba", "sfc", "smc", "cue", "z64"].iter().any(|ext| e.eq_ignore_ascii_case(ext))
                }) && path.is_file() {
                    paths.push(path);
                }
            }
        }

        for recent in &self.config.recent_roms {
            if recent.exists() && !paths.contains(recent) {
                paths.push(recent.clone());
            }
        }

        self.library_roms = paths
            .into_iter()
            .map(|path| {
                let title = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Unknown")
                    .to_string();
                let size_bytes = fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
                let console = ConsoleKind::from_path(&path);
                RomEntry {
                    path,
                    title,
                    size_bytes,
                    console,
                }
            })
            .collect();
    }

    fn filtered_roms(&self) -> Vec<RomEntry> {
        let query = self.search_query.to_lowercase();
        let mut list: Vec<RomEntry> = self
            .library_roms
            .iter()
            .filter(|entry| {
                if !query.is_empty() && !entry.title.to_lowercase().contains(&query) {
                    return false;
                }
                match self.platform_filter {
                    PlatformFilter::AllGames => true,
                    PlatformFilter::GameBoyDmg => entry.console == ConsoleKind::GameBoyDmg,
                    PlatformFilter::GameBoyAdvance => entry.console == ConsoleKind::GameBoyAdvance,
                    PlatformFilter::Snes => entry.console == ConsoleKind::Snes,
                    PlatformFilter::Ps1 => entry.console == ConsoleKind::Ps1,
                    PlatformFilter::N64 => entry.console == ConsoleKind::N64,
                    PlatformFilter::RecentPlayed => {
                        self.config.recent_roms.iter().any(|p| p == &entry.path)
                    }
                    PlatformFilter::Favorites => self.config.is_favorite(&entry.path),
                }
            })
            .cloned()
            .collect();

        match self.sort_mode {
            SortMode::NameAsc => list.sort_by(|a, b| a.title.cmp(&b.title)),
            SortMode::RecentFirst => {
                list.sort_by_key(|entry| {
                    self.config
                        .recent_roms
                        .iter()
                        .position(|p| p == &entry.path)
                        .unwrap_or(usize::MAX)
                });
            }
        }
        list
    }

    fn launch_rom(&mut self, path: &Path) {
        let console = ConsoleKind::from_path(path);
        if console == ConsoleKind::Ps1 {
            self.launch_ps1(path);
            return;
        }
        let loaded = fs::read(path)
            .map_err(|error| format!("Erro ao ler '{}': {error}", path.display()))
            .and_then(|bytes| {
                // Libretro has one active instance. Reuse it when switching
                // between GBA titles while compatibility mode is enabled.
                if console == ConsoleKind::GameBoyAdvance && self.active_console == console
                    && crate::mgba_library().is_some()
                {
                    self.core.load_rom(&bytes)?;
                } else {
                    let mut next_core: Box<dyn EmulatorCore> = match console {
                        ConsoleKind::GameBoyDmg => Box::new(GameBoy::new()),
                        ConsoleKind::GameBoyAdvance => crate::gba_core(true)?,
                        ConsoleKind::Snes => Box::new(Snes::new()),
                        ConsoleKind::N64 => Box::new(N64::default()),
                        ConsoleKind::Ps1 => unreachable!("PS1 uses a dedicated window"),
                    };
                    next_core.load_rom(&bytes)?;
                    self.core = next_core;
                }
                Ok(bytes.len())
            });

        match loaded {
            Ok(size) => {
                self.active_console = console;
                self.texture = None;
                self.rom_size_bytes = size;
                self.rom_path = Some(path.to_path_buf());
                self.selected_rom = Some(path.to_path_buf());
                self.rom_loaded = true;
                self.running = true;
                self.in_game = true;
                self.error_message = None;
                self.state_feedback = None;
                self.frame_accumulator = 0.0;
                self.fps_sample_time = 0.0;
                self.fps_sample_frames = 0;
                self.fps_estimate = 0.0;
                self.audio.configure_main_console(console == ConsoleKind::N64);
                self.config.add_recent_rom(path);
                self.refresh_library();
                self.last_tick = Instant::now();
            }
            Err(error) => self.error_message = Some(error),
        }
    }

    fn ps1_bios_path(&self, disc: Option<&Path>) -> Option<PathBuf> {
        let is_bios = |path: &Path| {
            fs::metadata(path).is_ok_and(|info| info.is_file() && info.len() == 512 * 1024)
        };
        if let Some(path) = self.config.ps1_bios.as_ref().filter(|path| is_bios(path)) {
            return Some(path.clone());
        }

        let location = "BIOS/openbios.bin";
        let library = self.config.roms_folder.iter().flat_map(|root| {
            [root.join("PS1").join(location), root.join(location)]
        });
        let disc_folder = disc.into_iter().flat_map(Path::ancestors)
            .find(|folder| folder.file_name().is_some_and(|name| name.eq_ignore_ascii_case("PS1")))
            .map(|folder| folder.join(location));
        library.chain(disc_folder).find(|path| is_bios(path))
    }

    fn choose_ps1_bios(&mut self) -> bool {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Escolher BIOS do PlayStation")
            .add_filter("BIOS do PS1", &["bin", "rom"])
            .pick_file()
        else {
            return false;
        };
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() && metadata.len() == 512 * 1024 => {
                self.config.ps1_bios = Some(path);
                self.config.save();
                self.error_message = None;
                true
            }
            _ => {
                self.error_message = Some("Escolha um arquivo de BIOS de PS1 de 512 KiB.".into());
                false
            }
        }
    }

    fn launch_ps1(&mut self, path: &Path) {
        self.error_message = None;
        let bios = match self.ps1_bios_path(Some(path)) {
            Some(bios) => bios,
            None if self.choose_ps1_bios() => {
                let Some(bios) = self.ps1_bios_path(Some(path)) else { return };
                bios
            }
            None => {
                if self.error_message.is_none() {
                    self.error_message = Some("Para iniciar o PS1, coloque openbios.bin em PS1/BIOS na biblioteca ou escolha a BIOS em Configurações.".into());
                }
                return;
            }
        };
        if let Err(error) = emu_ps1::disc::Disc::open(path) {
            self.error_message = Some(format!("Não foi possível abrir o disco do PS1: {error}"));
            return;
        }
        let child = std::env::current_exe().and_then(|exe| {
            Command::new(exe).arg("--ps1").arg(&bios).arg(path).spawn()
        });
        match child {
            Ok(child) => {
                self.ps1_window = Some(child);
                self.selected_rom = Some(path.to_path_buf());
                self.audio.clear();
                self.config.add_recent_rom(path);
                self.refresh_library();
            }
            Err(error) => self.error_message = Some(format!("Não foi possível abrir o PS1: {error}")),
        }
    }

    fn open_rom_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Jogos", &["gb", "gba", "sfc", "smc", "cue", "z64"])
            .add_filter("Game Boy", &["gb"])
            .add_filter("Game Boy Advance", &["gba"])
            .add_filter("Super Nintendo", &["sfc", "smc"])
            .add_filter("Nintendo 64", &["z64"])
            .add_filter("PlayStation", &["cue"]);
        if let Some(folder) = &self.config.roms_folder {
            dialog = dialog.set_directory(folder);
        }
        if let Some(path) = dialog.pick_file() {
            self.launch_rom(&path);
        }
    }

    fn choose_folder_dialog(&mut self) {
        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
            self.config.roms_folder = Some(folder);
            self.config.save();
            self.refresh_library();
        }
    }

    fn step_emulation(&mut self, ctx: &egui::Context) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;

        if !self.in_game || !self.rom_loaded || !self.running {
            return false;
        }

        let joypad = self.read_joypad(ctx);
        self.core.set_joypad(joypad);
        if self.active_console == ConsoleKind::N64 {
            use egui::Key;
            use gilrs::Axis;
            let [x, y, c_x, c_y] = if self.capturing_key.is_some() {
                [0.0; 4]
            } else {
                self.player_gamepad().map_or([0.0; 4], |pad| {
                    [Axis::LeftStickX, Axis::LeftStickY, Axis::RightStickX, Axis::RightStickY]
                        .map(|axis| pad.value(axis))
                })
            };
            let c_buttons = ctx.input(|input| {
                [(Key::I, c_y), (Key::K, -c_y), (Key::J, -c_x), (Key::L, c_x)]
                    .map(|(key, axis)| self.capturing_key.is_none() && (axis > 0.5 || input.key_down(key)))
            });
            self.core.set_analog_stick(x, y);
            self.core.set_auxiliary_directions(c_buttons);
        }

        let speed = if self.fast_forward { 2.0 } else { 1.0 };
        let frame_duration = match self.active_console {
            ConsoleKind::GameBoyDmg => DMG_FRAME_DURATION_SECS,
            ConsoleKind::Snes => NTSC_FRAME_DURATION_SECS,
            ConsoleKind::GameBoyAdvance | ConsoleKind::N64 => self.core.frame_duration_secs(),
            ConsoleKind::Ps1 => unreachable!("PS1 uses its own frame scheduler"),
        };
        const MAX_STEPS: u32 = 4;
        self.frame_accumulator = (self.frame_accumulator + dt * speed)
            .min(frame_duration * f64::from(MAX_STEPS));

        let mut steps = 0;
        while self.frame_accumulator >= frame_duration && steps < MAX_STEPS {
            self.core.step_frame();
            let _ = self.core.take_serial_output();
            let samples = self.core.take_audio_samples();
            self.audio.push_samples(&samples);
            self.frame_accumulator -= frame_duration;
            steps += 1;
            if let Some(error) = self.core.runtime_error() {
                self.error_message = Some(error.to_owned());
                self.running = false;
                break;
            }
        }

        self.fps_sample_time += dt;
        self.fps_sample_frames += steps;
        if self.fps_sample_time >= 0.25 {
            self.fps_estimate = (f64::from(self.fps_sample_frames) / self.fps_sample_time) as f32;
            self.fps_sample_frames = 0;
            self.fps_sample_time = 0.0;
        }

        ctx.request_repaint();
        steps > 0
    }

    fn player_gamepad(&self) -> Option<gilrs::Gamepad<'_>> {
        let pads = self.gamepads.as_ref()?;
        self.active_gamepad
            .and_then(|id| pads.connected_gamepad(id))
            .or_else(|| pads.gamepads().next().map(|(_, pad)| pad))
    }

    fn poll_gamepads(&mut self, ctx: &egui::Context) {
        use gilrs::{Axis, EventType};

        self.gamepad_presses.clear();
        if ctx.input(|input| input.events.iter().any(|event| {
            matches!(event, egui::Event::Key { pressed: true, .. })
        })) {
            self.shortcut_gamepad = None;
        }
        let Some(gamepads) = &mut self.gamepads else { return; };
        if self.big_picture.enabled && !self.in_game {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        while let Some(event) = gamepads.next_event() {
            match event.event {
                EventType::ButtonPressed(button, _) => {
                    self.shortcut_gamepad = Some(event.id);
                    self.active_gamepad = Some(event.id);
                    self.gamepad_presses.push(button);
                }
                EventType::AxisChanged(Axis::LeftStickX | Axis::LeftStickY, value, _)
                    if value.abs() > 0.5 =>
                {
                    self.active_gamepad = Some(event.id);
                }
                EventType::Disconnected => {
                    if self.active_gamepad == Some(event.id) {
                        self.active_gamepad = None;
                    }
                    if self.shortcut_gamepad == Some(event.id) {
                        self.shortcut_gamepad = None;
                    }
                }
                _ => {}
            }
        }
    }

    fn read_joypad(&self, ctx: &egui::Context) -> JoypadState {
        if self.capturing_key.is_some() {
            return JoypadState::default();
        }
        use gilrs::{Axis, Button};

        let pad = self.player_gamepad();
        let pressed = |button| pad.as_ref().is_some_and(|pad| pad.is_pressed(button));
        let axis = |axis| pad.as_ref().map_or(0.0, |pad| pad.value(axis));
        let x = axis(Axis::LeftStickX);
        let y = axis(Axis::LeftStickY);
        let (a, b) = match self.active_console {
            ConsoleKind::GameBoyDmg | ConsoleKind::GameBoyAdvance => (Button::South, Button::West),
            ConsoleKind::Snes | ConsoleKind::Ps1 | ConsoleKind::N64 => (Button::East, Button::South),
        };

        let n64 = self.active_console == ConsoleKind::N64;
        ctx.input(|i| {
            let down = |btn: ControlButton| -> bool {
                self.config
                    .key_bindings
                    .egui_key(btn)
                    .is_some_and(|k| i.key_down(k))
            };
            JoypadState {
                up: down(ControlButton::Up) || pressed(Button::DPadUp) || (!n64 && y > 0.5),
                down: down(ControlButton::Down) || pressed(Button::DPadDown) || (!n64 && y < -0.5),
                left: down(ControlButton::Left) || pressed(Button::DPadLeft) || (!n64 && x < -0.5),
                right: down(ControlButton::Right) || pressed(Button::DPadRight) || (!n64 && x > 0.5),
                a: down(ControlButton::A) || pressed(a),
                b: down(ControlButton::B) || pressed(b) || (self.active_console == ConsoleKind::GameBoyDmg && pressed(Button::East)),
                x: pressed(Button::North) || (n64 && (pressed(Button::LeftTrigger2) || i.key_down(egui::Key::C))),
                y: pressed(Button::West),
                l: pressed(Button::LeftTrigger) || (n64 && i.key_down(egui::Key::Q)),
                r: pressed(Button::RightTrigger) || (n64 && i.key_down(egui::Key::E)),
                start: down(ControlButton::Start) || pressed(Button::Start),
                select: down(ControlButton::Select) || i.modifiers.shift || pressed(Button::Select),
            }
        })
    }

    fn handle_key_capture(&mut self, ctx: &egui::Context) {
        let Some(target) = self.capturing_key else {
            return;
        };

        let pressed = ctx.input(|i| {
            for event in &i.events {
                if let egui::Event::Key {
                    key, pressed: true, ..
                } = event
                {
                    return Some(*key);
                }
            }
            None
        });

        if let Some(key) = pressed {
            if key != egui::Key::Escape {
                self.config.key_bindings.set(target, key);
                self.config.save();
            }
            self.capturing_key = None;
        }
    }

    fn update_framebuffer_texture(&mut self, ctx: &egui::Context, frame_ready: bool) {
        if !self.in_game {
            return;
        }
        let settings = (self.config.palette, self.config.filter);
        if !frame_ready && self.texture.is_some() && self.texture_settings == settings {
            return;
        }
        self.texture_settings = settings;
        let spec = self.core.video_spec();
        let width = spec.width as usize;
        let height = spec.height as usize;
        let raw = self.core.framebuffer_rgba();
        let shades = self.config.palette.shades();

        let remapped_buf;
        let pixels: &[u8] =
            if self.active_console == ConsoleKind::GameBoyDmg && self.config.palette != DmgPalette::DmgClassic {
                let mut remapped = Vec::with_capacity(width * height * RGBA_BYTES_PER_PIXEL);
                for px in raw.chunks_exact(RGBA_BYTES_PER_PIXEL) {
                    let shade_idx = match px[0] {
                        0xE0 => 0,
                        0x88 => 1,
                        0x34 => 2,
                        _ => 3,
                    };
                    remapped.extend_from_slice(&shades[shade_idx]);
                }
                remapped_buf = remapped;
                &remapped_buf
            } else {
                raw
            };

        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], pixels);
        let options = self.config.filter.egui_options();
        match &mut self.texture {
            Some(tex) => tex.set(image, options),
            None => {
                self.texture = Some(ctx.load_texture("gb_framebuffer", image, options));
            }
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, enabled: bool) {
        if self.fullscreen != enabled {
            self.fullscreen = enabled;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(enabled));
        }
    }

    fn return_to_hub(&mut self, ctx: &egui::Context) {
        self.in_game = false;
        self.running = false;
        self.state_feedback = None;
        self.audio.clear();
        self.set_fullscreen(ctx, self.big_picture.enabled);
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if !self.in_game || self.capturing_key.is_some() {
            return;
        }
        let (f11_pressed, esc_pressed) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::F11),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if esc_pressed && self.big_picture.enabled {
            self.return_to_hub(ctx);
            return;
        }
        if f11_pressed {
            self.set_fullscreen(ctx, !self.fullscreen);
        } else if esc_pressed && self.fullscreen {
            self.set_fullscreen(ctx, false);
        }

        if self.core.save_state_id().is_some() {
            let action = ctx.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::Key { key: egui::Key::F5, pressed: true, repeat: false, .. } => Some(true),
                    egui::Event::Key { key: egui::Key::F8, pressed: true, repeat: false, .. } => Some(false),
                    _ => None,
                })
            });
            if let Some(save) = action {
                self.change_game_state(ctx, save);
            }
        }
    }

    fn change_game_state(&mut self, ctx: &egui::Context, save: bool) {
        let Some(id) = self.core.save_state_id() else {
            return;
        };
        let path = game_state::slot_path(id);
        let result = if save {
            self.core.save_state().and_then(|bytes| {
                game_state::save(&path, &bytes)
                    .map_err(|err| format!("Falha ao salvar o estado ({err})."))
            })
        } else {
            game_state::load(&path)
                .map_err(|err| match err.kind() {
                    std::io::ErrorKind::NotFound => "Ainda não há estado salvo para este jogo.".into(),
                    _ => format!("Falha ao ler o estado ({err})."),
                })
                .and_then(|bytes| self.core.load_state(&bytes))
                .map(|()| {
                    self.texture = None;
                    self.frame_accumulator = 0.0;
                    self.audio.clear();
                })
        };

        let now = Instant::now();
        self.last_tick = now;
        self.state_feedback = Some(match result {
            Ok(()) if save => ("Estado salvo.".into(), true, now),
            Ok(()) => ("Estado carregado.".into(), true, now),
            Err(err) => (err, false, now),
        });
        ctx.request_repaint();
    }

    fn draw_state_menu(&mut self, ui: &mut egui::Ui) {
        if self.core.save_state_id().is_none() {
            return;
        }
        ui.menu_button("Estado", |ui| {
            if ui.button("Salvar estado (F5)").on_hover_text("Substitui o estado salvo desta ROM").clicked() {
                self.change_game_state(ui.ctx(), true);
                ui.close_menu();
            }
            if ui.button("Carregar estado (F8)").clicked() {
                self.change_game_state(ui.ctx(), false);
                ui.close_menu();
            }
        });
    }

    fn draw_state_feedback(&self, ctx: &egui::Context) {
        let Some((message, success, time)) = &self.state_feedback else {
            return;
        };
        let Some(remaining) = Duration::from_secs(4).checked_sub(time.elapsed()) else {
            return;
        };
        ctx.request_repaint_after(remaining);
        egui::Area::new(egui::Id::new("game_state_feedback"))
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -18.0))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let color = if *success { TEXT_PRIMARY } else { ACCENT_LIGHT };
                    ui.label(RichText::new(message).color(color));
                });
            });
    }

    fn draw_top_nav(&mut self, ctx: &egui::Context) {
        if self.in_game && self.fullscreen {
            return;
        }
        egui::TopBottomPanel::top("top_nav")
            .exact_height(54.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(16.0, 8.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if let Some(icon) = &self.app_icon {
                        ui.image((icon.id(), Vec2::new(30.0, 30.0)));
                    }
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("EMU-CORE")
                                .strong()
                                .size(14.5)
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new("EMULATION HUB | v1.0")
                                .size(9.5)
                                .color(TEXT_MUTED),
                        );
                    });

                    ui.add_space(28.0);
                    if !self.in_game && ui.button("Big Picture (F11)").clicked() {
                        self.toggle_big_picture(ctx);
                    }

                    if self.in_game {
                        if ui
                            .add_sized(
                                [120.0, 30.0],
                                egui::Button::new("< Back to Hub")
                                    .fill(BG_CARD)
                                    .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.return_to_hub(ctx);
                        }

                        ui.add_space(10.0);
                        let play_fill = if self.running { ACCENT_GREEN } else { BG_CARD };
                        let play_fg = if self.running {
                            ACCENT_GREEN_TEXT
                        } else {
                            TEXT_PRIMARY
                        };
                        if ui
                            .add_sized(
                                [52.0, 30.0],
                                egui::Button::new(RichText::new("Play").color(play_fg))
                                    .fill(play_fill)
                                    .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.running = true;
                        }
                        if ui
                            .add_sized(
                                [58.0, 30.0],
                                egui::Button::new("Pause")
                                    .fill(BG_CARD)
                                    .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.running = false;
                            self.audio.clear();
                        }
                        if ui
                            .add_sized(
                                [56.0, 30.0],
                                egui::Button::new("Reset")
                                    .fill(BG_CARD)
                                    .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.core.reset();
                            self.texture = None;
                            self.audio.clear();
                            ctx.request_repaint();
                        }
                        let speed_lbl = if self.fast_forward { "2x" } else { "1x" };
                        self.draw_state_menu(ui);
                        if ui
                            .add_sized(
                                [36.0, 30.0],
                                egui::Button::new(speed_lbl)
                                    .fill(BG_CARD)
                                    .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.fast_forward = !self.fast_forward;
                        }

                        if ui
                            .add_sized(
                                [116.0, 30.0],
                                egui::Button::new("Fullscreen (F11)")
                                    .fill(BG_CARD)
                                    .rounding(Rounding::same(6.0)),
                            )
                            .on_hover_text("Alternar tela cheia (F11)")
                            .clicked()
                        {
                            self.set_fullscreen(ctx, !self.fullscreen);
                        }

                        ui.add_space(8.0);
                        ui.label(RichText::new("Vol").size(11.5).color(TEXT_MUTED));
                        let slider = egui::Slider::new(&mut self.config.volume, 0.0..=1.0)
                            .show_value(false)
                            .trailing_fill(true);
                        if ui.add_sized([80.0, 18.0], slider).changed() {
                            self.audio.set_volume(self.config.volume);
                            self.config.save();
                        }
                    } else {
                        for (tab, label) in [
                            (HubTab::Library, "LIBRARY"),
                            (HubTab::Cores, "CORES"),
                            (HubTab::Controllers, "CONTROLLERS"),
                            (HubTab::Settings, "SETTINGS"),
                        ] {
                            let active = self.active_tab == tab;
                            let fill = if active { BG_CARD } else { Color32::TRANSPARENT };
                            let fg = if active { TEXT_PRIMARY } else { TEXT_MUTED };
                            let stroke = if active {
                                Stroke::new(1.0_f32, BORDER_SUBTLE)
                            } else {
                                Stroke::NONE
                            };
                            if ui
                                .add_sized(
                                    [104.0, 30.0],
                                    egui::Button::new(RichText::new(label).size(11.5).strong().color(fg))
                                        .fill(fill)
                                        .stroke(stroke)
                                        .rounding(Rounding::same(6.0)),
                                )
                                .clicked()
                            {
                                self.active_tab = tab;
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_sized(
                                [62.0, 30.0],
                                egui::Button::new("Pasta")
                                    .fill(BG_CARD)
                                    .rounding(Rounding::same(6.0)),
                            )
                            .on_hover_text("Escolher a pasta da biblioteca")
                            .clicked()
                        {
                            self.choose_folder_dialog();
                        }

                        ui.add_sized(
                            [180.0, 28.0],
                            egui::TextEdit::singleline(&mut self.search_query)
                                .hint_text("Buscar jogos…"),
                        );

                        let add_btn = egui::Button::new(
                            RichText::new("Abrir ROM…")
                                .strong()
                                .size(12.0)
                                .color(ACCENT_GREEN_TEXT),
                        )
                        .fill(ACCENT_GREEN)
                        .rounding(Rounding::same(6.0));
                        if ui.add_sized([142.0, 30.0], add_btn).clicked() {
                            self.open_rom_dialog();
                        }
                    });
                });
            });
    }

    fn draw_left_sidebar(&mut self, ctx: &egui::Context) {
        if self.in_game {
            return;
        }

        egui::SidePanel::left("hub_sidebar")
            .exact_width(235.0)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::same(14.0)),
            )
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("PLATFORMS")
                        .size(11.0)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(8.0);

                let total_count = self.library_roms.len();
                let dmg_count = self
                    .library_roms
                    .iter()
                    .filter(|e| e.console == ConsoleKind::GameBoyDmg)
                    .count();
                let gba_count = self.library_roms.iter()
                    .filter(|rom| rom.console == ConsoleKind::GameBoyAdvance)
                    .count();
                let snes_count = self
                    .library_roms
                    .iter()
                    .filter(|e| e.console == ConsoleKind::Snes)
                    .count();

                if self.platform_button(
                    ui,
                    "pf_all",
                    "[+]",
                    "All Games",
                    Some(&total_count.to_string()),
                    None,
                    self.platform_filter == PlatformFilter::AllGames,
                ) {
                    self.platform_filter = PlatformFilter::AllGames;
                    self.active_tab = HubTab::Library;
                }

                if self.platform_button(
                    ui,
                    "pf_dmg",
                    "[GB]",
                    "Game Boy (DMG)",
                    Some(&dmg_count.to_string()),
                    None,
                    self.platform_filter == PlatformFilter::GameBoyDmg,
                ) {
                    self.platform_filter = PlatformFilter::GameBoyDmg;
                    self.active_tab = HubTab::Library;
                }

                if self.platform_button(
                    ui,
                    "pf_gba",
                    "[GBA]",
                    "Game Boy Advance",
                    Some(&gba_count.to_string()),
                    None,
                    self.platform_filter == PlatformFilter::GameBoyAdvance,
                ) {
                    self.platform_filter = PlatformFilter::GameBoyAdvance;
                    self.active_tab = HubTab::Library;
                }

                if self.platform_button(
                    ui,
                    "pf_snes",
                    "[SN]",
                    "Super Nintendo (SNES)",
                    Some(&snes_count.to_string()),
                    None,
                    self.platform_filter == PlatformFilter::Snes,
                ) {
                    self.platform_filter = PlatformFilter::Snes;
                    self.active_tab = HubTab::Library;
                }

                let ps1_count = self.library_roms.iter().filter(|rom| rom.console == ConsoleKind::Ps1).count();
                if self.platform_button(
                    ui, "pf_ps1", "[PS]", "PlayStation (PS1)", Some(&ps1_count.to_string()),
                    None, self.platform_filter == PlatformFilter::Ps1,
                ) {
                    self.platform_filter = PlatformFilter::Ps1;
                    self.active_tab = HubTab::Library;
                }

                let n64_count = self.library_roms.iter().filter(|rom| rom.console == ConsoleKind::N64).count();
                if self.platform_button(
                    ui, "pf_n64", "[64]", "Nintendo 64", Some(&n64_count.to_string()),
                    None, self.platform_filter == PlatformFilter::N64,
                ) {
                    self.platform_filter = PlatformFilter::N64;
                    self.active_tab = HubTab::Library;
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                if self.platform_button(
                    ui,
                    "pf_recent",
                    ">>",
                    "Recent Played",
                    Some(&self.config.recent_roms.len().to_string()),
                    None,
                    self.platform_filter == PlatformFilter::RecentPlayed,
                ) {
                    self.platform_filter = PlatformFilter::RecentPlayed;
                    self.active_tab = HubTab::Library;
                }

                if self.platform_button(
                    ui,
                    "pf_fav",
                    "★",
                    "Favoritos",
                    Some(&self.config.favorites.len().to_string()),
                    None,
                    self.platform_filter == PlatformFilter::Favorites,
                ) {
                    self.platform_filter = PlatformFilter::Favorites;
                    self.active_tab = HubTab::Library;
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    egui::Frame::none()
                        .fill(BG_CARD)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(Margin::same(10.0))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new("SYSTEM STATUS")
                                        .size(10.5)
                                        .strong()
                                        .color(TEXT_MUTED),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Core: DMG active")
                                        .size(11.5)
                                        .color(TEXT_PRIMARY),
                                );
                                ui.label(
                                    RichText::new("Controller: Keyboard ready")
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                                ui.label(
                                    RichText::new("Audio: 44.1 kHz | Memory: OK")
                                        .size(11.5)
                                        .color(BADGE_TEAL_FG),
                                );
                            });
                        });
                });
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn platform_button(
        &self,
        ui: &mut egui::Ui,
        id_salt: &str,
        icon: &str,
        title: &str,
        count: Option<&str>,
        badge: Option<&str>,
        active: bool,
    ) -> bool {
        let fill = if active { BG_SELECTED } else { Color32::TRANSPARENT };
        let stroke = if active {
            Stroke::new(1.0_f32, ACCENT_GREEN)
        } else {
            Stroke::NONE
        };
        let fg = if active { TEXT_PRIMARY } else { TEXT_MUTED };

        let resp = egui::Frame::none()
            .fill(fill)
            .stroke(stroke)
            .rounding(Rounding::same(6.0))
            .inner_margin(Margin::symmetric(8.0, 7.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if icon == "★" {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        paint_star(ui.painter(), rect.center(), 6.5, FAVORITE_GOLD, true);
                        ui.label(RichText::new(title).size(12.5).color(fg));
                    } else {
                        ui.label(RichText::new(format!("{icon}  {title}")).size(12.5).color(fg));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(c) = count {
                            ui.label(RichText::new(c).size(11.5).color(TEXT_MUTED));
                        }
                        if let Some(b) = badge {
                            ui.label(RichText::new(b).size(10.0).color(BADGE_TEAL_FG));
                        }
                    });
                });
            })
            .response
            .interact(Sense::click());
        let _ = id_salt;
        resp.clicked()
    }

    fn draw_hub_bottom_bar(&mut self, ctx: &egui::Context) {
        if self.in_game {
            if self.fullscreen {
                return;
            }
            egui::TopBottomPanel::bottom("play_status")
                .exact_height(28.0)
                .frame(
                    egui::Frame::none()
                        .fill(BG_PANEL)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .inner_margin(Margin::symmetric(14.0, 4.0)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_centered(|ui| {
                        let rom_name = self
                            .rom_path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("No ROM");
                        ui.label(
                            RichText::new(format!(
                                "{}   |   Core: {}   |   ROM Size: {} KB",
                                rom_name,
                                self.active_console.label(),
                                self.rom_size_bytes / 1024
                            ))
                            .size(11.5)
                            .color(TEXT_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let status = if self.running { "Running" } else { "Paused" };
                            ui.label(
                                RichText::new(format!(
                                    "{} | {:.1} FPS  |  Audio: 44.1 kHz  |  CPU: 4.19 MHz",
                                    status, self.fps_estimate
                                ))
                                .size(11.5)
                                .color(TEXT_MUTED),
                            );
                        });
                    });
                });
            return;
        }

        let Some(selected_path) = self.selected_rom.clone() else {
            return;
        };
        let selected_name = selected_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Selected ROM")
            .to_string();
        let size_kb = fs::metadata(&selected_path)
            .map(|m| m.len() / 1024)
            .unwrap_or(0);

        let selected_console = ConsoleKind::from_path(&selected_path);
        egui::TopBottomPanel::bottom("hub_footer")
            .exact_height(64.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(16.0, 10.0)),
            )
            .show(ctx, |ui| {
                    ui.horizontal_centered(|ui| {
                        let thumb_tex = self
                            .cover_textures
                            .get(&selected_path)
                            .and_then(|o| o.as_ref());
                        draw_mini_cart_thumb(ui, selected_console, thumb_tex);
                        ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 360.0).max(160.0));
                        ui.add(
                            egui::Label::new(
                                RichText::new(&selected_name)
                                    .strong()
                                    .size(14.0)
                                    .color(TEXT_PRIMARY),
                            )
                            .truncate(),
                        );
                        ui.label(
                            RichText::new(format!("{}  |  {}", selected_console.label(), selected_console.media_label(size_kb)))
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if ui
                                    .add_sized(
                                        [92.0, 30.0],
                                        egui::Button::new("Input Map")
                                            .fill(BG_CARD)
                                            .rounding(Rounding::same(6.0)),
                                    )
                                    .clicked()
                                {
                                    self.active_tab = HubTab::Controllers;
                                }
                                if ui
                                    .add_sized(
                                        [82.0, 30.0],
                                        egui::Button::new("Options")
                                            .fill(BG_CARD)
                                            .rounding(Rounding::same(6.0)),
                                    )
                                    .clicked()
                                {
                                    self.active_tab = HubTab::Settings;
                                }
                                let launch_btn = egui::Button::new(
                                    RichText::new("Launch Core")
                                        .strong()
                                        .color(ACCENT_GREEN_TEXT),
                                )
                                .fill(ACCENT_GREEN)
                                .rounding(Rounding::same(6.0));
                                if ui.add_sized([118.0, 30.0], launch_btn).clicked() {
                                    self.launch_rom(&selected_path);
                                }
                            });
                            ui.label(
                                RichText::new(format!("Engine: {} | 60 FPS target", selected_console.engine_label()))
                                    .size(10.5)
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                });
            });
    }

    fn draw_center_content(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_CANVAS)
                    .inner_margin(Margin::same(18.0)),
            )
            .show(ctx, |ui| {
                if let Some(err) = &self.error_message {
                    ui.label(RichText::new(err).color(Color32::from_rgb(0xFF, 0x6B, 0x6B)));
                    ui.add_space(6.0);
                }

                if self.in_game {
                    self.draw_playing_viewport(ctx, ui);
                    return;
                }

                match self.active_tab {
                    HubTab::Library => self.draw_library_tab(ui),
                    HubTab::Cores => self.draw_cores_tab(ui),
                    HubTab::Controllers => self.draw_controllers_tab(ui),
                    HubTab::Settings => self.draw_settings_tab(ui),
                }
            });
    }

    fn draw_library_tab(&mut self, ui: &mut egui::Ui) {
        let roms = self.filtered_roms();
        let header_title = match self.platform_filter {
            PlatformFilter::GameBoyAdvance => "Game Boy Advance",
            PlatformFilter::AllGames => "Biblioteca",
            PlatformFilter::GameBoyDmg => "Game Boy",
            PlatformFilter::Snes => "Super Nintendo",
            PlatformFilter::Ps1 => "PlayStation",
            PlatformFilter::N64 => "Nintendo 64",
            PlatformFilter::RecentPlayed => "Jogos recentes",
            PlatformFilter::Favorites => "Favoritos",
        };

        ui.label(RichText::new(header_title).strong().size(27.0).color(TEXT_PRIMARY));
        let count = roms.len();
        let count_label = if count == 1 { "1 jogo".to_owned() } else { format!("{count} jogos") };
        ui.label(RichText::new(count_label).size(13.0).color(TEXT_MUTED));
        ui.add_space(12.0);

        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.grid_view, true, "Grade");
            ui.selectable_value(&mut self.grid_view, false, "Lista");
            ui.separator();
            ui.label(RichText::new("Ordenar por").color(TEXT_MUTED));
            egui::ComboBox::from_id_salt("sort_combo")
                .selected_text(match self.sort_mode {
                    SortMode::NameAsc => "Nome",
                    SortMode::RecentFirst => "Mais recentes",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.sort_mode, SortMode::NameAsc, "Nome");
                    ui.selectable_value(&mut self.sort_mode, SortMode::RecentFirst, "Mais recentes");
                });
        });
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(12.0);

        if roms.is_empty() {
            let empty_library = self.library_roms.is_empty();
            egui::Frame::none()
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .rounding(Rounding::same(10.0))
                .inner_margin(Margin::same(22.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.heading(if empty_library { "Sua biblioteca está vazia" } else { "Nenhum jogo neste filtro" });
                    ui.add_space(6.0);
                    if empty_library {
                        ui.label(RichText::new("Escolha a pasta da sua biblioteca. Os jogos de Game Boy, SNES, PlayStation e Nintendo 64 podem ficar em subpastas por console.").color(TEXT_MUTED));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui.button("Escolher pasta").clicked() {
                                self.choose_folder_dialog();
                            }
                            if ui.button("Abrir ROM").clicked() {
                                self.open_rom_dialog();
                            }
                        });
                    } else {
                        if self.platform_filter == PlatformFilter::Favorites && self.search_query.is_empty() {
                            ui.label(RichText::new("Clique na estrela ao lado de um jogo para adicioná-lo aos favoritos.").color(TEXT_MUTED));
                            ui.add_space(8.0);
                        }
                        if ui.button("Mostrar todos os jogos").clicked() {
                            self.search_query.clear();
                            self.platform_filter = PlatformFilter::AllGames;
                        }
                    }
                });
            return;
        }

        let mut to_launch: Option<PathBuf> = None;
        let mut to_toggle_fav: Option<PathBuf> = None;
        self.ensure_next_cover(ui.ctx());

        egui::ScrollArea::vertical().show(ui, |ui| {
            if !self.grid_view {
                for entry in &roms {
                    let selected = self.selected_rom.as_ref() == Some(&entry.path);
                    let stroke = if selected {
                        Stroke::new(1.2_f32, ACCENT_GREEN)
                    } else {
                        Stroke::new(1.0_f32, BORDER_SUBTLE)
                    };
                    egui::Frame::none()
                        .fill(BG_CARD)
                        .stroke(stroke)
                        .rounding(Rounding::same(6.0))
                        .inner_margin(Margin::symmetric(12.0, 8.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui
                                    .selectable_label(selected, RichText::new(&entry.title).strong())
                                    .clicked()
                                {
                                    self.selected_rom = Some(entry.path.clone());
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Play")
                                                        .color(ACCENT_GREEN_TEXT),
                                                )
                                                .fill(ACCENT_GREEN),
                                            )
                                            .clicked()
                                        {
                                            to_launch = Some(entry.path.clone());
                                        }
                                        let fav = self.config.is_favorite(&entry.path);
                                        if favorite_button(ui, fav).clicked() {
                                            to_toggle_fav = Some(entry.path.clone());
                                        }
                                        ui.label(
                                            RichText::new(entry.console.media_label((entry.size_bytes / 1024) as u64))
                                            .color(TEXT_MUTED),
                                        );
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }
            } else {
                let spacing = 14.0_f32;
                let available = ui.available_width();
                let cols = (((available + spacing) / (205.0 + spacing)).floor() as usize).clamp(1, 5);
                let card_w = (available - (cols as f32 - 1.0) * spacing) / cols as f32;
                let inner_w = (card_w - 28.0).max(0.0);

                for row in roms.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = spacing;
                        for entry in row {
                            let selected = self.selected_rom.as_ref() == Some(&entry.path);
                            let border = if selected {
                                ACCENT_GREEN
                            } else {
                                BORDER_SUBTLE
                            };
                            let frame_resp = egui::Frame::none()
                                .fill(BG_CARD)
                                .stroke(Stroke::new(1.5_f32, border))
                                .rounding(Rounding::same(10.0))
                                .inner_margin(Margin::same(12.0))
                                .show(ui, |ui| {
                                    ui.vertical(|ui| {
                                        ui.set_width(inner_w);
                                        let art_size = Vec2::new(inner_w, (inner_w * 0.85).clamp(115.0, 165.0));
                                        let (art_rect, art_resp) =
                                            ui.allocate_exact_size(art_size, Sense::click());
                                        let cover_tex = self
                                            .cover_textures
                                            .get(&entry.path)
                                            .and_then(|o| o.as_ref());
                                        draw_cartridge_art(
                                            ui,
                                            art_rect,
                                            &entry.title,
                                            entry.console,
                                            selected,
                                            cover_tex,
                                        );

                                        if art_resp.clicked() {
                                            self.selected_rom = Some(entry.path.clone());
                                        }
                                        if art_resp.double_clicked() {
                                            to_launch = Some(entry.path.clone());
                                        }

                                        ui.add_space(8.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&entry.title)
                                                    .strong()
                                                    .size(13.5)
                                                    .color(TEXT_PRIMARY),
                                            )
                                            .truncate(),
                                        ).on_hover_text(&entry.title);
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            egui::Frame::none()
                                                .fill(BG_PANEL)
                                                .rounding(Rounding::same(4.0))
                                                .inner_margin(Margin::symmetric(6.0, 2.0))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{} | {}",
                                                            entry.console.short_tag(),
                                                            entry.console.media_label((entry.size_bytes / 1024) as u64)
                                                        ))
                                                        .size(10.5)
                                                        .color(TEXT_MUTED),
                                                    );
                                                });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let fav = self.config.is_favorite(&entry.path);
                                                    if favorite_button(ui, fav).clicked()
                                                    {
                                                        to_toggle_fav = Some(entry.path.clone());
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(6.0);
                                        if ui.add_sized(
                                            [inner_w, 28.0],
                                            egui::Button::new("Jogar").fill(if selected { ACCENT_GREEN } else { BG_PANEL }),
                                        ).on_hover_text("Iniciar jogo").clicked() {
                                            to_launch = Some(entry.path.clone());
                                        }
                                    });
                                })
                                .response;

                            if frame_resp.clicked() {
                                self.selected_rom = Some(entry.path.clone());
                            }
                        }
                    });
                    ui.add_space(14.0);
                }
            }
        });

        if let Some(path) = to_toggle_fav {
            self.config.toggle_favorite(&path);
        }
        if let Some(path) = to_launch {
            self.launch_rom(&path);
        }
    }

    fn draw_cores_tab(&self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Installed Cores").strong().size(18.0));
        ui.add_space(12.0);
        egui::Frame::none()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, ACCENT_GREEN))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Game Boy (DMG) — emu-gb v0.1.0").strong().size(15.0));
                ui.add_space(4.0);
                ui.label(RichText::new("• CPU: Sharp LR35902 @ 4.19 MHz").color(TEXT_MUTED));
                ui.label(RichText::new("• Video: 160x144 PPU (BG, Window, 40 OAM Sprites)").color(TEXT_MUTED));
                ui.label(RichText::new("• Audio: 4-Channel APU @ 44.1 kHz Stereo").color(TEXT_MUTED));
                ui.label(RichText::new("• Mappers: ROM-only, MBC1 (ROM & RAM banking)").color(TEXT_MUTED));
            });

        ui.add_space(12.0);
        egui::Frame::none()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, ACCENT_GREEN))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Super Nintendo (SNES) — emu-snes v0.1.0 (Phase 1)").strong().size(15.0));
                ui.add_space(4.0);
                ui.label(RichText::new("• CPU: WDC 65C816 (Emulation + 16-bit Native Mode)").color(TEXT_MUTED));
                ui.label(RichText::new("• Video: 256x224 PPU (BGR555 CGRAM, BG1 Mode 0/1)").color(TEXT_MUTED));
                ui.label(RichText::new("• Mappers: LoROM, HiROM + 8-Channel DMA").color(TEXT_MUTED));
            });

        ui.add_space(12.0);
        for (name, desc) in [
            ("PlayStation", "Experimental · BIN/CUE · controle digital"),
            ("Nintendo 64", "Experimental · cartuchos Z64 · controle analógico"),
            ("Nintendo 3DS", "Planned — ARM11 + PICA200"),
        ] {
            egui::Frame::none()
                .fill(BG_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .rounding(Rounding::same(8.0))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).strong().color(TEXT_MUTED));
                        ui.label(RichText::new(format!("— {}", desc)).color(TEXT_MUTED));
                    });
                });
            ui.add_space(8.0);
        }
    }

    fn draw_controllers_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Controller Mapping").strong().size(18.0));
        if self.gamepads.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
            if let Some(pad) = self.player_gamepad() {
                ui.label(format!("Controle do jogador 1: {}", pad.name()));
                let input = self.read_joypad(ui.ctx());
                let held = [
                    ("Cima", input.up), ("Baixo", input.down),
                    ("Esquerda", input.left), ("Direita", input.right),
                    ("A", input.a), ("B", input.b), ("X", input.x), ("Y", input.y),
                    ("L", input.l), ("R", input.r), ("Start", input.start), ("Select", input.select),
                ].into_iter().filter_map(|(name, down)| down.then_some(name)).collect::<Vec<_>>();
                ui.label(if held.is_empty() {
                    "Pressione um botão para testar a entrada.".to_owned()
                } else {
                    format!("Entrada: {}", held.join(", "))
                });
            } else {
                ui.label("Conecte um controle Xbox ou DualSense por USB ou Bluetooth.");
            }
        }
        else {
            ui.label("O sistema de controles não pôde ser iniciado. Veja o erro no terminal.");
        }
        ui.label("Atalhos do teclado");
        ui.add_space(12.0);
        egui::Frame::none()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_max_width(420.0);
                for btn in ControlButton::ALL {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(btn.label()).size(13.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let is_capturing = self.capturing_key == Some(btn);
                            let text = if is_capturing {
                                "Press any key...".to_string()
                            } else {
                                self.config.key_bindings.display_name(btn)
                            };
                            let stroke = if is_capturing {
                                ACCENT_GREEN
                            } else {
                                BORDER_SUBTLE
                            };
                            if ui
                                .add_sized(
                                    [130.0, 26.0],
                                    egui::Button::new(text)
                                        .fill(BG_PANEL)
                                        .stroke(Stroke::new(1.0_f32, stroke)),
                                )
                                .clicked()
                            {
                                self.capturing_key = Some(btn);
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
                ui.add_space(8.0);
                if ui
                    .add_sized([180.0, 30.0], egui::Button::new("Reset Defaults").fill(BG_PANEL))
                    .clicked()
                {
                    self.config.key_bindings = Default::default();
                    self.capturing_key = None;
                    self.config.save();
                }
            });
    }

    fn draw_settings_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Emulator Settings").strong().size(18.0));
        ui.horizontal_wrapped(|ui| {
            if ui.button("Escolher BIOS do PS1…").clicked() {
                self.choose_ps1_bios();
            }
            if let Some(bios) = self.ps1_bios_path(self.selected_rom.as_deref()) {
                ui.label(bios.file_name().unwrap_or(bios.as_os_str()).to_string_lossy())
                    .on_hover_text(bios.display().to_string());
            } else {
                ui.label("A BIOS do PS1 também pode ficar em PS1/BIOS/openbios.bin na biblioteca.");
            }
        });
        ui.add_space(12.0);
        egui::Frame::none()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_max_width(460.0);
                ui.label(RichText::new("VIDEO").size(11.5).strong().color(TEXT_MUTED));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Scale");
                    for scale in [VideoScale::X2, VideoScale::X4, VideoScale::X6] {
                        if ui
                            .selectable_label(self.config.scale == scale, scale.label())
                            .clicked()
                        {
                            self.config.scale = scale;
                            self.config.save();
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Filter");
                    egui::ComboBox::from_id_salt("settings_filter")
                        .selected_text(self.config.filter.label())
                        .show_ui(ui, |ui| {
                            for filter in [TextureFilter::Nearest, TextureFilter::Linear] {
                                if ui
                                    .selectable_value(&mut self.config.filter, filter, filter.label())
                                    .changed()
                                {
                                    self.config.save();
                                }
                            }
                        });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("DMG Palette");
                    for palette in [
                        DmgPalette::DmgClassic,
                        DmgPalette::PocketBw,
                        DmgPalette::LightGreen,
                    ] {
                        if ui
                            .selectable_label(self.config.palette == palette, palette.label())
                            .clicked()
                        {
                            self.config.palette = palette;
                            self.config.save();
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Integer Scaling");
                    if toggle_switch(ui, &mut self.config.integer_scaling).changed() {
                        self.config.save();
                    }
                });
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("AUDIO & LIBRARY").size(11.5).strong().color(TEXT_MUTED));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Master Volume");
                    if ui
                        .add(egui::Slider::new(&mut self.config.volume, 0.0..=1.0))
                        .changed()
                    {
                        self.audio.set_volume(self.config.volume);
                        self.config.save();
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let folder_text = self
                        .config
                        .roms_folder
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "Not set".to_string());
                    ui.label(format!("ROMs Folder: {}", folder_text));
                    if ui.button("Change...").clicked() {
                        self.choose_folder_dialog();
                    }
                });
            });
    }

    fn draw_playing_viewport(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let spec = self.core.video_spec();
        let avail = ui.available_size();
        let bezel_pad = if self.fullscreen { 8.0_f32 } else { 32.0_f32 };
        let max_w = (avail.x - bezel_pad).max(160.0);
        let max_h = (avail.y - bezel_pad).max(144.0);

        let (draw_w, draw_h) = if self.fullscreen {
            if self.config.integer_scaling {
                let factor = (max_w / spec.width as f32)
                    .min(max_h / spec.height as f32)
                    .floor()
                    .max(1.0);
                (spec.width as f32 * factor, spec.height as f32 * factor)
            } else {
                let fit = (max_w / spec.width as f32).min(max_h / spec.height as f32);
                (spec.width as f32 * fit, spec.height as f32 * fit)
            }
        } else {
            let desired_w = spec.width as f32 * self.config.scale.factor();
            let desired_h = spec.height as f32 * self.config.scale.factor();
            if self.config.integer_scaling {
                let max_int = (max_w / spec.width as f32)
                    .min(max_h / spec.height as f32)
                    .floor()
                    .max(1.0);
                let factor = self.config.scale.factor().min(max_int);
                (spec.width as f32 * factor, spec.height as f32 * factor)
            } else {
                let fit = (max_w / desired_w).min(max_h / desired_h).min(1.0);
                (desired_w * fit, desired_h * fit)
            }
        };

        let frame_margin = if self.fullscreen { 0.0_f32 } else { 14.0_f32 };
        let top_pad = ((avail.y - (draw_h + frame_margin * 2.0)) * 0.5).max(0.0);
        ui.add_space(top_pad);
        ui.vertical_centered(|ui| {
            let frame = if self.fullscreen {
                egui::Frame::none().fill(Color32::BLACK)
            } else {
                egui::Frame::none()
                    .fill(Color32::from_rgb(0x1B, 0x1E, 0x24))
                    .stroke(Stroke::new(2.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(14.0))
                    .inner_margin(Margin::same(14.0))
            };
            frame.show(ui, |ui| {
                if let Some(tex) = &self.texture {
                    ui.image((tex.id(), Vec2::new(draw_w, draw_h)));
                }
            });
        });

        if self.fullscreen {
            let show_overlay = ctx.input(|i| {
                i.pointer
                    .hover_pos()
                    .is_some_and(|p| p.y < 64.0)
            });
            if show_overlay {
                egui::Area::new(egui::Id::new("fullscreen_overlay"))
                    .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 12.0))
                    .show(ctx, |ui| {
                        egui::Frame::none()
                            .fill(Color32::from_rgba_unmultiplied(20, 22, 26, 230))
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(12.0, 8.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new("< Back to Hub")
                                                .fill(BG_CARD)
                                                .rounding(Rounding::same(6.0)),
                                        )
                                        .clicked()
                                    {
                                        self.return_to_hub(ctx);
                                    }
                                    if self.in_game {
                                        self.draw_state_menu(ui);
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new("Exit Fullscreen (Esc / F11)")
                                                .fill(ACCENT_GREEN)
                                                .rounding(Rounding::same(6.0)),
                                        )
                                        .clicked()
                                    {
                                        self.set_fullscreen(ctx, false);
                                    }
                                });
                            });
                    });
            }
        }
    }
}

impl eframe::App for EmuApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let returning_from_ps1 = self.ps1_window.is_some();
        if let Some(child) = &mut self.ps1_window {
            match child.try_wait() {
                Ok(None) => {
                    self.set_fullscreen(ctx, false);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.heading("PlayStation em outra janela");
                        ui.label("Feche a janela do jogo ou pressione Esc nela para voltar.");
                    });
                    ctx.request_repaint_after(Duration::from_millis(150));
                    return;
                }
                Ok(Some(status)) => {
                    if !status.success() {
                        self.error_message = Some(format!("A janela do PlayStation foi encerrada ({status}). Consulte o terminal para mais detalhes."));
                    }
                }
                Err(error) => {
                    self.error_message = Some(format!("Não foi possível acompanhar a janela do PlayStation: {error}"));
                }
            }
            self.ps1_window = None;
            self.set_fullscreen(ctx, self.big_picture.enabled);
        }
        self.poll_gamepads(ctx);
        if returning_from_ps1 {
            self.gamepad_presses.clear();
        }
        self.handle_key_capture(ctx);
        self.handle_shortcuts(ctx);
        let frame_ready = self.step_emulation(ctx);
        self.update_framebuffer_texture(ctx, frame_ready);

        if !self.in_game {
            self.handle_big_picture_shortcuts(ctx);
            if self.big_picture.enabled {
                self.draw_big_picture(ctx);
                if self.ps1_window.is_some() { ctx.request_repaint(); }
                return;
            }
        }

        self.draw_top_nav(ctx);
        self.draw_hub_bottom_bar(ctx);
        self.draw_left_sidebar(ctx);
        self.draw_center_content(ctx);
        self.draw_state_feedback(ctx);
        if self.ps1_window.is_some() { ctx.request_repaint(); }
    }
}

impl Drop for EmuApp {
    fn drop(&mut self) {
        if let Some(child) = &mut self.ps1_window {
            if matches!(child.try_wait(), Ok(None)) && child.kill().is_ok() {
                let _ = child.wait();
            }
        }
    }
}

fn favorite_button(ui: &mut egui::Ui, favorite: bool) -> egui::Response {
    let action = if favorite {
        "Remover dos favoritos"
    } else {
        "Adicionar aos favoritos"
    };
    let response = ui
        .add(egui::Button::new("").small().min_size(Vec2::new(24.0, 16.0)).selected(favorite))
        .on_hover_text(action)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), favorite, action)
    });
    let color = if favorite || response.hovered() {
        FAVORITE_GOLD
    } else {
        TEXT_MUTED
    };
    paint_star(ui.painter(), response.rect.center(), 6.5, color, favorite);
    response
}

fn paint_star(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    color: Color32,
    filled: bool,
) {
    let points: Vec<_> = (0..10)
        .map(|index| {
            let angle = index as f32 * std::f32::consts::TAU / 10.0
                - std::f32::consts::FRAC_PI_2;
            let distance = if index % 2 == 0 { radius } else { radius * 0.46 };
            center + Vec2::angled(angle) * distance
        })
        .collect();
    if filled {
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(center, color);
        for &point in &points {
            mesh.colored_vertex(point, color);
        }
        for index in 0..10 {
            mesh.add_triangle(0, index + 1, (index + 1) % 10 + 1);
        }
        painter.add(egui::Shape::mesh(mesh));
    }
    painter.add(egui::Shape::closed_line(points, Stroke::new(1.25_f32, color)));
}

fn load_app_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let bytes = include_bytes!("../assets/icon.png");
    let img = image::load_from_memory(bytes)
        .ok()?
        .resize_exact(64, 64, image::imageops::FilterType::Lanczos3);
    let rgba = img.to_rgba8();
    let color_img = egui::ColorImage::from_rgba_unmultiplied([64, 64], rgba.as_raw());
    Some(ctx.load_texture("app_icon", color_img, egui::TextureOptions::LINEAR))
}

fn draw_cartridge_art(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    title: &str,
    console: ConsoleKind,
    selected: bool,
    cover: Option<&egui::TextureHandle>,
) {
    let p = ui.painter();
    let hash = title.bytes().fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));
    let accent = match hash % 4 {
        0 => Color32::from_rgb(0x2E, 0x5A, 0x88),
        1 => Color32::from_rgb(0x6E, 0x35, 0x5A),
        2 => Color32::from_rgb(0x3B, 0x6E, 0x4C),
        _ => Color32::from_rgb(0x7A, 0x52, 0x29),
    };

    p.rect_filled(rect, Rounding::same(6.0), accent);

    let strip = egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 24.0, rect.max.y));
    p.rect_filled(strip, Rounding::same(4.0), Color32::from_rgb(0xD8, 0xDC, 0xE2));
    p.text(
        strip.center(),
        Align2::CENTER_CENTER,
        console.short_tag(),
        FontId::proportional(9.5),
        Color32::from_rgb(0x1D, 0x2D, 0x5A),
    );

    let art_area = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + 26.0, rect.min.y + 6.0),
        egui::pos2(rect.max.x - 6.0, rect.max.y - 6.0),
    );

    if let Some(tex) = cover {
        p.image(
            tex.id(),
            art_area,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        p.rect_filled(
            art_area,
            Rounding::same(4.0),
            Color32::from_rgba_unmultiplied(15, 18, 22, 110),
        );
        let clipped = p.with_clip_rect(art_area.shrink(4.0));
        clipped.text(
            art_area.center(),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(12.0),
            if selected {
                TEXT_PRIMARY
            } else {
                Color32::from_rgb(0xDC, 0xE2, 0xE8)
            },
        );
    }
}

fn draw_mini_cart_thumb(ui: &mut egui::Ui, console: ConsoleKind, cover: Option<&egui::TextureHandle>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(42.0, 42.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, Rounding::same(5.0), BG_CARD);
    if let Some(tex) = cover {
        p.image(
            tex.id(),
            rect.shrink(2.0),
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        p.rect_stroke(rect, Rounding::same(5.0), Stroke::new(1.0_f32, ACCENT_GREEN));
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            console.short_tag(),
            FontId::proportional(11.0),
            ACCENT_GREEN,
        );
    }
}

impl EmuApp {
    fn ensure_next_cover(&mut self, ctx: &egui::Context) {
        if let Some((path, result)) = &self.pending_cover {
            let texture = match result.try_recv() {
                Ok(texture) => texture,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => None,
            };
            self.cover_textures.insert(path.clone(), texture);
            self.pending_cover = None;
        }
        let next_path = self
            .library_roms
            .iter()
            .find(|e| !self.cover_textures.contains_key(&e.path))
            .map(|e| e.path.clone());

        let Some(path) = next_path else {
            return;
        };

        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let cover_path = path.clone();
        if std::thread::Builder::new()
            .name("rom-cover".into())
            .spawn(move || {
                let texture = load_or_capture_cover(&ctx, &cover_path);
                let _ = send.send(texture);
                ctx.request_repaint();
            })
            .is_ok()
        {
            self.pending_cover = Some((path, receive));
        } else {
            self.cover_textures.insert(path, None);
        }
    }
}

fn load_or_capture_cover(ctx: &egui::Context, rom_path: &Path) -> Option<egui::TextureHandle> {
    let stem = rom_path.file_stem()?.to_str()?;
    let covers_dir = Path::new("covers");

    // 1. Check custom cover art in `covers/<stem>.png|.jpg` or next to ROM
    let mut candidates = vec![
        covers_dir.join(format!("{}.png", stem)),
        covers_dir.join(format!("{}.jpg", stem)),
    ];
    if let Some(parent) = rom_path.parent() {
        candidates.push(parent.join(format!("{}.png", stem)));
        candidates.push(parent.join(format!("{}.jpg", stem)));
    }

    for candidate in candidates {
        if candidate.exists() {
            if let Ok(img) = image::open(&candidate) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                return Some(ctx.load_texture(
                    format!("cover_{}", stem),
                    color_img,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
    }

    // Capture a title screen only for cartridge cores.
    let console = ConsoleKind::from_path(rom_path);
    let mut core: Box<dyn EmulatorCore> = match console {
        ConsoleKind::GameBoyDmg => Box::new(GameBoy::new()),
        ConsoleKind::Snes => Box::new(Snes::new()),
        ConsoleKind::GameBoyAdvance | ConsoleKind::Ps1 | ConsoleKind::N64 => return None,
    };
    let rom_bytes = fs::read(rom_path).ok()?;
    core.load_rom(&rom_bytes).ok()?;
    for _ in 0..150 {
        core.step_frame();
    }

    let spec = core.video_spec();
    let rgba = core.framebuffer_rgba();

    let _ = fs::create_dir_all(covers_dir);
    let cached_png = covers_dir.join(format!("{}.png", stem));
    let _ = image::save_buffer(
        &cached_png,
        rgba,
        spec.width,
        spec.height,
        image::ColorType::Rgba8,
    );

    let color_img = egui::ColorImage::from_rgba_unmultiplied(
        [spec.width as usize, spec.height as usize],
        rgba,
    );
    Some(ctx.load_texture(
        format!("cover_{}", stem),
        color_img,
        egui::TextureOptions::NEAREST,
    ))
}

fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let desired_size = Vec2::new(36.0, 19.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }

    let bg = if *on {
        ACCENT_GREEN
    } else {
        Color32::from_rgb(0x3A, 0x40, 0x4A)
    };
    let radius = rect.height() * 0.5;
    ui.painter().rect_filled(rect, Rounding::same(radius), bg);

    let knob_x = if *on {
        rect.right() - radius
    } else {
        rect.left() + radius
    };
    ui.painter().circle_filled(
        egui::pos2(knob_x, rect.center().y),
        radius - 2.5,
        Color32::WHITE,
    );
    response
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_PANEL;
    visuals.window_fill = BG_PANEL;
    visuals.extreme_bg_color = BG_CANVAS;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_HOVER);
    visuals.widgets.active.bg_fill = ACCENT_HOVER;
    visuals.selection.bg_fill = BG_SELECTED;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_GREEN);
    ctx.set_visuals(visuals);
}
