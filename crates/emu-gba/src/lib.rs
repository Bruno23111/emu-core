#![forbid(unsafe_code)]

use emu_core::{EmulatorCore, JoypadState, VideoSpec};

const ROM_BASE: u32 = 0x0800_0000;
const EWRAM_SIZE: usize = 256 * 1024;
const IWRAM_SIZE: usize = 32 * 1024;
const VRAM_BASE: u32 = 0x0600_0000;
const DISPCNT: u32 = 0x0400_0000;
const SOUNDCNT_L: u32 = 0x0400_0080;
const SOUNDCNT_L_MASK: u16 = 0xff77;
const SOUNDCNT_H: u32 = 0x0400_0082;
// The FIFO reset bits are commands and do not persist in readback.
const SOUNDCNT_H_MASK: u16 = 0x770f;
const SOUNDCNT_X: u32 = 0x0400_0084;
const SOUND_MASTER_ENABLE: u8 = 0x80;
const SOUNDBIAS: u32 = 0x0400_0088;
const SOUNDBIAS_DEFAULT: u16 = 0x0200;
const SOUNDBIAS_MASK: u16 = 0xc3fe;
const KEYINPUT: u32 = 0x0400_0130;
const KEYS_RELEASED: u16 = 0x03ff;
const WAITCNT: u32 = 0x0400_0204;
const WAITCNT_MASK: u16 = 0x5fff;
const WIDTH: usize = 240;
const HEIGHT: usize = 160;
const FRAME_BYTES: usize = WIDTH * HEIGHT * 4;
const INSTRUCTIONS_PER_FRAME: u32 = 150_000;

mod arm;
mod bios;
mod dma;
mod interrupts;
mod timers;
mod video_timing;
use video_timing::{VideoTiming, FRAME_CYCLES};
use interrupts::Interrupts;
use dma::DmaChannel;
use arm::Arm;

pub struct GameBoyAdvance {
    cpu: Arm,
    rom: Vec<u8>,
    ewram: Vec<u8>,
    iwram: Vec<u8>,
    palette: [u16; 512],
    oam: [u16; 512],
    vram: Vec<u16>,
    display_control: u16,
    sound_psg_mixing: u16,
    sound_mixing: u16,
    sound_control: u8,
    sound_bias: u16,
    wait_control: u16,
    key_input: u16,
    dma: [DmaChannel; 4],
    interrupts: Interrupts,
    timers: timers::Timers,
    video_timing: VideoTiming,
    framebuffer: Vec<u8>,
    error: Option<String>,
}

impl Default for GameBoyAdvance {
    fn default() -> Self {
        Self {
            cpu: Arm::default(),
            rom: Vec::new(),
            ewram: vec![0; EWRAM_SIZE],
            iwram: vec![0; IWRAM_SIZE],
            palette: [0; 512],
            oam: [0; 512],
            vram: vec![0; 96 * 1024 / 2],
            display_control: 0,
            sound_psg_mixing: 0,
            sound_mixing: 0,
            sound_control: 0,
            sound_bias: SOUNDBIAS_DEFAULT,
            wait_control: 0,
            key_input: KEYS_RELEASED,
            dma: Default::default(),
            interrupts: Interrupts::default(),
            timers: timers::Timers::default(),
            video_timing: VideoTiming::default(),
            framebuffer: vec![0; FRAME_BYTES],
            error: None,
        }
    }
}

impl GameBoyAdvance {
    fn read_rom<const N: usize>(&self, address: u32) -> Result<[u8; N], String> {
        let offset = address.wrapping_sub(ROM_BASE) as usize;
        self.rom.get(offset..)
            .and_then(|bytes| bytes.first_chunk::<N>())
            .copied()
            .ok_or_else(|| format!("GBA: leitura de {N} bytes fora da ROM em {address:#010x}."))
    }

    fn read_rom_word(&self, address: u32) -> Result<u32, String> {
        self.read_rom(address).map(u32::from_le_bytes)
    }

    fn read_rom_halfword(&self, address: u32) -> Result<u16, String> {
        self.read_rom(address).map(u16::from_le_bytes)
    }

    fn read_byte(&self, address: u32) -> Result<u8, String> {
        let register = match address & !1 {
            DISPCNT => Some(self.display_control),
            SOUNDCNT_L => Some(self.sound_psg_mixing),
            SOUNDCNT_H => Some(self.sound_mixing),
            SOUNDCNT_X => Some(u16::from(self.sound_control)),
            SOUNDBIAS => Some(self.sound_bias),
            WAITCNT => Some(self.wait_control),
            KEYINPUT => Some(self.key_input),
            _ => self.interrupts.read(address & !1).or_else(|| self.video_timing.read(address & !1)).or_else(|| self.read_dma(address & !1)).or_else(|| self.timers.read(address & !1)),
        };
        if let Some(value) = register {
            return Ok(value.to_le_bytes()[(address & 1) as usize]);
        }
        match address >> 24 {
            0x02 => Ok(self.ewram[address as usize & (EWRAM_SIZE - 1)]),
            0x03 => Ok(self.iwram[address as usize & (IWRAM_SIZE - 1)]),
            0x08..=0x0d => self.read_rom(ROM_BASE | (address & 0x01ff_ffff)).map(|[byte]| byte),
            _ => Err(format!("GBA: leitura de byte não suportada em {address:#010x}.")),
        }
    }

    fn write_byte(&mut self, address: u32, value: u8) -> Result<(), String> {
        if address & !1 == SOUNDBIAS {
            let mut bytes = self.sound_bias.to_le_bytes();
            bytes[(address & 1) as usize] = value;
            return self.write_halfword(SOUNDBIAS, u16::from_le_bytes(bytes));
        }
        if address & !1 == SOUNDCNT_L {
            let mut bytes = self.sound_psg_mixing.to_le_bytes();
            bytes[(address & 1) as usize] = value;
            return self.write_halfword(SOUNDCNT_L, u16::from_le_bytes(bytes));
        }
        if address & !1 == SOUNDCNT_H {
            let mut bytes = self.sound_mixing.to_le_bytes();
            bytes[(address & 1) as usize] = value;
            return self.write_halfword(SOUNDCNT_H, u16::from_le_bytes(bytes));
        }
        if address & !1 == SOUNDCNT_X {
            if address == SOUNDCNT_X {
                self.sound_control = value & SOUND_MASTER_ENABLE;
                if self.sound_control == 0 {
                    self.sound_psg_mixing = 0;
                }
            }
            return Ok(());
        }
        let shift = (address & 1) * 8;
        if let Some(requests) = self.video_timing.write(address & !1, u16::from(value) << shift, 0xff << shift) {
            self.interrupts.request(requests);
            return Ok(());
        }
        if self.timers.write(address & !1, u16::from(value) << shift, 0xff << shift) {
            return Ok(());
        }
        if self.interrupts.write(address & !1, u16::from(value) << shift, 0xff << shift) {
            return Ok(());
        }
        if address & !1 == WAITCNT {
            let mut bytes = self.wait_control.to_le_bytes();
            bytes[(address & 1) as usize] = value;
            self.wait_control = u16::from_le_bytes(bytes) & WAITCNT_MASK;
            return Ok(());
        }
        match address >> 24 {
            0x02 => self.ewram[address as usize & (EWRAM_SIZE - 1)] = value,
            0x03 => self.iwram[address as usize & (IWRAM_SIZE - 1)] = value,
            _ => return Err(format!("GBA: escrita de byte não suportada em {address:#010x}.")),
        }
        Ok(())
    }

    fn read_data_word(&self, address: u32) -> Result<u32, String> {
        let aligned = address & !3;
        let value = match address >> 24 {
            0x02 | 0x03 => return self.read_ram_word(address),
            0x08..=0x0d => self.read_rom_word(ROM_BASE | (aligned & 0x01ff_ffff))?,
            _ => self.read_halfword(aligned)? | (self.read_halfword(aligned + 2)? << 16),
        };
        Ok(value.rotate_right((address & 3) * 8))
    }

    fn write_data_word(&mut self, address: u32, value: u32) -> Result<(), String> {
        if matches!(address >> 24, 0x02 | 0x03) {
            return self.write_ram_word(address, value);
        }
        let aligned = address & !3;
        self.write_halfword(aligned, value as u16)?;
        self.write_halfword(aligned + 2, (value >> 16) as u16)
    }

    fn read_ram_word(&self, address: u32) -> Result<u32, String> {
        let ram = match address >> 24 {
            0x02 => &self.ewram,
            0x03 => &self.iwram,
            _ => return Err(format!("GBA: leitura de palavra não suportada em {address:#010x}.")),
        };
        let offset = address as usize & (ram.len() - 4);
        let value = u32::from_le_bytes(ram[offset..offset + 4].try_into().unwrap());
        Ok(value.rotate_right((address & 3) * 8))
    }

    fn write_ram_word(&mut self, address: u32, value: u32) -> Result<(), String> {
        let ram = match address >> 24 {
            0x02 => &mut self.ewram,
            0x03 => &mut self.iwram,
            _ => return Err(format!("GBA: escrita de palavra não suportada em {address:#010x}.")),
        };
        let offset = address as usize & (ram.len() - 4);
        ram[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    fn read_halfword(&self, address: u32) -> Result<u32, String> {
        let aligned = address & !1;
        let value = if let Some(value) = self.read_dma(aligned) {
            value
        } else {
            self.read_mapped_halfword(aligned)?
        };
        Ok(u32::from(value).rotate_right((address & 1) * 8))
    }

    fn read_mapped_halfword(&self, aligned: u32) -> Result<u16, String> {
        let index = (aligned as usize & 0x3ff) / 2;
        let value = match aligned >> 24 {
            0x05 => self.palette[index],
            0x06 => {
                let index = (aligned - VRAM_BASE) as usize / 2;
                *self.vram.get(index).ok_or_else(|| {
                    format!("GBA: leitura de meia palavra não suportada em {aligned:#010x}.")
                })?
            }
            0x07 => self.oam[index],
            _ => u16::from_le_bytes([self.read_byte(aligned)?, self.read_byte(aligned + 1)?]),
        };
        Ok(value)
    }

    fn write_halfword(&mut self, address: u32, value: u16) -> Result<(), String> {
        if address == SOUNDBIAS {
            self.sound_bias = value & SOUNDBIAS_MASK;
            return Ok(());
        }
        if address == SOUNDCNT_L {
            if self.sound_control != 0 {
                self.sound_psg_mixing = value & SOUNDCNT_L_MASK;
            }
            return Ok(());
        }
        if address == SOUNDCNT_H {
            self.sound_mixing = value & SOUNDCNT_H_MASK;
            return Ok(());
        }
        if address == SOUNDCNT_X {
            return self.write_byte(address, value as u8);
        }
        if let Some(requests) = self.video_timing.write(address, value, u16::MAX) {
            self.interrupts.request(requests);
            return Ok(());
        }
        if self.timers.write(address, value, u16::MAX) {
            return Ok(());
        }
        if self.interrupts.write(address, value, u16::MAX) {
            return Ok(());
        }
        if self.write_dma(address, value)? {
            return Ok(());
        }
        if address == WAITCNT {
            self.wait_control = value & WAITCNT_MASK;
            return Ok(());
        }
        if address == DISPCNT {
            self.display_control = value;
            return Ok(());
        }
        if address & 1 == 0 {
            let index = (address as usize & 0x3ff) / 2;
            match address >> 24 {
                0x02 | 0x03 => {
                    let [low, high] = value.to_le_bytes();
                    self.write_byte(address, low)?;
                    self.write_byte(address + 1, high)?;
                    return Ok(());
                }
                0x05 => {
                    self.palette[index] = value;
                    return Ok(());
                }
                0x07 => {
                    self.oam[index] = value;
                    return Ok(());
                }
                _ => {}
            }

            let index = address.wrapping_sub(VRAM_BASE) as usize / 2;
            if let Some(pixel) = self.vram.get_mut(index) {
                *pixel = value;
                return Ok(());
            }
        }
        Err(format!("GBA: escrita de meia palavra não suportada em {address:#010x}."))
    }

    fn render(&mut self) {
        let forced_blank = self.display_control & 0x80 != 0;
        let mode3 = self.display_control & 7 == 3 && self.display_control & 0x400 != 0;
        for (&color, pixel) in self.vram.iter().zip(self.framebuffer.chunks_exact_mut(4)) {
            let color = if forced_blank { 0x7fff } else if mode3 { color } else { 0 };
            let expand = |shift: u32| {
                let channel = ((color >> shift) & 31) as u8;
                (channel << 3) | (channel >> 2)
            };
            pixel.copy_from_slice(&[expand(0), expand(5), expand(10), 255]);
        }
    }
}

impl EmulatorCore for GameBoyAdvance {
    fn video_spec(&self) -> VideoSpec {
        VideoSpec { width: WIDTH as u32, height: HEIGHT as u32 }
    }

    fn frame_duration_secs(&self) -> f64 {
        f64::from(FRAME_CYCLES) / 16_777_216.0
    }

    fn load_rom(&mut self, rom: &[u8]) -> Result<(), String> {
        if !(0xc0..=32 * 1024 * 1024).contains(&rom.len()) {
            return Err("GBA: tamanho de ROM inválido.".into());
        }
        if rom[0xb2] != 0x96 {
            return Err("GBA: cabeçalho de cartucho inválido.".into());
        }
        self.rom = rom.to_vec();
        self.reset();
        Ok(())
    }

    fn reset(&mut self) {
        self.cpu = Arm::default();
        self.ewram.fill(0);
        self.iwram.fill(0);
        self.palette.fill(0);
        self.oam.fill(0);
        self.vram.fill(0);
        self.display_control = 0;
        self.sound_psg_mixing = 0;
        self.sound_mixing = 0;
        self.sound_control = 0;
        self.sound_bias = SOUNDBIAS_DEFAULT;
        self.wait_control = 0;
        self.dma = Default::default();
        self.interrupts = Interrupts::default();
        self.timers = timers::Timers::default();
        self.video_timing = VideoTiming::default();
        self.error = None;
        self.render();
    }

    fn step_frame(&mut self) {
        if self.rom.is_empty() || self.error.is_some() {
            return;
        }
        let mut cpu = std::mem::take(&mut self.cpu);
        // Distribute LCD clocks across the existing instruction budget
        // until the interpreter can report real CPU timings.
        let mut lcd_clock_fraction = 0;
        for _ in 0..INSTRUCTIONS_PER_FRAME {
            if let Err(error) = cpu.step(self) {
                self.error = Some(error);
                break;
            }
            lcd_clock_fraction += FRAME_CYCLES;
            let clocks = lcd_clock_fraction / INSTRUCTIONS_PER_FRAME;
            lcd_clock_fraction %= INSTRUCTIONS_PER_FRAME;
            self.interrupts.request(self.video_timing.advance(clocks) | self.timers.advance(clocks));
        }
        self.cpu = cpu;
        self.render();
    }

    fn runtime_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn framebuffer_rgba(&self) -> &[u8] {
        &self.framebuffer
    }

    fn set_joypad(&mut self, state: JoypadState) {
        let buttons = [
            state.a, state.b, state.select, state.start, state.right,
            state.left, state.up, state.down, state.r, state.l,
        ];
        self.key_input = KEYS_RELEASED;
        for (bit, pressed) in buttons.into_iter().enumerate() {
            if pressed {
                self.key_input &= !(1 << bit);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_bias_supports_high_byte_read_modify_write() {
        let mut gba = GameBoyAdvance::default();

        let high = gba.read_byte(SOUNDBIAS + 1).unwrap();
        assert_eq!(high, 0x02);
        gba.write_byte(SOUNDBIAS + 1, high | 0x40).unwrap();
        assert_eq!(gba.read_halfword(SOUNDBIAS).unwrap(), 0x4200);

        gba.write_halfword(SOUNDBIAS, u16::MAX).unwrap();
        assert_eq!(gba.read_halfword(SOUNDBIAS).unwrap(), 0xc3fe);
        gba.reset();
        assert_eq!(gba.read_halfword(SOUNDBIAS).unwrap(), 0x0200);
    }

    #[test]
    fn sound_mixing_preserves_only_readable_bits() {
        let mut gba = GameBoyAdvance::default();

        gba.write_halfword(SOUNDCNT_H, u16::MAX).unwrap();
        assert_eq!(gba.read_halfword(SOUNDCNT_H).unwrap(), 0x770f);

        gba.write_byte(SOUNDCNT_H + 1, 0x8b).unwrap();
        assert_eq!(gba.read_halfword(SOUNDCNT_H).unwrap(), 0x030f);

        gba.reset();
        assert_eq!(gba.read_halfword(SOUNDCNT_H).unwrap(), 0);
    }

    #[test]
    fn sound_control_accepts_halfword_writes_and_resets() {
        let mut gba = GameBoyAdvance::default();

        gba.write_halfword(SOUNDCNT_X, u16::MAX).unwrap();
        assert_eq!(gba.read_halfword(SOUNDCNT_X).unwrap(), 0x80);

        gba.write_byte(SOUNDCNT_X + 1, 0xff).unwrap();
        assert_eq!(gba.read_halfword(SOUNDCNT_X).unwrap(), 0x80);

        gba.write_byte(SOUNDCNT_X, 0).unwrap();
        assert_eq!(gba.read_halfword(SOUNDCNT_X).unwrap(), 0);

        gba.write_halfword(SOUNDCNT_X, 0x80).unwrap();
        gba.reset();
        assert_eq!(gba.read_halfword(SOUNDCNT_X).unwrap(), 0);
    }
}
