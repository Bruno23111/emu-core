//! The mGBA libretro ABI. All borrowed callback buffers are copied synchronously.
use std::{
    cell::RefCell,
    ffi::{c_char, c_void, CStr},
    path::Path,
    ptr,
    slice,
};

use libloading::Library;

pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 160;
const SAVE_RAM: u32 = 0;
const SET_PIXEL_FORMAT: u32 = 10;
const GET_INPUT_BITMASKS: u32 = 51 | 0x10000;
const JOYPAD_MASK: u32 = 256;

type Environment = extern "C" fn(u32, *mut c_void) -> bool;
type Video = extern "C" fn(*const c_void, u32, u32, usize);
type Audio = extern "C" fn(i16, i16);
type AudioBatch = extern "C" fn(*const i16, usize) -> usize;
type InputPoll = extern "C" fn();
type InputState = extern "C" fn(u32, u32, u32, u32) -> i16;

#[repr(C)]
struct GameInfo {
    path: *const c_char,
    data: *const c_void,
    size: usize,
    meta: *const c_char,
}

#[repr(C)]
struct SystemInfo {
    name: *const c_char,
    version: *const c_char,
    extensions: *const c_char,
    need_fullpath: bool,
    block_extract: bool,
}

#[repr(C)]
#[derive(Default)]
struct AvInfo {
    base_width: u32,
    base_height: u32,
    max_width: u32,
    max_height: u32,
    aspect_ratio: f32,
    fps: f64,
    sample_rate: f64,
}

pub struct Api {
    set_environment: unsafe extern "C" fn(Environment),
    set_video: unsafe extern "C" fn(Video),
    set_audio: unsafe extern "C" fn(Audio),
    set_audio_batch: unsafe extern "C" fn(AudioBatch),
    set_input_poll: unsafe extern "C" fn(InputPoll),
    set_input_state: unsafe extern "C" fn(InputState),
    init: unsafe extern "C" fn(),
    deinit: unsafe extern "C" fn(),
    load_game: unsafe extern "C" fn(*const GameInfo) -> bool,
    unload: unsafe extern "C" fn(),
    reset: unsafe extern "C" fn(),
    run: unsafe extern "C" fn(),
    serialize_size: unsafe extern "C" fn() -> usize,
    serialize: unsafe extern "C" fn(*mut c_void, usize) -> bool,
    unserialize: unsafe extern "C" fn(*const c_void, usize) -> bool,
    av_info: unsafe extern "C" fn(*mut AvInfo),
    memory_data: unsafe extern "C" fn(u32) -> *mut u8,
    memory_size: unsafe extern "C" fn(u32) -> usize,
    // Keeps all resolved function pointers valid.
    _library: Library,
}

impl Api {
    pub fn open(path: &Path) -> Result<Self, String> {
        // Only the explicitly requested native module is loaded. Its ABI must
        // match the mGBA libretro implementation used by these bindings.
        let library = unsafe { Library::new(path) }
            .map_err(|error| format!("mGBA: não foi possível carregar '{}': {error}", path.display()))?;
        unsafe fn symbol<T: Copy>(library: &Library, name: &str) -> Result<T, String> {
            unsafe { library.get(name.as_bytes()) }.map(|symbol| *symbol)
                .map_err(|error| format!("mGBA: símbolo {name} indisponível: {error}"))
        }
        // Each symbol uses its signature from libretro.h.
        unsafe {
            let version: unsafe extern "C" fn() -> u32 = symbol(&library, "retro_api_version")?;
            let info: unsafe extern "C" fn(*mut SystemInfo) = symbol(&library, "retro_get_system_info")?;
            if version() != 1 {
                return Err("mGBA: versão da API Libretro incompatível.".into());
            }
            let mut system = SystemInfo {
                name: ptr::null(), version: ptr::null(), extensions: ptr::null(),
                need_fullpath: false, block_extract: false,
            };
            info(&mut system);
            if system.name.is_null() || CStr::from_ptr(system.name).to_bytes() != b"mGBA"
                || system.need_fullpath {
                return Err("Selecione o módulo mGBA Libretro com suporte a ROM em memória.".into());
            }

            Ok(Self {
                set_environment: symbol(&library, "retro_set_environment")?,
                set_video: symbol(&library, "retro_set_video_refresh")?,
                set_audio: symbol(&library, "retro_set_audio_sample")?,
                set_audio_batch: symbol(&library, "retro_set_audio_sample_batch")?,
                set_input_poll: symbol(&library, "retro_set_input_poll")?,
                set_input_state: symbol(&library, "retro_set_input_state")?,
                init: symbol(&library, "retro_init")?,
                deinit: symbol(&library, "retro_deinit")?,
                load_game: symbol(&library, "retro_load_game")?,
                unload: symbol(&library, "retro_unload_game")?,
                reset: symbol(&library, "retro_reset")?,
                run: symbol(&library, "retro_run")?,
                serialize_size: symbol(&library, "retro_serialize_size")?,
                serialize: symbol(&library, "retro_serialize")?,
                unserialize: symbol(&library, "retro_unserialize")?,
                av_info: symbol(&library, "retro_get_system_av_info")?,
                memory_data: symbol(&library, "retro_get_memory_data")?,
                memory_size: symbol(&library, "retro_get_memory_size")?,
                _library: library,
            })
        }
    }

    pub fn init(&self, frontend: &mut Frontend) {
        frontend.with_callbacks(|| unsafe {
            (self.set_environment)(environment);
            (self.set_video)(video_refresh);
            (self.set_audio)(audio_sample);
            (self.set_audio_batch)(audio_batch);
            (self.set_input_poll)(input_poll);
            (self.set_input_state)(input_state);
            (self.init)();
        });
    }

    pub fn load(&self, frontend: &mut Frontend, bytes: &[u8]) -> bool {
        // mGBA copies the ROM before returning from retro_load_game.
        let info = GameInfo { path: ptr::null(), data: bytes.as_ptr().cast(), size: bytes.len(), meta: ptr::null() };
        let mut av = AvInfo::default();
        let loaded = frontend.with_callbacks(|| unsafe {
            let loaded = (self.load_game)(&info);
            if loaded {
                (self.av_info)(&mut av);
            }
            loaded
        });
        if loaded {
            if av.fps.is_finite() && av.fps > 0.0 {
                frontend.fps = av.fps;
            }
            if (1.0..=192_000.0).contains(&av.sample_rate) {
                frontend.sample_rate = av.sample_rate.round() as u32;
            }
        }
        loaded
    }

    pub fn run(&self, frontend: &mut Frontend) {
        frontend.with_callbacks(|| unsafe { (self.run)() });
    }

    pub fn save_state(&self, frontend: &mut Frontend) -> Result<Vec<u8>, String> {
        frontend.with_callbacks(|| {
            let size = unsafe { (self.serialize_size)() };
            if !(1..=super::MAX_CORE_STATE_BYTES).contains(&size) {
                return Err("mGBA: tamanho de estado inválido.".into());
            }
            let mut bytes = vec![0; size];
            if !unsafe { (self.serialize)(bytes.as_mut_ptr().cast(), size) } {
                return Err("mGBA: não foi possível salvar o estado.".into());
            }
            Ok(bytes)
        })
    }

    pub fn load_state(&self, frontend: &mut Frontend, bytes: &[u8]) -> bool {
        frontend.with_callbacks(|| unsafe {
            (self.unserialize)(bytes.as_ptr().cast(), bytes.len())
        })
    }

    pub fn reset(&self, frontend: &mut Frontend) {
        frontend.with_callbacks(|| unsafe { (self.reset)() });
    }

    pub fn unload(&self, frontend: &mut Frontend) {
        frontend.with_callbacks(|| unsafe { (self.unload)() });
    }

    pub fn deinit(&self, frontend: &mut Frontend) {
        frontend.with_callbacks(|| unsafe { (self.deinit)() });
    }

    pub fn save_ram(&self, frontend: &mut Frontend) -> Vec<u8> {
        frontend.with_callbacks(|| unsafe {
            let pointer = (self.memory_data)(SAVE_RAM);
            let size = (self.memory_size)(SAVE_RAM);
            if pointer.is_null() || size == 0 || size > super::MAX_SAVE_BYTES {
                return Vec::new();
            }
            slice::from_raw_parts(pointer, size).to_vec()
        })
    }

    pub fn load_save_ram(&self, frontend: &mut Frontend, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        frontend.with_callbacks(|| unsafe {
            let pointer = (self.memory_data)(SAVE_RAM);
            let size = (self.memory_size)(SAVE_RAM);
            if !pointer.is_null() && (1..=super::MAX_SAVE_BYTES).contains(&size) {
                ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len().min(size));
            }
        });
    }
}

pub struct Frontend {
    pub fps: f64,
    pub keys: u16,
    pub video: Vec<u8>,
    pub audio: Vec<f32>,
    format: u32,
    sample_rate: u32,
    audio_phase: u32,
}

impl Default for Frontend {
    fn default() -> Self {
        Self {
            fps: 16_777_216.0 / 280_896.0,
            keys: 0,
            video: vec![0; WIDTH * HEIGHT * 4],
            audio: Vec::new(),
            format: 0,
            sample_rate: 32_768,
            audio_phase: 0,
        }
    }
}

thread_local! {
    static CALLBACKS: RefCell<Option<Frontend>> = const { RefCell::new(None) };
}

impl Frontend {
    fn with_callbacks<T>(&mut self, call: impl FnOnce() -> T) -> T {
        // Move ownership into TLS for the duration of the native call. The
        // callbacks can mutate the buffers without aliasing a Rust reference.
        CALLBACKS.with(|slot| {
            let placeholder = Self { video: Vec::new(), audio: Vec::new(), ..*self };
            assert!(slot.borrow().is_none(), "nested libretro call");
            *slot.borrow_mut() = Some(std::mem::replace(self, placeholder));
            let result = call();
            *self = slot.borrow_mut().take().expect("active libretro callbacks");
            result
        })
    }

    pub fn clear_game(&mut self) {
        self.video.fill(0);
        self.audio.clear();
        self.keys = 0;
        self.audio_phase = 0;
    }

    fn push_audio(&mut self, left: i16, right: i16) {
        self.audio_phase += 44_100;
        while self.audio_phase >= self.sample_rate {
            self.audio_phase -= self.sample_rate;
            self.audio.extend([f32::from(left) / 32_768.0, f32::from(right) / 32_768.0]);
        }
    }
}

fn with_frontend<T>(fallback: T, read: impl FnOnce(&mut Frontend) -> T) -> T {
    CALLBACKS.with(|slot| slot.borrow_mut().as_mut().map_or(fallback, read))
}

extern "C" fn environment(command: u32, data: *mut c_void) -> bool {
    match command {
        SET_PIXEL_FORMAT if !data.is_null() => {
            // Libretro provides a pointer to the requested pixel-format enum.
            let format = unsafe { data.cast::<u32>().read_unaligned() };
            with_frontend(false, |frontend| {
                if format > 2 {
                    return false;
                }
                frontend.format = format;
                true
            })
        }
        GET_INPUT_BITMASKS => true,
        _ => false,
    }
}

extern "C" fn video_refresh(data: *const c_void, width: u32, height: u32, pitch: usize) {
    if data.is_null() || width as usize != WIDTH || height as usize != HEIGHT {
        return;
    }
    with_frontend((), |frontend| {
        let bytes_per_pixel = if frontend.format == 1 { 4 } else { 2 };
        let row_size = WIDTH * bytes_per_pixel;
        if !(row_size..=4096).contains(&pitch) {
            return;
        }
        for y in 0..HEIGHT {
            // Libretro supplies HEIGHT rows with the indicated pitch for this callback.
            let row = unsafe { slice::from_raw_parts(data.cast::<u8>().add(y * pitch), row_size) };
            let output = &mut frontend.video[y * WIDTH * 4..(y + 1) * WIDTH * 4];
            for (src, dst) in row.chunks_exact(bytes_per_pixel).zip(output.chunks_exact_mut(4)) {
                let rgb = match frontend.format {
                    1 => {
                        let value = u32::from_ne_bytes([src[0], src[1], src[2], src[3]]);
                        [(value >> 16) as u8, (value >> 8) as u8, value as u8]
                    }
                    format => {
                        let value = u16::from_ne_bytes([src[0], src[1]]);
                        let expand5 = |value: u16| ((value << 3) | (value >> 2)) as u8;
                        if format == 2 {
                            let green = (value >> 5) & 63;
                            [expand5(value >> 11), ((green << 2) | (green >> 4)) as u8, expand5(value & 31)]
                        } else {
                            [expand5((value >> 10) & 31), expand5((value >> 5) & 31), expand5(value & 31)]
                        }
                    }
                };
                dst.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
    });
}

extern "C" fn audio_sample(left: i16, right: i16) {
    with_frontend((), |frontend| frontend.push_audio(left, right));
}

extern "C" fn audio_batch(data: *const i16, frames: usize) -> usize {
    if data.is_null() || frames > 32768 {
        return 0;
    }
    // The batch callback supplies interleaved stereo samples for these frames.
    let samples = unsafe { slice::from_raw_parts(data, frames * 2) };
    with_frontend(0, |frontend| {
        for stereo in samples.chunks_exact(2) {
            frontend.push_audio(stereo[0], stereo[1]);
        }
        frames
    })
}

extern "C" fn input_poll() {}

extern "C" fn input_state(port: u32, device: u32, _index: u32, id: u32) -> i16 {
    if port != 0 || device != 1 {
        return 0;
    }
    with_frontend(0, |frontend| match id {
        JOYPAD_MASK => frontend.keys as i16,
        0..=15 => ((frontend.keys >> id) & 1) as i16,
        _ => 0,
    })
}
