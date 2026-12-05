use crate::{audio::{AudioOutput, AudioSink}, config::AppConfig};
use eframe::egui::{self, Color32, Key};
use emu_ps1::{disc::Disc, Ps1, CPU_CLOCK_HZ};
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs};
use std::path::Path;
use std::sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU16, Ordering}};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub fn run(bios: &Path, disc: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let session = Session::open(bios, disc)?;

    let title = disc.file_stem().and_then(|stem| stem.to_str()).unwrap_or("PlayStation");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([880.0, 690.0]),
        ..Default::default()
    };
    eframe::run_native(
        &format!("EMU-CORE — {title}"),
        options,
        Box::new(move |_| Ok(Box::new(Preview {
            session,
            audio: AudioOutput::ps1(AppConfig::load().volume),
            gamepads: Gilrs::new().ok(),
            active_pad: None,
        }))),
    )?;
    Ok(())
}

struct Preview {
    session: Session,
    audio: AudioOutput,
    gamepads: Option<Gilrs>,
    active_pad: Option<GamepadId>,
}

struct Session {
    machine: Option<Ps1>,
    worker: Option<Worker>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
}

struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    buttons: AtomicU16,
    stop: AtomicBool,
    output: Mutex<FrameOutput>,
}

#[derive(Default)]
struct FrameOutput {
    pixels: Vec<u8>,
    size: [usize; 2],
    ready: bool,
    error: Option<String>,
}

impl Worker {
    fn start(machine: Ps1, buttons: u16, ctx: &egui::Context, audio: AudioSink) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            buttons: AtomicU16::new(buttons),
            stop: AtomicBool::new(false),
            output: Mutex::new(FrameOutput::default()),
        });
        let worker_shared = Arc::clone(&shared);
        let ctx = ctx.clone();
        let thread = thread::Builder::new().name("emu-ps1".into())
            .spawn(move || emulate(machine, worker_shared, audio, ctx))?;
        Ok(Self { shared, thread: Some(thread) })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn emulate(mut machine: Ps1, shared: Arc<Shared>, audio: AudioSink, ctx: egui::Context) {
    let mut deadline = Instant::now();
    let mut pixels = Vec::new();
    let mut samples = Vec::new();
    while !shared.stop.load(Ordering::Relaxed) {
        let delay = deadline.saturating_duration_since(Instant::now());
        if !delay.is_zero() {
            // Keep the clock independent of vsync; Drop can interrupt this wait.
            thread::park_timeout(delay);
            continue;
        }

        machine.set_pad_buttons(shared.buttons.load(Ordering::Relaxed));
        let elapsed = machine.run_frame();
        let card_error = machine.take_memory_card_error();
        let error = elapsed.as_ref().err().map(|&error| machine.describe_fault(error)).or(card_error);
        if let Some(error) = &error {
            eprintln!("PS1: {error}");
        }
        machine.take_audio_samples(&mut samples);
        audio.push_samples(&samples);
        let debug = machine.take_debug_output();
        if !debug.is_empty() {
            eprint!("{}", String::from_utf8_lossy(&debug));
        }

        let size = machine.render_rgb(&mut pixels);
        if let Ok(mut output) = shared.output.lock() {
            // If the UI skipped a refresh, replace the old video frame.
            // Audio is queued independently so those samples are retained.
            std::mem::swap(&mut pixels, &mut output.pixels);
            output.size = size;
            output.ready = true;
            if error.is_some() {
                output.error = error;
            }
        }
        ctx.request_repaint();
        let Ok(clocks) = elapsed else { break };
        let period = Duration::from_secs_f64(f64::from(clocks) / f64::from(CPU_CLOCK_HZ));
        deadline += period;
        // Limit catch-up after a long OS stall. The core never skips emulated frames.
        let now = Instant::now();
        if now.saturating_duration_since(deadline) > period * 2 {
            deadline = now;
        }
    }
}

impl Preview {
    fn poll_gamepads(&mut self) {
        if let Some(gamepads) = &mut self.gamepads {
            while let Some(event) = gamepads.next_event() {
                if matches!(event.event, EventType::ButtonPressed(_, _) | EventType::AxisChanged(Axis::LeftStickX | Axis::LeftStickY, _, _)) {
                    self.active_pad = Some(event.id);
                }
            }
        }
    }

    fn player_gamepad(&self) -> Option<gilrs::Gamepad<'_>> {
        let gamepads = self.gamepads.as_ref()?;
        self.active_pad.and_then(|id| gamepads.connected_gamepad(id))
            .or_else(|| gamepads.gamepads().next().map(|(_, pad)| pad))
    }
}

fn read_buttons(ctx: &egui::Context, pad: Option<gilrs::Gamepad<'_>>) -> u16 {
    let down = |button| pad.as_ref().is_some_and(|pad| pad.is_pressed(button));
    let x = pad.as_ref().map_or(0.0, |pad| pad.value(Axis::LeftStickX));
    let y = pad.as_ref().map_or(0.0, |pad| pad.value(Axis::LeftStickY));
    ctx.input(|input| {
        // The digital pad sends Select, L3, R3, Start, directions, triggers and face buttons.
        let buttons = [
            input.key_down(Key::Backspace) || down(Button::Select),
            false,
            false,
            input.key_down(Key::Enter) || down(Button::Start),
            input.key_down(Key::ArrowUp) || down(Button::DPadUp) || y > 0.5,
            input.key_down(Key::ArrowRight) || down(Button::DPadRight) || x > 0.5,
            input.key_down(Key::ArrowDown) || down(Button::DPadDown) || y < -0.5,
            input.key_down(Key::ArrowLeft) || down(Button::DPadLeft) || x < -0.5,
            input.key_down(Key::Q) || down(Button::LeftTrigger2),
            input.key_down(Key::E) || down(Button::RightTrigger2),
            input.key_down(Key::A) || down(Button::LeftTrigger),
            input.key_down(Key::S) || down(Button::RightTrigger),
            input.key_down(Key::V) || down(Button::North),
            input.key_down(Key::X) || down(Button::East),
            input.key_down(Key::Z) || down(Button::South),
            input.key_down(Key::C) || down(Button::West),
        ];
        buttons.into_iter().enumerate().fold(0, |bits, (index, pressed)| {
            bits | (u16::from(pressed) << index)
        })
    })
}

impl eframe::App for Preview {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if ctx.input(|input| input.key_pressed(Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if ctx.input(|input| input.key_pressed(Key::F11)) {
            let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        self.poll_gamepads();
        let buttons = read_buttons(ctx, self.player_gamepad());
        self.session.draw(ctx, buttons, &self.audio);
    }
}

impl Session {
    fn open(bios: &Path, disc: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let mut machine = Ps1::from_bios(&std::fs::read(bios)?)?;
        machine.insert_disc(Disc::open(disc)?);
        let card = Path::new("save-states/ps1-slot1.mcr");
        machine.mount_memory_card(card).map_err(|error| {
            std::io::Error::new(error.kind(), format!("{}: {error}", card.display()))
        })?;
        Ok(Self {
            machine: Some(machine),
            worker: None,
            texture: None,
            error: None,
        })
    }

    fn draw(&mut self, ctx: &egui::Context, buttons: u16, audio: &AudioOutput) {
        if let Some(machine) = self.machine.take() {
            match Worker::start(machine, buttons, ctx, audio.sink()) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => self.error = Some(format!("Não foi possível iniciar o PS1: {error}")),
            }
        }
        if let Some(worker) = &self.worker {
            worker.shared.buttons.store(buttons, Ordering::Relaxed);
            let image = worker.shared.output.lock().ok().and_then(|mut output| {
                self.error = output.error.take().or(self.error.take());
                if !output.ready {
                    return None;
                }
                output.ready = false;
                Some(egui::ColorImage::from_rgb(output.size, &output.pixels))
            });
            if let Some(image) = image {
                let filter = egui::TextureOptions::NEAREST;
                if let Some(texture) = &mut self.texture {
                    texture.set(image, filter);
                } else {
                    self.texture = Some(ctx.load_texture("ps1-screen", image, filter));
                }
            }
        }

        egui::TopBottomPanel::bottom("ps1_input").show(ctx, |ui| {
            ui.label("Setas: mover   Enter: Start   Z: cruz   X: círculo   C: quadrado   V: triângulo   F11: tela cheia   Esc: fechar");
            if let Some(error) = &self.error {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Copiar erro").clicked() {
                        ctx.copy_text(error.clone());
                    }
                    ui.colored_label(Color32::LIGHT_RED, error);
                });
            }
        });
        egui::CentralPanel::default().frame(egui::Frame::none().fill(Color32::BLACK)).show(ctx, |ui| {
            if let Some(texture) = &self.texture {
                let area = ui.max_rect();
                let height = area.height().min(area.width() * 0.75);
                let screen = egui::Rect::from_center_size(area.center(), egui::vec2(height * 4.0 / 3.0, height));
                ui.painter().image(texture.id(), screen, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
            }
        });
    }
}
