#![deny(unsafe_op_in_unsafe_fn)]

mod libretro;

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use emu_core::{EmulatorCore, JoypadState, VideoSpec};
use libretro::{Api, Frontend, HEIGHT, WIDTH};

static ACTIVE: AtomicBool = AtomicBool::new(false);
const MAX_SAVE_BYTES: usize = 128 * 1024;
const MAX_CORE_STATE_BYTES: usize = 4 * 1024 * 1024;
const STATE_MAGIC: &[u8; 8] = b"EMUGBA01";
const FRAME_BYTES: usize = WIDTH * HEIGHT * emu_core::RGBA_BYTES_PER_PIXEL;

pub struct Mgba {
    api: Api,
    frontend: Frontend,
    loaded: bool,
    rom_id: Option<u64>,
    save_directory: Option<PathBuf>,
    save_path: Option<PathBuf>,
    saved_bytes: Vec<u8>,
    frames_since_save: u8,
    error: Option<String>,
}

impl Mgba {
    pub fn open(library: &Path, save_directory: Option<PathBuf>) -> Result<Self, String> {
        if ACTIVE.swap(true, Ordering::AcqRel) {
            return Err("mGBA: já existe uma sessão ativa.".into());
        }
        let api = match Api::open(library) {
            Ok(api) => api,
            Err(error) => {
                ACTIVE.store(false, Ordering::Release);
                return Err(error);
            }
        };
        let mut frontend = Frontend::default();
        api.init(&mut frontend);
        Ok(Self {
            api,
            frontend,
            loaded: false,
            rom_id: None,
            save_directory,
            save_path: None,
            saved_bytes: Vec::new(),
            frames_since_save: 0,
            error: None,
        })
    }

    fn disk_save(&mut self) -> io::Result<()> {
        let Some(path) = &self.save_path else { return Ok(()) };
        let bytes = self.api.save_ram(&mut self.frontend);
        if bytes.is_empty() || bytes == self.saved_bytes
            || (self.saved_bytes.is_empty() && bytes.iter().all(|&byte| byte == 0xff))
        {
            return Ok(());
        }
        let directory = path.parent().expect("save path is inside save directory");
        fs::create_dir_all(directory)?;
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        use io::Write;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        self.saved_bytes = bytes;
        Ok(())
    }
}

impl Drop for Mgba {
    fn drop(&mut self) {
        if self.loaded {
            if let Err(error) = self.disk_save() {
                eprintln!("mGBA: erro ao gravar o save: {error}");
            }
            self.api.unload(&mut self.frontend);
        }
        self.api.deinit(&mut self.frontend);
        ACTIVE.store(false, Ordering::Release);
    }
}

impl EmulatorCore for Mgba {
    fn video_spec(&self) -> VideoSpec {
        VideoSpec { width: WIDTH as u32, height: HEIGHT as u32 }
    }

    fn frame_duration_secs(&self) -> f64 {
        1.0 / self.frontend.fps
    }

    fn load_rom(&mut self, rom: &[u8]) -> Result<(), String> {
        if !(0xc0..=32 * 1024 * 1024).contains(&rom.len()) || rom[0xb2] != 0x96 {
            return Err("mGBA: cartucho de Game Boy Advance inválido.".into());
        }
        if self.loaded {
            self.disk_save().map_err(|error| format!("mGBA: erro ao gravar o save: {error}"))?;
        }
        let rom_id = rom.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        let save_path = self.save_directory.as_ref()
            .map(|directory| directory.join(format!("gba-{rom_id:016x}.sav")));
        let saved_bytes = match &save_path {
            Some(path) => match fs::File::open(path) {
                Ok(file) => {
                    use io::Read;
                    let mut bytes = Vec::new();
                    file.take((MAX_SAVE_BYTES + 1) as u64).read_to_end(&mut bytes)
                        .map_err(|error| format!("mGBA: erro ao ler o save: {error}"))?;
                    if bytes.len() > MAX_SAVE_BYTES {
                        return Err("mGBA: save de cartucho grande demais.".into());
                    }
                    bytes
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => return Err(format!("mGBA: erro ao abrir o save: {error}")),
            },
            None => Vec::new(),
        };

        if self.loaded {
            self.api.unload(&mut self.frontend);
        }
        self.frontend.clear_game();
        self.loaded = self.api.load(&mut self.frontend, rom);
        self.rom_id = self.loaded.then_some(rom_id);
        if !self.loaded {
            self.error = Some("mGBA: não foi possível carregar a ROM.".into());
            return Err(self.error.clone().unwrap());
        }
        self.api.load_save_ram(&mut self.frontend, &saved_bytes);
        self.saved_bytes = saved_bytes;
        self.save_path = save_path;
        self.frames_since_save = 0;
        self.error = None;
        Ok(())
    }

    fn reset(&mut self) {
        if self.loaded {
            self.api.reset(&mut self.frontend);
            self.frontend.clear_game();
            self.error = None;
        }
    }

    fn step_frame(&mut self) {
        if !self.loaded || self.error.is_some() {
            return;
        }
        self.api.run(&mut self.frontend);
        if self.save_path.is_some() {
            self.frames_since_save += 1;
            if self.frames_since_save == 60 {
                self.frames_since_save = 0;
                if let Err(error) = self.disk_save() {
                    self.error = Some(format!("mGBA: erro ao gravar o save: {error}"));
                }
            }
        }
    }

    fn runtime_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn framebuffer_rgba(&self) -> &[u8] {
        &self.frontend.video
    }

    fn save_state_id(&self) -> Option<u64> {
        self.rom_id.map(|id| id ^ u64::from_le_bytes(*STATE_MAGIC))
    }

    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        let id = self.rom_id.ok_or("mGBA: nenhum cartucho carregado.")?;
        let state = self.api.save_state(&mut self.frontend)?;
        let mut bytes = Vec::with_capacity(20 + FRAME_BYTES + state.len());
        bytes.extend_from_slice(STATE_MAGIC);
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.extend_from_slice(&(state.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&self.frontend.video);
        bytes.extend_from_slice(&state);
        Ok(bytes)
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let id = self.rom_id.ok_or("mGBA: nenhum cartucho carregado.")?;
        let bytes = bytes.strip_prefix(STATE_MAGIC).ok_or("mGBA: formato de estado inválido.")?;
        let bytes = bytes.strip_prefix(id.to_le_bytes().as_slice())
            .ok_or("mGBA: o estado não pertence a este cartucho.")?;
        let (size, bytes) = bytes.split_first_chunk::<4>().ok_or("mGBA: estado incompleto.")?;
        let (frame, state) = bytes.split_at_checked(FRAME_BYTES).ok_or("mGBA: estado incompleto.")?;
        if state.len() != u32::from_le_bytes(*size) as usize
            || !(1..=MAX_CORE_STATE_BYTES).contains(&state.len())
        {
            return Err("mGBA: tamanho de estado inválido.".into());
        }
        if !self.api.load_state(&mut self.frontend, state) {
            return Err("mGBA: estado inválido ou incompatível.".into());
        }
        self.frontend.clear_game();
        self.frontend.video.copy_from_slice(frame);
        self.error = None;
        Ok(())
    }

    fn set_joypad(&mut self, state: JoypadState) {
        self.frontend.keys = [
            state.b, false, state.select, state.start, state.up, state.down, state.left,
            state.right, state.a, false, state.l, state.r,
        ].into_iter().enumerate().fold(0, |mask, (bit, pressed)| {
            mask | (u16::from(pressed) << bit)
        });
    }

    fn take_audio_samples(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.frontend.audio)
    }
}
