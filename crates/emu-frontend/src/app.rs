use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui::{self, Align2, Color32, FontId, Margin, RichText, Rounding, Sense, Stroke, Vec2};
use emu_core::{EmulatorCore, JoypadState, RGBA_BYTES_PER_PIXEL};
use emu_gb::GameBoy;

use crate::audio::AudioOutput;
use crate::config::{AppConfig, ControlButton, DmgPalette, TextureFilter, VideoScale};

const BG_CANVAS: Color32 = Color32::from_rgb(0x13, 0x15, 0x18);
const BG_PANEL: Color32 = Color32::from_rgb(0x18, 0x1B, 0x20);
const BG_CARD: Color32 = Color32::from_rgb(0x1F, 0x23, 0x2A);
const BG_SELECTED: Color32 = Color32::from_rgb(0x2B, 0x1D, 0x1E);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(0x2D, 0x33, 0x3D);
const ACCENT_GREEN: Color32 = Color32::from_rgb(0xE0, 0x31, 0x31);
const ACCENT_HOVER: Color32 = Color32::from_rgb(0xC9, 0x2A, 0x2A);
const ACCENT_LIGHT: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);
const ACCENT_GREEN_TEXT: Color32 = Color32::WHITE;
const BADGE_TEAL_BG: Color32 = Color32::from_rgb(0x30, 0x1A, 0x1C);
const BADGE_TEAL_FG: Color32 = ACCENT_LIGHT;
const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xE6, 0xEB, 0xF0);
const TEXT_MUTED: Color32 = Color32::from_rgb(0x8B, 0x94, 0x9E);

const FRAME_DURATION_SECS: f64 = 1.0 / 59.7275;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HubTab {
    Library,
    Cores,
    Controllers,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlatformFilter {
    AllGames,
    GameBoyDmg,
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
}

pub struct EmuApp {
    core: Box<dyn EmulatorCore>,
    audio: AudioOutput,
    config: AppConfig,
    active_tab: HubTab,
    platform_filter: PlatformFilter,
    sort_mode: SortMode,
    grid_view: bool,
    in_game: bool,
    fullscreen: bool,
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
    texture: Option<egui::TextureHandle>,
    app_icon: Option<egui::TextureHandle>,
    cover_textures: HashMap<PathBuf, Option<egui::TextureHandle>>,
    last_tick: Instant,
    frame_accumulator: f64,
    fps_estimate: f32,
}

impl EmuApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_rom: Option<PathBuf>) -> Self {
        apply_theme(&cc.egui_ctx);

        let config = AppConfig::load();
        let audio = AudioOutput::new(config.volume);
        let app_icon = load_app_icon_texture(&cc.egui_ctx);
        let mut app = Self {
            core: Box::new(GameBoy::new()),
            audio,
            config,
            active_tab: HubTab::Library,
            platform_filter: PlatformFilter::GameBoyDmg,
            sort_mode: SortMode::NameAsc,
            grid_view: true,
            in_game: false,
            fullscreen: false,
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
            texture: None,
            app_icon,
            cover_textures: HashMap::new(),
            last_tick: Instant::now(),
            frame_accumulator: 0.0,
            fps_estimate: 60.0,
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
        if let Some(folder) = &self.config.roms_folder {
            if let Ok(entries) = fs::read_dir(folder) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("gb"))
                    {
                        paths.push(path);
                    }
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
                RomEntry {
                    path,
                    title,
                    size_bytes,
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
                    PlatformFilter::AllGames | PlatformFilter::GameBoyDmg => true,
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
        match fs::read(path) {
            Ok(bytes) => match self.core.load_rom(&bytes) {
                Ok(()) => {
                    self.rom_size_bytes = bytes.len();
                    self.rom_path = Some(path.to_path_buf());
                    self.selected_rom = Some(path.to_path_buf());
                    self.rom_loaded = true;
                    self.running = true;
                    self.in_game = true;
                    self.error_message = None;
                    self.frame_accumulator = 0.0;
                    self.audio.clear();
                    self.config.add_recent_rom(path);
                    self.refresh_library();
                }
                Err(err) => {
                    self.error_message = Some(err);
                }
            },
            Err(err) => {
                self.error_message = Some(format!("Erro ao ler '{}': {}", path.display(), err));
            }
        }
    }

    fn open_rom_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new().add_filter("Game Boy ROM", &["gb"]);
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

    fn step_emulation(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f64().min(0.1);
        self.last_tick = now;

        if !self.in_game || !self.rom_loaded || !self.running {
            return;
        }

        if dt > 0.0 {
            let instant_fps = (1.0 / dt) as f32;
            self.fps_estimate = self.fps_estimate * 0.9 + instant_fps * 0.1;
        }

        let joypad = self.read_joypad(ctx);
        self.core.set_joypad(joypad);

        let speed = if self.fast_forward { 2.0 } else { 1.0 };
        self.frame_accumulator += dt * speed;

        let mut steps = 0;
        while self.frame_accumulator >= FRAME_DURATION_SECS && steps < 4 {
            self.core.step_frame();
            let _ = self.core.take_serial_output();
            let samples = self.core.take_audio_samples();
            self.audio.push_samples(&samples);
            self.frame_accumulator -= FRAME_DURATION_SECS;
            steps += 1;
        }

        ctx.request_repaint();
    }

    fn read_joypad(&self, ctx: &egui::Context) -> JoypadState {
        if self.capturing_key.is_some() {
            return JoypadState::default();
        }
        ctx.input(|i| {
            let down = |btn: ControlButton| -> bool {
                self.config
                    .key_bindings
                    .egui_key(btn)
                    .is_some_and(|k| i.key_down(k))
            };
            JoypadState {
                up: down(ControlButton::Up),
                down: down(ControlButton::Down),
                left: down(ControlButton::Left),
                right: down(ControlButton::Right),
                a: down(ControlButton::A),
                b: down(ControlButton::B),
                start: down(ControlButton::Start),
                select: down(ControlButton::Select) || i.modifiers.shift,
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

    fn update_framebuffer_texture(&mut self, ctx: &egui::Context) {
        if !self.in_game {
            return;
        }
        let spec = self.core.video_spec();
        let width = spec.width as usize;
        let height = spec.height as usize;
        let raw = self.core.framebuffer_rgba();
        let shades = self.config.palette.shades();

        let mut remapped = Vec::with_capacity(width * height * RGBA_BYTES_PER_PIXEL);
        if self.config.palette == DmgPalette::DmgClassic {
            remapped.extend_from_slice(raw);
        } else {
            for px in raw.chunks_exact(RGBA_BYTES_PER_PIXEL) {
                let shade_idx = match px[0] {
                    0xE0 => 0,
                    0x88 => 1,
                    0x34 => 2,
                    _ => 3,
                };
                remapped.extend_from_slice(&shades[shade_idx]);
            }
        }

        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &remapped);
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
        self.audio.clear();
        self.set_fullscreen(ctx, false);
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
        if f11_pressed {
            self.set_fullscreen(ctx, !self.fullscreen);
        } else if esc_pressed && self.fullscreen {
            self.set_fullscreen(ctx, false);
        }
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
                            self.audio.clear();
                        }
                        let speed_lbl = if self.fast_forward { "2x" } else { "1x" };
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
                                egui::Button::new("Folder")
                                    .fill(BG_CARD)
                                    .rounding(Rounding::same(6.0)),
                            )
                            .on_hover_text("Choose ROMs Folder")
                            .clicked()
                        {
                            self.choose_folder_dialog();
                        }

                        ui.add_sized(
                            [180.0, 28.0],
                            egui::TextEdit::singleline(&mut self.search_query)
                                .hint_text("Search games..."),
                        );

                        let add_btn = egui::Button::new(
                            RichText::new("+ Add ROM / Folder")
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
                    Some(&total_count.to_string()),
                    None,
                    self.platform_filter == PlatformFilter::GameBoyDmg,
                ) {
                    self.platform_filter = PlatformFilter::GameBoyDmg;
                    self.active_tab = HubTab::Library;
                }

                for (name, badge) in [
                    ("Super Nintendo (SNES)", "Future"),
                    ("Nintendo 64", "Future"),
                    ("Nintendo 3DS", "Future"),
                ] {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new(name).size(12.0).color(TEXT_MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            egui::Frame::none()
                                .fill(BADGE_TEAL_BG)
                                .rounding(Rounding::same(4.0))
                                .inner_margin(Margin::symmetric(6.0, 2.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(badge).size(10.0).color(BADGE_TEAL_FG),
                                    );
                                });
                        });
                    });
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
                    "*",
                    "Favorites",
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
                    ui.label(RichText::new(format!("{}  {}", icon, title)).size(12.5).color(fg));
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
                                "{}   |   Core: Game Boy (DMG)   |   ROM Size: {} KB",
                                rom_name,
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
                        draw_mini_cart_thumb(ui, &selected_name, thumb_tex);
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
                            RichText::new(format!("Game Boy (DMG)  |  {} KB", size_kb))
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
                                RichText::new("Engine: emu-gb v0.1.0 | 60 FPS target")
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
            PlatformFilter::AllGames => "All Games Library",
            PlatformFilter::GameBoyDmg => "Game Boy (DMG) Library",
            PlatformFilter::RecentPlayed => "Recently Played",
            PlatformFilter::Favorites => "Favorite Games",
        };

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(header_title)
                    .strong()
                    .size(18.0)
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!("{} Titles Installed", roms.len()))
                    .size(12.5)
                    .color(TEXT_MUTED),
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let list_fill = if !self.grid_view { ACCENT_GREEN } else { BG_CARD };
                let list_fg = if !self.grid_view {
                    ACCENT_GREEN_TEXT
                } else {
                    TEXT_PRIMARY
                };
                if ui
                    .add_sized(
                        [44.0, 26.0],
                        egui::Button::new(RichText::new("List").size(11.5).color(list_fg))
                            .fill(list_fill),
                    )
                    .clicked()
                {
                    self.grid_view = false;
                }

                let grid_fill = if self.grid_view { ACCENT_GREEN } else { BG_CARD };
                let grid_fg = if self.grid_view {
                    ACCENT_GREEN_TEXT
                } else {
                    TEXT_PRIMARY
                };
                if ui
                    .add_sized(
                        [44.0, 26.0],
                        egui::Button::new(RichText::new("Grid").size(11.5).color(grid_fg))
                            .fill(grid_fill),
                    )
                    .clicked()
                {
                    self.grid_view = true;
                }

                ui.add_space(6.0);
                egui::ComboBox::from_id_salt("sort_combo")
                    .selected_text(match self.sort_mode {
                        SortMode::NameAsc => "Name (A-Z)",
                        SortMode::RecentFirst => "Most Recent",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.sort_mode, SortMode::NameAsc, "Name (A-Z)");
                        ui.selectable_value(
                            &mut self.sort_mode,
                            SortMode::RecentFirst,
                            "Most Recent",
                        );
                    });
                ui.label(RichText::new("Sort by").size(12.0).color(TEXT_MUTED));
            });
        });

        ui.add_space(14.0);

        if roms.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("No ROMs found in library")
                            .size(16.0)
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Click \"+ Add ROM / Folder\" or the folder icon to scan your .gb games.",
                        )
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(12.0);
                    if ui
                        .add_sized(
                            [160.0, 32.0],
                            egui::Button::new("Choose ROMs Folder").fill(BG_CARD),
                        )
                        .clicked()
                    {
                        self.choose_folder_dialog();
                    }
                });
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
                                        if ui.button(if fav { "[*]" } else { "[ ]" }).clicked() {
                                            to_toggle_fav = Some(entry.path.clone());
                                        }
                                        ui.label(
                                            RichText::new(format!(
                                                "{} KB",
                                                entry.size_bytes / 1024
                                            ))
                                            .color(TEXT_MUTED),
                                        );
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }
            } else {
                let cols = ((ui.available_width() / 225.0).floor() as usize).clamp(2, 4);
                let spacing = 14.0_f32;
                let card_w = ((ui.available_width() - (cols as f32 - 1.0) * spacing) / cols as f32)
                    .max(180.0);
                let inner_w = (card_w - 24.0).max(120.0);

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
                                            selected,
                                            cover_tex,
                                        );

                                        if selected || art_resp.hovered() {
                                            let play_rect = egui::Rect::from_center_size(
                                                art_rect.center(),
                                                Vec2::new(82.0, 30.0),
                                            );
                                            let play_resp = ui.interact(
                                                play_rect,
                                                ui.id().with(&entry.path),
                                                Sense::click(),
                                            );
                                            ui.painter().rect_filled(
                                                play_rect,
                                                Rounding::same(6.0),
                                                Color32::from_rgba_unmultiplied(15, 18, 22, 220),
                                            );
                                            ui.painter().rect_stroke(
                                                play_rect,
                                                Rounding::same(6.0),
                                                Stroke::new(1.0_f32, ACCENT_GREEN),
                                            );
                                            ui.painter().text(
                                                play_rect.center(),
                                                Align2::CENTER_CENTER,
                                                "PLAY",
                                                FontId::proportional(12.5),
                                                TEXT_PRIMARY,
                                            );
                                            if play_resp.clicked() {
                                                to_launch = Some(entry.path.clone());
                                            }
                                        }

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
                                        );
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            egui::Frame::none()
                                                .fill(BG_PANEL)
                                                .rounding(Rounding::same(4.0))
                                                .inner_margin(Margin::symmetric(6.0, 2.0))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "DMG | {} KB",
                                                            entry.size_bytes / 1024
                                                        ))
                                                        .size(10.5)
                                                        .color(TEXT_MUTED),
                                                    );
                                                });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let fav = self.config.is_favorite(&entry.path);
                                                    if ui
                                                        .small_button(if fav { "[*]" } else { "[ ]" })
                                                        .clicked()
                                                    {
                                                        to_toggle_fav = Some(entry.path.clone());
                                                    }
                                                },
                                            );
                                        });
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
        for (name, desc) in [
            ("Super Nintendo (SNES)", "Planned — Ricoh 5A22 + Mode 7 PPU"),
            ("Nintendo 64", "Planned — MIPS VR4300 + RDP"),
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
        self.handle_key_capture(ctx);
        self.handle_shortcuts(ctx);
        self.step_emulation(ctx);
        self.update_framebuffer_texture(ctx);

        self.draw_top_nav(ctx);
        self.draw_hub_bottom_bar(ctx);
        self.draw_left_sidebar(ctx);
        self.draw_center_content(ctx);
    }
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

    // Classic left "GAME BOY" vertical strip
    let strip = egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 24.0, rect.max.y));
    p.rect_filled(strip, Rounding::same(4.0), Color32::from_rgb(0xD8, 0xDC, 0xE2));
    p.text(
        strip.center(),
        Align2::CENTER_CENTER,
        "DMG",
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

fn draw_mini_cart_thumb(ui: &mut egui::Ui, _title: &str, cover: Option<&egui::TextureHandle>) {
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
            "GB",
            FontId::proportional(11.0),
            ACCENT_GREEN,
        );
    }
}

impl EmuApp {
    fn ensure_next_cover(&mut self, ctx: &egui::Context) {
        let next_path = self
            .library_roms
            .iter()
            .find(|e| !self.cover_textures.contains_key(&e.path))
            .map(|e| e.path.clone());

        let Some(path) = next_path else {
            return;
        };

        let tex = load_or_capture_cover(ctx, &path);
        self.cover_textures.insert(path, tex);
        ctx.request_repaint();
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

    // 2. Otherwise boot ROM headlessly for 150 frames to capture its real title screen
    let rom_bytes = fs::read(rom_path).ok()?;
    let mut gb = GameBoy::new();
    gb.load_rom(&rom_bytes).ok()?;
    for _ in 0..150 {
        gb.step_frame();
    }

    let spec = gb.video_spec();
    let rgba = gb.framebuffer_rgba();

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
