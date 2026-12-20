#![forbid(unsafe_code)]

pub mod bus;
pub mod audio;
pub mod cartridge;
pub mod cpu;
pub mod ppu;
mod state;

use emu_core::{EmulatorCore, JoypadState, VideoSpec};

use crate::bus::Bus;
use crate::cartridge::Cartridge;
use crate::cpu::Cpu;
use crate::ppu::{MASTER_CYCLES_PER_SCANLINE, SCREEN_HEIGHT, SCREEN_WIDTH, TOTAL_SCANLINES};

/// Total NTSC master cycles per frame (`262 * 1364`).
pub const MASTER_CYCLES_PER_FRAME: u32 = MASTER_CYCLES_PER_SCANLINE * (TOTAL_SCANLINES as u32);
pub const NTSC_FRAME_DURATION_SECS: f64 = MASTER_CYCLES_PER_FRAME as f64 / 21_477_272.0;

/// Super Nintendo Entertainment System (SNES) emulator core — Phase 1.
pub struct Snes {
    pub cpu: Cpu,
    pub bus: Bus,
    rom_data: Vec<u8>,
    frame_cycle_remainder: u32,
    rom_id: Option<u64>,
}

impl Default for Snes {
    fn default() -> Self {
        Self::new()
    }
}

impl Snes {
    pub fn new() -> Self {
        Self {
            cpu: Cpu::new(),
            bus: Bus::new(Cartridge::empty()),
            rom_data: Vec::new(),
            frame_cycle_remainder: 0,
            rom_id: None,
        }
    }
}

impl EmulatorCore for Snes {
    fn video_spec(&self) -> VideoSpec {
        VideoSpec {
            width: SCREEN_WIDTH as u32,
            height: SCREEN_HEIGHT as u32,
        }
    }

    fn load_rom(&mut self, rom: &[u8]) -> Result<(), String> {
        let cartridge = Cartridge::from_bytes(rom)?;
        self.rom_id = Some(cartridge.rom_id());
        self.rom_data = rom.to_vec();
        self.bus = Bus::new(cartridge);
        self.cpu = Cpu::new();
        self.cpu.reset(&mut self.bus);
        self.frame_cycle_remainder = 0;
        Ok(())
    }

    fn reset(&mut self) {
        let cartridge = if self.rom_data.is_empty() {
            Cartridge::empty()
        } else {
            Cartridge::from_bytes(&self.rom_data).unwrap_or_else(|_| Cartridge::empty())
        };
        self.bus = Bus::new(cartridge);
        self.cpu = Cpu::new();
        self.cpu.reset(&mut self.bus);
        self.frame_cycle_remainder = 0;
    }

    fn step_frame(&mut self) {
        let mut cycles = self.frame_cycle_remainder;
        while cycles < MASTER_CYCLES_PER_FRAME {
            let c = self.cpu.step(&mut self.bus);
            self.bus.step_cycles(c);
            cycles += c;
        }
        self.frame_cycle_remainder = cycles - MASTER_CYCLES_PER_FRAME;
    }

    fn framebuffer_rgba(&self) -> &[u8] {
        self.bus.ppu.framebuffer_rgba()
    }

    fn set_joypad(&mut self, state: JoypadState) {
        self.bus.set_joypad(state);
    }

    fn take_audio_samples(&mut self) -> Vec<f32> {
        self.bus.take_audio_samples()
    }

    fn save_state_id(&self) -> Option<u64> {
        self.rom_id
    }

    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        self.encode_state()
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.restore_state(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cartridge::MappingMode;

    fn make_lorom(code: &[u8]) -> Vec<u8> {
        let mut rom = vec![0x00; 0x8000];
        rom[..code.len()].copy_from_slice(code);
        // LoROM header at 0x7FC0
        rom[0x7FC0 + 0x15] = 0x20; // LoROM
        rom[0x7FC0 + 0x1C] = 0xFF;
        rom[0x7FC0 + 0x1D] = 0xFF;
        rom[0x7FC0 + 0x1E] = 0x00;
        rom[0x7FC0 + 0x1F] = 0x00;
        // Reset vector -> 0x8000
        rom[0x7FFC] = 0x00;
        rom[0x7FFD] = 0x80;
        rom
    }

    #[test]
    fn cpu_emulation_to_native_and_rep_sep() {
        let mut snes = Snes::new();
        // 18: CLC, FB: XCE, C2 30: REP #$30, A9 34 12: LDA #$1234, E2 20: SEP #$20
        let rom = make_lorom(&[0x18, 0xFB, 0xC2, 0x30, 0xA9, 0x34, 0x12, 0xE2, 0x20]);
        snes.load_rom(&rom).unwrap();

        assert!(snes.cpu.emulation_mode);
        assert!(snes.cpu.is_m8());

        snes.cpu.step(&mut snes.bus); // CLC
        snes.cpu.step(&mut snes.bus); // XCE
        assert!(!snes.cpu.emulation_mode);

        snes.cpu.step(&mut snes.bus); // REP #$30
        assert!(!snes.cpu.is_m8());
        assert!(!snes.cpu.is_x8());

        snes.cpu.step(&mut snes.bus); // LDA #$1234
        assert_eq!(snes.cpu.a, 0x1234);

        snes.cpu.step(&mut snes.bus); // SEP #$20
        assert!(snes.cpu.is_m8());
        assert!(!snes.cpu.is_x8());
    }

    #[test]
    fn cartridge_lorom_and_hirom_detection() {
        let lo = make_lorom(&[0xEA]);
        let cart_lo = Cartridge::from_bytes(&lo).unwrap();
        assert_eq!(cart_lo.mapping, MappingMode::LoRom);

        // HiROM with 512-byte SMC header
        let mut hi = vec![0x00; 512 + 0x10000];
        let base = 512 + 0xFFC0;
        hi[base + 0x15] = 0x21; // HiROM
        hi[base + 0x1C] = 0xFF;
        hi[base + 0x1D] = 0xFF;
        hi[base + 0x1E] = 0x00;
        hi[base + 0x1F] = 0x00;
        hi[512 + 0xFFFC] = 0x00;
        hi[512 + 0xFFFD] = 0x80;

        let cart_hi = Cartridge::from_bytes(&hi).unwrap();
        assert_eq!(cart_hi.mapping, MappingMode::HiRom);
    }

    #[test]
    fn rejects_dsp_cartridge_at_load() {
        let mut rom = vec![0; 0x10000];
        rom[0xFFD5] = 0x31;
        rom[0xFFD6] = 0x05;
        rom[0xFFDC..0xFFE0].copy_from_slice(&[0xFF, 0xFF, 0, 0]);
        rom[0xFFFC..0xFFFE].copy_from_slice(&0x8000u16.to_le_bytes());

        let error = Snes::new().load_rom(&rom).unwrap_err();
        assert!(error.contains("DSP"));
    }

    #[test]
    fn save_state_restores_and_resumes_on_a_fresh_core() {
        let mut rom = make_lorom(&[0xE6, 0x10, 0x80, 0xFC]); // INC $10; BRA back.
        rom[0x7FD8] = 1; // 2 KiB SRAM
        let mut original = Snes::new();
        original.load_rom(&rom).unwrap();
        original.bus.write(0x70, 0x0123, 0xAB);
        original.bus.write(0, 0x2100, 15);
        original.bus.write(0, 0x2122, 31);
        original.bus.write(0, 0x2122, 0);
        original.set_joypad(JoypadState { start: true, ..JoypadState::default() });
        original.step_frame();
        let saved = original.save_state().unwrap();

        let mut restored = Snes::new();
        restored.load_rom(&rom).unwrap();
        restored.load_state(&saved).unwrap();
        assert_eq!(restored.framebuffer_rgba(), original.framebuffer_rgba());
        assert_eq!(restored.bus.read(0x70, 0x0123), 0xAB);
        assert_eq!(restored.bus.read(0, 0x4219), 0x10);
        assert_eq!(restored.save_state().unwrap(), saved);

        original.step_frame();
        restored.step_frame();
        assert_eq!(restored.save_state().unwrap(), original.save_state().unwrap());

        let before = restored.save_state().unwrap();
        assert!(restored.load_state(&saved[..saved.len() / 2]).is_err());
        assert_eq!(restored.save_state().unwrap(), before);

        rom[0x1234] = 1;
        restored.load_rom(&rom).unwrap();
        assert!(restored.load_state(&saved).unwrap_err().contains("outra ROM"));
    }

    #[test]
    fn dma_to_cgram_and_ppu_backdrop_render() {
        let mut snes = Snes::new();
        // Put pure red BGR555 (0x001F -> lo=0x1F, hi=0x00) at WRAM 0x0000..=0x0001
        snes.bus.write(0x00, 0x0000, 0x1F);
        snes.bus.write(0x00, 0x0001, 0x00);

        // Configure DMA channel 0 -> CGRAM (0x2122), 2 bytes from 0x00:0000
        snes.bus.write(0x00, 0x2121, 0x00); // CGADD = 0
        snes.bus.write(0x00, 0x4300, 0x00); // Mode 0
        snes.bus.write(0x00, 0x4301, 0x22); // BBAD = 0x2122 (CGDATA)
        snes.bus.write(0x00, 0x4302, 0x00); // A1TL
        snes.bus.write(0x00, 0x4303, 0x00); // A1TH
        snes.bus.write(0x00, 0x4304, 0x00); // A1B
        snes.bus.write(0x00, 0x4305, 0x02); // DASL = 2
        snes.bus.write(0x00, 0x4306, 0x00); // DASH
        snes.bus.write(0x00, 0x420B, 0x01); // MDMAEN ch 0

        // Disable forced blank, full brightness
        snes.bus.write(0x00, 0x2100, 0x0F);
        snes.bus.step_cycles(MASTER_CYCLES_PER_SCANLINE * 2);

        let fb = snes.framebuffer_rgba();
        assert_eq!(&fb[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn snes_executes_rom_from_reset_vector() {
        let mut snes = Snes::new();
        // CLC; XCE; REP #$20; LDA #$BEEF; STA $0010; STP
        let rom = make_lorom(&[
            0x18, 0xFB,             // CLC; XCE
            0xC2, 0x20,             // REP #$20
            0xA9, 0xEF, 0xBE,       // LDA #$BEEF
            0x85, 0x10,             // STA $10
            0xDB,                   // STP
        ]);
        snes.load_rom(&rom).unwrap();
        snes.step_frame();

        assert!(snes.cpu.stopped);
        assert_eq!(snes.bus.read(0x00, 0x0010), 0xEF);
        assert_eq!(snes.bus.read(0x00, 0x0011), 0xBE);
    }
}
