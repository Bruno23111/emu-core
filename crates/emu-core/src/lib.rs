#![forbid(unsafe_code)]

/// Number of bytes per pixel in the RGBA8888 framebuffer format.
pub const RGBA_BYTES_PER_PIXEL: usize = 4;

/// Standard digital joypad state shared across emulator cores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct JoypadState {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub a: bool,
    pub b: bool,
    pub x: bool,
    pub y: bool,
    pub l: bool,
    pub r: bool,
    pub start: bool,
    pub select: bool,
}

/// Native video output dimensions of an emulator core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoSpec {
    pub width: u32,
    pub height: u32,
}

/// Hardware-agnostic interface implemented by all console emulation cores.
pub trait EmulatorCore {
    /// Returns the native resolution of the emulated console.
    fn video_spec(&self) -> VideoSpec;

    /// Duration of one video frame at the core's nominal refresh rate.
    fn frame_duration_secs(&self) -> f64 {
        1.0 / 60.0
    }

    /// Loads a ROM image into the core, returning a human-readable error if invalid.
    fn load_rom(&mut self, rom: &[u8]) -> Result<(), String>;

    /// Resets the emulated hardware to its initial power-on / post-boot state.
    fn reset(&mut self);

    /// Advances the emulation by one complete video frame.
    fn step_frame(&mut self);

    /// Returns a fatal emulation error, if the core has stopped.
    fn runtime_error(&self) -> Option<&str> {
        None
    }

    /// Returns the current framebuffer in RGBA8888 format (`width * height * 4` bytes).
    fn framebuffer_rgba(&self) -> &[u8];

    /// Updates the current joypad button state.
    fn set_joypad(&mut self, state: JoypadState);

    /// Updates the primary analog stick in the range -1 to 1, with positive Y up.
    fn set_analog_stick(&mut self, _x: f32, _y: f32) {}

    /// Updates auxiliary directional buttons in up, down, left, right order.
    fn set_auxiliary_directions(&mut self, _directions: [bool; 4]) {}

    /// Returns the identifier of the loaded cartridge for per-ROM save states.
    fn save_state_id(&self) -> Option<u64> {
        None
    }

    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        Err("Este núcleo não oferece estados salvos.".into())
    }

    fn load_state(&mut self, _bytes: &[u8]) -> Result<(), String> {
        Err("Este núcleo não oferece estados salvos.".into())
    }

    /// Drains and returns any bytes written to the serial output port, if supported.
    fn take_serial_output(&mut self) -> Vec<u8> {
        Vec::new()
    }

    /// Drains and returns interleaved stereo `f32` audio samples (`L, R, ...`) at `44_100 Hz`.
    fn take_audio_samples(&mut self) -> Vec<f32> {
        Vec::new()
    }
}
