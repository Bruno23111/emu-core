#![forbid(unsafe_code)]

mod app;
mod audio;
mod config;
mod game_state;
mod ps1_preview;

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process;
use std::sync::Arc;

use eframe::egui;
use emu_core::{EmulatorCore, RGBA_BYTES_PER_PIXEL};
use emu_gb::GameBoy;
use emu_gba::GameBoyAdvance;
use emu_n64::N64;
use emu_snes::Snes;

use crate::app::EmuApp;

const DEFAULT_HEADLESS_FRAMES: u64 = 60;

fn main() {
    let mut paths = env::args_os().skip(1);
    if paths.next().as_deref() == Some(std::ffi::OsStr::new("--ps1")) {
        let (Some(bios), Some(disc), None) = (paths.next(), paths.next(), paths.next()) else {
            eprintln!("Uso: emu-frontend --ps1 <bios.bin> <disco.cue>");
            process::exit(2);
        };
        if let Err(error) = ps1_preview::run(&PathBuf::from(bios), &PathBuf::from(disc)) {
            eprintln!("Não foi possível abrir o PS1: {error}");
            process::exit(1);
        }
        return;
    }

    let args: Vec<String> = env::args().collect();
    let mut rom_path: Option<PathBuf> = None;
    let mut headless_frames: Option<u64> = None;
    let mut dump_ppm: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--dump-ppm" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Falta o caminho após --dump-ppm");
                    process::exit(1);
                }
                dump_ppm = Some(args[i].clone());
                if headless_frames.is_none() {
                    headless_frames = Some(DEFAULT_HEADLESS_FRAMES);
                }
            }
            "--headless" => {
                if headless_frames.is_none() {
                    headless_frames = Some(DEFAULT_HEADLESS_FRAMES);
                }
            }
            arg if rom_path.is_none() => {
                rom_path = Some(PathBuf::from(arg));
            }
            arg => match arg.parse::<u64>() {
                Ok(n) => headless_frames = Some(n),
                Err(err) => {
                    eprintln!("Número de frames inválido '{}': {}", arg, err);
                    process::exit(1);
                }
            },
        }
        i += 1;
    }

    if let Some(frames) = headless_frames {
        let Some(path) = rom_path else {
            eprintln!(
                "Uso headless: {} <rom> [frames] [--dump-ppm <saida.ppm>]",
                args[0]
            );
            process::exit(1);
        };
        run_headless(&path, frames, dump_ppm.as_deref());
    } else {
        run_gui(rom_path);
    }
}

fn run_gui(initial_rom: Option<PathBuf>) {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1240.0, 760.0])
        .with_min_inner_size([920.0, 600.0])
        .with_title("EMU-CORE — Multi-Emulator Platform");

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        "EMU-CORE",
        options,
        Box::new(move |cc| Ok(Box::new(EmuApp::new(cc, initial_rom)))),
    ) {
        eprintln!("Erro ao iniciar interface gráfica: {}", err);
        process::exit(1);
    }
}

fn load_window_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/icon.png");
    let img = image::load_from_memory(bytes)
        .ok()?
        .resize_exact(64, 64, image::imageops::FilterType::Lanczos3);
    let rgba = img.to_rgba8();
    Some(egui::IconData {
        rgba: rgba.into_raw(),
        width: 64,
        height: 64,
    })
}

const MGBA_LIBRARY_ENV: &str = "EMU_GBA_MGBA_CORE";
const MGBA_LIBRARY_FILE: &str = "mgba_libretro.so";

fn mgba_library() -> Option<PathBuf> {
    if let Some(path) = env::var_os(MGBA_LIBRARY_ENV) {
        return Some(PathBuf::from(path));
    }

    if let Ok(executable) = env::current_exe() {
        let packaged_core = executable.with_file_name(MGBA_LIBRARY_FILE);
        if packaged_core.is_file() {
            return Some(packaged_core);
        }
        if let Some(target_dir) = executable.ancestors().nth(2) {
            let built_core = target_dir.join("gba-compat").join(MGBA_LIBRARY_FILE);
            if built_core.is_file() {
                return Some(built_core);
            }
        }
    }

    let local_core = PathBuf::from("target/gba-compat").join(MGBA_LIBRARY_FILE);
    local_core.is_file().then_some(local_core)
}

fn gba_core(persistent: bool) -> Result<Box<dyn EmulatorCore>, String> {
    match mgba_library() {
        Some(library) => emu_gba_compat::Mgba::open(
            &library,
            persistent.then(|| PathBuf::from("save-states")),
        ).map(|core| Box::new(core) as Box<dyn EmulatorCore>),
        None => Ok(Box::new(GameBoyAdvance::default())),
    }
}

fn run_headless(rom_path: &PathBuf, frames: u64, dump_ppm: Option<&str>) {
    let rom_bytes = match fs::read(rom_path) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!("Erro ao ler ROM '{}': {}", rom_path.display(), err);
            process::exit(1);
        }
    };

    let extension = rom_path.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
    let mut core: Box<dyn EmulatorCore> = if extension.eq_ignore_ascii_case("z64") {
        Box::new(N64::default())
    } else if extension.eq_ignore_ascii_case("gba") {
        match gba_core(false) {
            Ok(core) => core,
            Err(error) => {
                eprintln!("{error}");
                process::exit(1);
            }
        }
    } else if extension.eq_ignore_ascii_case("sfc") || extension.eq_ignore_ascii_case("smc") {
        Box::new(Snes::new())
    } else {
        Box::new(GameBoy::new())
    };
    if let Err(err) = core.load_rom(&rom_bytes) {
        eprintln!("Erro ao carregar ROM: {}", err);
        process::exit(1);
    }

    let mut stdout = io::stdout().lock();
    for _ in 0..frames {
        core.step_frame();
        if let Some(error) = core.runtime_error() {
            eprintln!("{error}");
            process::exit(1);
        }
        let _ = core.take_audio_samples();
        let serial = core.take_serial_output();
        if !serial.is_empty() {
            let text = String::from_utf8_lossy(&serial);
            if let Err(err) = write!(stdout, "{}", text) {
                eprintln!("Erro ao escrever no stdout: {}", err);
                process::exit(1);
            }
            let _ = stdout.flush();
        }
    }

    if let Some(ppm_path) = dump_ppm {
        if let Err(err) = write_ppm(ppm_path, core.as_ref()) {
            eprintln!("Erro ao salvar PPM '{}': {}", ppm_path, err);
            process::exit(1);
        }
    }
}

fn write_ppm(path: &str, core: &dyn EmulatorCore) -> io::Result<()> {
    let spec = core.video_spec();
    let rgba = core.framebuffer_rgba();
    let mut file = fs::File::create(path)?;
    writeln!(file, "P6\n{} {}\n255", spec.width, spec.height)?;
    for pixel in rgba.chunks_exact(RGBA_BYTES_PER_PIXEL) {
        file.write_all(&pixel[..3])?;
    }
    Ok(())
}
