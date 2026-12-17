use super::*;
use egui::{pos2, vec2, Key, Rect};

const DOCK: [&str; 11] = [
    "Todos os jogos",
    "Game Boy (DMG)",
    "Super Nintendo (SNES)",
    "PlayStation (PS1)",
    "Recentes",
    "Favoritos",
    "Cores",
    "Controles",
    "Configurações",
    "Adicionar jogos",
    "Sair do Big Picture",
];

fn draw_dock_icon(painter: &egui::Painter, center: egui::Pos2, scale: f32, slot: usize, background: Color32) {
    let fg = TEXT_PRIMARY;
    let point = |x, y| center + vec2(x, y) * scale;
    let rect = |x, y, w, h| Rect::from_min_size(point(x, y), vec2(w, h) * scale);
    let line = |a, b, color| painter.line_segment([a, b], Stroke::new(2.5 * scale, color));
    let fill = |area, rounding: f32, color| painter.rect_filled(area, rounding * scale, color);
    let dot = |x, y, radius: f32, color| painter.circle_filled(point(x, y), radius * scale, color);
    let ring = |radius: f32| painter.circle_stroke(center, radius * scale, Stroke::new(2.5 * scale, fg));
    let cross = |x, y, radius| {
        line(point(x - radius, y), point(x + radius, y), background);
        line(point(x, y - radius), point(x, y + radius), background);
    };

    match slot {
        0 => {
            for x in [-15.0, 2.0] {
                for y in [-15.0, 2.0] {
                    fill(rect(x, y, 13.0, 13.0), 2.0, fg);
                }
            }
        }
        1 => {
            fill(rect(-11.0, -18.0, 22.0, 36.0), 4.0, fg);
            fill(rect(-8.0, -15.0, 16.0, 14.0), 2.0, background);
            fill(rect(-5.0, -12.0, 10.0, 8.0), 1.0, Color32::from_rgb(153, 168, 101));
            cross(-5.0, 7.0, 3.0);
            dot(5.0, 7.0, 1.8, background);
            dot(8.0, 4.0, 1.8, background);
        }
        2 | 7 => {
            let height = if slot == 2 { 23.0 } else { 29.0 };
            fill(rect(-21.0, -height / 2.0, 42.0, height), 11.0, fg);
            cross(-11.0, 0.0, 5.0);
            for (x, y) in [(7.0, 0.0), (12.0, -5.0), (17.0, 0.0), (12.0, 5.0)] {
                dot(x, y, 1.9, background);
            }
        }
        3 => {
            ring(16.0);
            ring(5.0);
            line(point(9.0, -9.0), point(12.0, -12.0), fg);
        }
        4 => {
            ring(15.0);
            line(center, point(0.0, -9.0), fg);
            line(center, point(7.0, 4.0), fg);
        }
        5 => {
            let points = (0..10).map(|i| {
                let angle = (i as f32 - 2.5) * std::f32::consts::TAU / 10.0;
                let radius = if i % 2 == 0 { 17.0 } else { 8.0 };
                point(angle.cos() * radius, angle.sin() * radius)
            }).collect::<Vec<_>>();
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(center, fg);
            for vertex in points { mesh.colored_vertex(vertex, fg); }
            for i in 0..10 { mesh.add_triangle(0, i + 1, (i + 1) % 10 + 1); }
            painter.add(egui::Shape::mesh(mesh));
        }
        6 => {
            for offset in [-10.0, -3.0, 3.0, 10.0] {
                line(point(offset, -17.0), point(offset, 17.0), fg);
                line(point(-17.0, offset), point(17.0, offset), fg);
            }
            fill(rect(-13.0, -13.0, 26.0, 26.0), 3.0, fg);
            fill(rect(-8.0, -8.0, 16.0, 16.0), 2.0, background);
        }
        8 => {
            dot(0.0, 0.0, 12.0, fg);
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::TAU / 8.0;
                let p = point(angle.cos() * 13.0, angle.sin() * 13.0);
                fill(Rect::from_center_size(p, vec2(7.0, 7.0) * scale), 1.5, fg);
            }
            dot(0.0, 0.0, 6.0, background);
        }
        9 => {
            ring(16.0);
            line(point(-8.0, 0.0), point(8.0, 0.0), fg);
            line(point(0.0, -8.0), point(0.0, 8.0), fg);
        }
        _ => {
            let arc = (0..=24).map(|i| {
                let angle = (-55.0 + i as f32 * 290.0 / 24.0).to_radians();
                point(angle.cos() * 15.0, angle.sin() * 15.0)
            }).collect();
            painter.add(egui::Shape::line(arc, Stroke::new(2.5 * scale, fg)));
            line(point(0.0, -18.0), point(0.0, -2.0), fg);
        }
    }
}

#[derive(Default)]
pub(super) struct BigPicture {
    pub(super) enabled: bool,
    filter: usize,
    dock_cursor: Option<usize>,
    stick_repeat: Option<(isize, Instant)>,
    query: String,
    panel: Option<Panel>,
    artwork: HashMap<PathBuf, Option<egui::TextureHandle>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Search,
    Options,
    Library,
    Cores,
    Controls,
    Settings,
}

impl EmuApp {
    pub(super) fn toggle_big_picture(&mut self, ctx: &egui::Context) {
        self.big_picture.enabled = !self.big_picture.enabled;
        self.big_picture.panel = None;
        self.big_picture.dock_cursor = None;
        self.big_picture.stick_repeat = None;
        self.set_fullscreen(ctx, self.big_picture.enabled);
    }

    pub(super) fn handle_big_picture_shortcuts(&mut self, ctx: &egui::Context) {
        if self.capturing_key.is_some() {
            return;
        }
        if (ctx.input(|input| input.key_pressed(Key::Escape))
            || self.gamepad_presses.contains(&gilrs::Button::East)) && self.big_picture.enabled {
            if self.big_picture.panel.take().is_none() {
                self.toggle_big_picture(ctx);
            }
        } else if ctx.input(|input| input.key_pressed(Key::F11)) {
            self.toggle_big_picture(ctx);
        }
    }

    pub(super) fn draw_big_picture(&mut self, ctx: &egui::Context) {
        let query = self.big_picture.query.to_lowercase();
        let mut games: Vec<_> = self.library_roms.iter().filter(|rom| {
            rom.title.to_lowercase().contains(&query) && match self.big_picture.filter {
                1 => rom.console == ConsoleKind::GameBoyDmg,
                2 => rom.console == ConsoleKind::Snes,
                3 => rom.console == ConsoleKind::Ps1,
                4 => self.config.recent_roms.contains(&rom.path),
                5 => self.config.is_favorite(&rom.path),
                _ => true,
            }
        }).cloned().collect();
        if self.big_picture.filter == 4 {
            games.sort_by_key(|rom| self.config.recent_roms.iter().position(|p| p == &rom.path));
        }
        let mut index = games.iter().position(|rom| Some(&rom.path) == self.selected_rom.as_ref())
            .unwrap_or(0);
        let mut launch = None;
        let mut activate_dock = false;
        if self.big_picture.panel.is_none() {
            use gilrs::{Axis, Button};

            let stick = self.player_gamepad().map_or(0.0, |pad| pad.value(Axis::LeftStickX));
            let direction = if stick < -0.55 { -1 } else if stick > 0.55 { 1 } else { 0 };
            let now = Instant::now();
            let stick_step = match (direction, self.big_picture.stick_repeat) {
                (0, _) => {
                    self.big_picture.stick_repeat = None;
                    0
                }
                (direction, Some((previous, next))) if direction == previous && now < next => 0,
                (direction, previous) => {
                    let delay = if previous.is_some_and(|(last, _)| last == direction) { 120 } else { 350 };
                    self.big_picture.stick_repeat = Some((direction, now + Duration::from_millis(delay)));
                    direction
                }
            };
            let presses = &self.gamepad_presses;
            ctx.input(|input| {
                if input.key_pressed(Key::ArrowDown) || presses.contains(&Button::DPadDown) {
                    self.big_picture.dock_cursor.get_or_insert(self.big_picture.filter);
                }
                if input.key_pressed(Key::ArrowUp) || presses.contains(&Button::DPadUp) {
                    self.big_picture.dock_cursor = None;
                }
                let step = if input.key_pressed(Key::ArrowRight) || presses.contains(&Button::DPadRight) {
                    1
                } else if input.key_pressed(Key::ArrowLeft) || presses.contains(&Button::DPadLeft) {
                    -1
                } else {
                    stick_step
                };
                if let Some(cursor) = &mut self.big_picture.dock_cursor {
                    *cursor = cursor.saturating_add_signed(step).min(DOCK.len() - 1);
                } else {
                    index = index.saturating_add_signed(step).min(games.len().saturating_sub(1));
                }

                if input.key_pressed(Key::F3) || presses.contains(&Button::North) {
                    self.big_picture.panel = Some(Panel::Search);
                } else if input.key_pressed(Key::F4) || presses.contains(&Button::Start) {
                    self.big_picture.panel = Some(Panel::Library);
                } else if (input.key_pressed(Key::F2) || presses.contains(&Button::West)) && games.get(index).is_some() {
                    self.big_picture.panel = Some(Panel::Options);
                } else if input.key_pressed(Key::Enter) || presses.contains(&Button::South) {
                    if self.big_picture.dock_cursor.is_some() {
                        activate_dock = true;
                    } else if let Some(game) = games.get(index) {
                        launch = Some(game.path.clone());
                    } else {
                        self.big_picture.panel = Some(Panel::Library);
                    }
                }
            });
        }
        if let Some(game) = games.get(index) {
            self.selected_rom = Some(game.path.clone());
        }
        let prompts = self.shortcut_gamepad
            .and_then(|id| self.gamepads.as_ref()?.connected_gamepad(id))
            .map_or(Shortcuts::Keyboard, |pad| {
                let name = pad.os_name().to_ascii_lowercase();
                if pad.vendor_id() == Some(0x054c) || name.contains("dualsense")
                    || name.contains("playstation") || name.contains("dual sense")
                {
                    Shortcuts::PlayStation
                } else {
                    Shortcuts::Xbox
                }
            });
        egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| {
            let bounds = ui.max_rect();
            let scale = (bounds.width() / 1344.0).min(bounds.height() / 728.0).max(0.01);
            let origin = bounds.center() - vec2(672.0, 364.0) * scale;
            let point = |x, y| origin + vec2(x, y) * scale;
            let rect = |x, y, w, h| Rect::from_min_size(point(x, y), vec2(w, h) * scale);
            let painter = ui.painter().clone();
            painter.rect_filled(bounds, 0.0, Color32::from_rgb(15, 19, 26));
            for (x, y, rgb) in [(125.0, 400.0, [117, 44, 23]), (1170.0, 325.0, [23, 80, 98])] {
                let mut mesh = egui::Mesh::default();
                mesh.colored_vertex(point(x, y), Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], 105));
                for step in 0..=64 {
                    let angle = step as f32 * std::f32::consts::TAU / 64.0;
                    mesh.colored_vertex(point(x + angle.cos() * 460.0, y + angle.sin() * 330.0), Color32::TRANSPARENT);
                    if step > 0 { mesh.add_triangle(0, step, step + 1); }
                }
                painter.add(egui::Shape::mesh(mesh));
            }
            let label = |x, y, text: &str, size, color| {
                painter.text(point(x, y), Align2::LEFT_CENTER, text, FontId::proportional(size * scale), color);
            };
            let button = |ui: &mut egui::Ui, area, id| ui.interact(area, ui.id().with(id), Sense::click());
            if let Some(icon) = &self.app_icon {
                painter.image(icon.id(), rect(42.0, 17.0, 44.0, 44.0), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            label(97.0, 32.0, "EMU-CORE", 20.0, TEXT_PRIMARY);
            label(97.0, 52.0, "Emulation Hub v1.0", 14.0, TEXT_MUTED);
            label(1110.0, 40.0, "Big Picture", 15.0, TEXT_PRIMARY);
            draw_shortcut(&painter, point(1210.0, 40.0), scale, prompts, Action::Back, "Sair");
            for y in [78.0, 685.0] {
                painter.line_segment([point(42.0, y), point(1302.0, y)], Stroke::new(scale, BORDER_SUBTLE));
            }

            let game = games.get(index);
            let title = game.map_or(if games.is_empty() { "Nenhum jogo encontrado" } else { "Todos os jogos" }, |rom| rom.title.as_str());
            painter.with_clip_rect(rect(85.0, 154.0, 1180.0, 46.0)).text(
                point(85.0, 180.0), Align2::LEFT_CENTER, title, FontId::proportional(26.0 * scale), TEXT_PRIMARY);
            if let Some(game) = game {
                let badge = painter.layout_no_wrap(game.console.label().into(), FontId::proportional(12.0 * scale), TEXT_PRIMARY);
                let badge_rect = Rect::from_min_size(point(85.0, 201.0), badge.size() + vec2(18.0, 8.0) * scale);
                painter.rect(badge_rect, 5.0 * scale, BG_CARD, Stroke::new(scale, BORDER_SUBTLE));
                painter.galley(badge_rect.min + vec2(9.0, 4.0) * scale, badge, TEXT_PRIMARY);
            }

            let carousel_clip = rect(20.0, 228.0, 1324.0, 234.0);
            let card = painter.with_clip_rect(carousel_clip);
            for position in index.saturating_sub(1)..=games.len().min(index + 7) {
                let entry = games.get(position);
                let selected = position == index;
                let area = if position < index {
                    rect(-78.0, 270.0, 144.0, 144.0)
                } else if selected {
                    rect(82.0, 241.0, 204.0, 204.0)
                } else {
                    rect(302.0 + (position - index - 1) as f32 * 157.0, 270.0, 144.0, 144.0)
                };
                let clipped = area.intersect(carousel_clip);
                let response = ui.interact(clipped, ui.id().with(("big_cover", position)), Sense::click());
                if selected && self.big_picture.dock_cursor.is_none() {
                    let outline = area.expand(3.0 * scale);
                    card.rect_stroke(outline.expand(4.0 * scale), 17.0 * scale, Stroke::new(6.0 * scale, Color32::from_rgba_unmultiplied(245, 76, 81, 45)));
                    for (half, color) in [(false, Color32::from_rgb(91, 223, 244)), (true, ACCENT_LIGHT)] {
                        let mut clip = card.clip_rect();
                        if half { clip.min.x = outline.center().x; } else { clip.max.x = outline.center().x; }
                        card.with_clip_rect(clip).rect_stroke(outline, 15.0 * scale, Stroke::new(3.0 * scale, color));
                    }
                }
                card.rect(area, 10.0 * scale, BG_CARD, Stroke::new(scale, BORDER_SUBTLE));
                if let Some(rom) = entry {
                    let artwork = self.big_picture.artwork.entry(rom.path.clone()).or_insert_with(|| {
                        let configured = self.config.box_art.get(&rom.path);
                        let adjacent = ["cover.png", "cover.jpg", "cover.jpeg"]
                            .map(|extension| rom.path.with_extension(extension));
                        configured.into_iter().chain(adjacent.iter())
                            .find_map(|path| load_box_art(ctx, path).ok())
                    });
                    draw_box_art(&card, area, scale, rom, artwork.as_ref());
                    if response.double_clicked() { launch = Some(rom.path.clone()); }
                    else if response.clicked() { self.selected_rom = Some(rom.path.clone()); }
                    if response.secondary_clicked() {
                        self.selected_rom = Some(rom.path.clone());
                        self.big_picture.panel = Some(Panel::Options);
                    }
                } else {
                    draw_dock_icon(&card, area.center() - vec2(0.0, 14.0) * scale, scale, 0, BG_CARD);
                    card.text(area.center() + vec2(0.0, 16.0) * scale, Align2::CENTER_CENTER, "Todos os jogos", FontId::proportional(16.0 * scale), TEXT_PRIMARY);
                    if response.clicked() { self.big_picture.panel = Some(Panel::Library); }
                }
            }

            if let Some(game) = game {
                draw_shortcut(&painter, point(85.0, 469.0), scale, prompts, Action::Options, "Opções");
                draw_shortcut(&painter, point(177.0, 469.0), scale, prompts, Action::Play, "Jogar");
                if button(ui, rect(84.0, 455.0, 86.0, 28.0), "big_options").clicked() {
                    self.big_picture.panel = Some(Panel::Options);
                }
                if button(ui, rect(174.0, 455.0, 100.0, 28.0), "big_play").clicked() {
                    launch = Some(game.path.clone());
                }
            }
            painter.rect(rect(190.0, 560.0, 964.0, 106.0), 53.0 * scale, Color32::from_rgb(37, 44, 50), Stroke::new(2.0 * scale, Color32::from_rgb(62, 69, 75)));
            for (slot, name) in DOCK.into_iter().enumerate() {
                let center = point(244.0 + 85.6 * slot as f32, 613.0);
                let response = ui.interact(Rect::from_center_size(center, vec2(74.0, 74.0) * scale), ui.id().with(("big_dock", slot)), Sense::click());
                let active = slot == self.big_picture.filter;
                let focused = self.big_picture.dock_cursor == Some(slot);
                if active {
                    painter.circle_filled(center, 43.0 * scale, Color32::from_rgba_unmultiplied(244, 49, 51, 55));
                }
                let fill = if active { ACCENT_GREEN } else { Color32::from_rgb(52, 61, 68) };
                painter.circle(center, 36.0 * scale, fill, Stroke::new(2.0 * scale, if active { ACCENT_LIGHT } else { BORDER_SUBTLE }));
                draw_dock_icon(&painter, center, scale, slot, fill);
                if focused {
                    painter.circle_stroke(center, 42.0 * scale, Stroke::new(2.0 * scale, Color32::from_rgb(91, 223, 244)));
                }
                if focused || (active && self.big_picture.dock_cursor.is_none()) || response.hovered() {
                    painter.text(center - vec2(0.0, 75.0) * scale, Align2::CENTER_CENTER, name, FontId::proportional(13.0 * scale), TEXT_PRIMARY);
                }
                if response.clicked() || (activate_dock && focused) {
                    match slot {
                        0..=5 => {
                            self.big_picture.filter = slot;
                            self.big_picture.dock_cursor = None;
                        }
                        6 => self.big_picture.panel = Some(Panel::Cores),
                        7 => self.big_picture.panel = Some(Panel::Controls),
                        8 => self.big_picture.panel = Some(Panel::Settings),
                        9 => {
                            self.choose_folder_dialog();
                            self.big_picture.artwork.clear();
                        }
                        _ => self.toggle_big_picture(ctx),
                    }
                }
            }
            label(42.0, 652.0, "Cima: jogos  |  Baixo: menu", 13.0, TEXT_MUTED);
            let status = game.map_or("Biblioteca", |rom| rom.console.engine_label());
            label(42.0, 707.0, &format!("{status}  |  Teclado  |  {} ROMs", self.library_roms.len()), 13.0, TEXT_MUTED);
            for (x, action, text) in [
                (828.0, Action::Navigate, "Navegar"),
                (956.0, Action::Play, if self.big_picture.dock_cursor.is_some() { "Confirmar" } else { "Jogar" }),
                (1080.0, Action::Search, "Buscar"),
                (1174.0, Action::Library, "Biblioteca"),
            ] {
                draw_shortcut(&painter, point(x, 707.0), scale, prompts, action, text);
            }
            if button(ui, rect(1080.0, 694.0, 93.0, 28.0), "big_search").clicked() {
                self.big_picture.panel = Some(Panel::Search);
            }
            if button(ui, rect(1174.0, 694.0, 110.0, 28.0), "big_library").clicked() {
                self.big_picture.panel = Some(Panel::Library);
            }
            if let Some(error) = &self.error_message {
                label(85.0, 509.0, error, 16.0, ACCENT_LIGHT);
            }
        });

        if let Some(panel) = self.big_picture.panel {
            let mut open = true;
            let title = match panel {
                Panel::Search => "Buscar jogos",
                Panel::Options => "Opções do jogo",
                Panel::Library => "Todos os jogos",
                Panel::Cores => "Cores",
                Panel::Controls => "Controles",
                Panel::Settings => "Configurações",
            };
            egui::Window::new(title).open(&mut open).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .default_width(450.0).show(ctx, |ui| match panel {
                    Panel::Search => {
                        let field = ui.text_edit_singleline(&mut self.big_picture.query);
                        field.request_focus();
                        if ui.button("Concluir").clicked() || ctx.input(|input| input.key_pressed(Key::Enter)) {
                            self.big_picture.panel = None;
                        }
                    }
                    Panel::Options => {
                        if let Some(path) = self.selected_rom.clone() {
                            if ui.button("Jogar").clicked() { launch = Some(path.clone()); }
                            if ui.button("Escolher capa…").clicked() {
                                if let Some(file) = rfd::FileDialog::new()
                                    .add_filter("Capas", &["png", "jpg", "jpeg"])
                                    .pick_file()
                                {
                                    match load_box_art(ctx, &file) {
                                        Ok(texture) => {
                                            self.config.box_art.insert(path.clone(), file);
                                            self.config.save();
                                            self.big_picture.artwork.insert(path.clone(), Some(texture));
                                            self.error_message = None;
                                        }
                                        Err(error) => self.error_message = Some(format!("Não foi possível abrir a capa: {error}")),
                                    }
                                }
                            }
                            if self.config.box_art.contains_key(&path) && ui.button("Remover capa escolhida").clicked() {
                                self.config.box_art.remove(&path);
                                self.config.save();
                                self.big_picture.artwork.remove(&path);
                            }

                            let favorite = self.config.is_favorite(&path);
                            if ui.button(if favorite { "Remover dos favoritos" } else { "Adicionar aos favoritos" }).clicked() {
                                self.config.toggle_favorite(&path);
                                self.config.save();
                            }
                        }
                    }
                    Panel::Library => {
                        if ui.button("Adicionar pasta").clicked() { self.choose_folder_dialog(); }
                        if ui.button("Abrir ROM").clicked() { self.open_rom_dialog(); }
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for game in &self.library_roms {
                                if ui.selectable_label(self.selected_rom.as_ref() == Some(&game.path), &game.title).clicked() {
                                    self.selected_rom = Some(game.path.clone());
                                    self.big_picture.filter = 0;
                                    self.big_picture.query.clear();
                                    self.big_picture.panel = None;
                                }
                            }
                        });
                    }
                    Panel::Cores => self.draw_cores_tab(ui),
                    Panel::Controls => self.draw_controllers_tab(ui),
                    Panel::Settings => self.draw_settings_tab(ui),
                });
            if !open { self.big_picture.panel = None; }
        }
        if let Some(path) = launch { self.launch_rom(&path); }
        if self.in_game || self.ps1_window.is_some() { self.big_picture.panel = None; }
    }
}

fn load_box_art(ctx: &egui::Context, path: &Path) -> Result<egui::TextureHandle, image::ImageError> {
    let rgba = image::open(path)?.thumbnail(768, 768).into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(ctx.load_texture(
        path.to_string_lossy(),
        egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
        egui::TextureOptions::LINEAR,
    ))
}

fn draw_box_art(
    painter: &egui::Painter,
    area: Rect,
    scale: f32,
    rom: &RomEntry,
    artwork: Option<&egui::TextureHandle>,
) {
    let inside = area.shrink(5.0 * scale);
    let art = painter.with_clip_rect(inside);
    let (accent, background) = match rom.console {
        ConsoleKind::GameBoyDmg => (Color32::from_rgb(167, 185, 108), Color32::from_rgb(34, 47, 36)),
        ConsoleKind::GameBoyAdvance => (Color32::from_rgb(189, 168, 245), Color32::from_rgb(43, 33, 64)),
        ConsoleKind::Snes => (ACCENT_LIGHT, Color32::from_rgb(52, 34, 51)),
        ConsoleKind::Ps1 => (Color32::from_rgb(128, 193, 245), Color32::from_rgb(30, 42, 59)),
        ConsoleKind::N64 => (Color32::from_rgb(119, 218, 145), Color32::from_rgb(26, 57, 41)),
    };
    if let Some(texture) = artwork {
        let size = texture.size_vec2();
        let fit = (inside.width() / size.x).min(inside.height() / size.y);
        art.rect_filled(inside, 5.0 * scale, Color32::from_rgb(12, 14, 18));
        art.image(
            texture.id(),
            Rect::from_center_size(inside.center(), size * fit),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }

    art.rect_filled(inside, 5.0 * scale, background);
    let band = Rect::from_min_size(
        pos2(inside.left(), inside.bottom() - 24.0 * scale),
        vec2(inside.width(), 24.0 * scale),
    );
    art.rect_filled(band, 3.0 * scale, Color32::from_rgb(16, 18, 23));
    art.text(band.center(), Align2::CENTER_CENTER, rom.console.short_tag(), FontId::proportional(12.0 * scale), accent);
    let title = art.layout(rom.title.clone(), FontId::proportional(17.0 * scale), TEXT_PRIMARY, inside.width() - 20.0 * scale);
    let mut title_area = inside.shrink(10.0 * scale);
    title_area.max.y = band.top() - 6.0 * scale;
    art.with_clip_rect(title_area).galley(
        title_area.center() - title.size() * 0.5,
        title,
        TEXT_PRIMARY,
    );
}

#[derive(Clone, Copy)]
enum Shortcuts {
    Keyboard,
    Xbox,
    PlayStation,
}

#[derive(Clone, Copy)]
enum Action {
    Navigate,
    Play,
    Options,
    Search,
    Library,
    Back,
}

fn draw_shortcut(
    painter: &egui::Painter,
    start: egui::Pos2,
    scale: f32,
    layout: Shortcuts,
    action: Action,
    description: &str,
) {
    use Action::*;
    use Shortcuts::*;

    let key = match (layout, action) {
        (Keyboard, Navigate) => "Setas",
        (Keyboard, Play) => "Enter",
        (Keyboard, Options) => "F2",
        (Keyboard, Search) => "F3",
        (Keyboard, Library) => "F4",
        (Keyboard, Back) => "Esc",
        (Xbox | PlayStation, Navigate) => "D-pad",
        (Xbox, Play) => "A",
        (Xbox, Options) => "X",
        (Xbox, Search) => "Y",
        (Xbox, Library) => "Menu",
        (Xbox, Back) => "B",
        (PlayStation, Library) => "Options",
        (PlayStation, _) => "",
    };
    let font = FontId::proportional(12.0 * scale);
    let width = if key.is_empty() {
        20.0 * scale
    } else {
        painter.layout_no_wrap(key.into(), font.clone(), TEXT_PRIMARY).size().x + 12.0 * scale
    };
    let center = start + vec2(width / 2.0, 0.0);
    let badge = Rect::from_center_size(center, vec2(width, 20.0 * scale));
    painter.rect(badge, 6.0 * scale, BG_CARD, Stroke::new(scale, BORDER_SUBTLE));

    if key.is_empty() {
        let point = |x, y| center + vec2(x, y) * scale;
        let stroke = Stroke::new(1.5 * scale, TEXT_PRIMARY);
        match action {
            Play => {
                painter.line_segment([point(-4.0, -4.0), point(4.0, 4.0)], stroke);
                painter.line_segment([point(-4.0, 4.0), point(4.0, -4.0)], stroke);
            }
            Options => {
                painter.rect_stroke(Rect::from_center_size(center, vec2(8.0, 8.0) * scale), 0.0, stroke);
            }
            Search => {
                painter.add(egui::Shape::closed_line(
                    vec![point(0.0, -5.0), point(5.0, 4.0), point(-5.0, 4.0)],
                    stroke,
                ));
            }
            Back => {
                painter.circle_stroke(center, 4.5 * scale, stroke);
            }
            Navigate | Library => {}
        }
    } else {
        painter.text(center, Align2::CENTER_CENTER, key, font, TEXT_PRIMARY);
    }

    painter.text(
        start + vec2(width + 6.0 * scale, 0.0),
        Align2::LEFT_CENTER,
        description,
        FontId::proportional(14.0 * scale),
        TEXT_PRIMARY,
    );
}
