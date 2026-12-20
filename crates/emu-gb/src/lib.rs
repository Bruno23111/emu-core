#![forbid(unsafe_code)]

pub mod apu;
pub mod bus;
pub mod cartridge;
pub mod cpu;
pub mod ppu;
mod state;

use emu_core::{EmulatorCore, JoypadState, VideoSpec};

use crate::bus::Bus;
use crate::cartridge::Cartridge;
use crate::cpu::Cpu;
use crate::ppu::{SCREEN_HEIGHT, SCREEN_WIDTH};

/// Total T-cycles per complete Game Boy (DMG) frame (`154 * 456`).
pub const T_CYCLES_PER_FRAME: u32 = 70_224;

/// Classic Game Boy (DMG) emulator core.
///
/// Owns `Cpu` and `Bus` separately so `step_frame` can pass `&mut self.bus`
/// into `self.cpu.step` without mutable reference cycles.
pub struct GameBoy {
    pub cpu: Cpu,
    pub bus: Bus,
    rom_data: Vec<u8>,
    rom_id: Option<u64>,
}

impl Default for GameBoy {
    fn default() -> Self {
        Self::new()
    }
}

impl GameBoy {
    pub fn new() -> Self {
        Self {
            cpu: Cpu::new(),
            bus: Bus::new(Cartridge::empty()),
            rom_data: Vec::new(),
            rom_id: None,
        }
    }
}

impl EmulatorCore for GameBoy {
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
        self.cpu = Cpu::new();
        self.bus = Bus::new(cartridge);
        Ok(())
    }

    fn reset(&mut self) {
        self.cpu = Cpu::new();
        let cartridge = if self.rom_data.is_empty() {
            Cartridge::empty()
        } else {
            Cartridge::from_bytes(&self.rom_data).unwrap_or_else(|_| Cartridge::empty())
        };
        self.bus = Bus::new(cartridge);
    }

    fn step_frame(&mut self) {
        let mut cycles = 0u32;
        while cycles < T_CYCLES_PER_FRAME {
            let step_cycles = self.cpu.step(&mut self.bus) as u32;
            self.bus.step_cycles(step_cycles);
            cycles += step_cycles;
        }
    }

    fn framebuffer_rgba(&self) -> &[u8] {
        self.bus.ppu.framebuffer_rgba()
    }

    fn set_joypad(&mut self, state: JoypadState) {
        self.bus.set_joypad(state);
    }

    fn save_state_id(&self) -> Option<u64> { self.rom_id }
    fn save_state(&mut self) -> Result<Vec<u8>, String> { self.encode_state() }
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> { self.restore_state(bytes) }

    fn take_serial_output(&mut self) -> Vec<u8> {
        self.bus.take_serial_output()
    }

    fn take_audio_samples(&mut self) -> Vec<f32> {
        self.bus.apu.take_samples()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cartridge::MAX_ROM_ONLY_SIZE;

    fn make_test_rom(program: &[u8]) -> Vec<u8> {
        let mut rom = vec![0x00; MAX_ROM_ONLY_SIZE];
        let start = 0x0100;
        rom[start..start + program.len()].copy_from_slice(program);
        rom
    }

    #[test]
    fn register_pairs_and_f_mask() {
        let mut cpu = Cpu::new();

        // Post-boot DMG initial state
        assert_eq!(cpu.af(), 0x01B0);
        assert_eq!(cpu.bc(), 0x0013);
        assert_eq!(cpu.de(), 0x00D8);
        assert_eq!(cpu.hl(), 0x014D);
        assert_eq!(cpu.sp, 0xFFFE);
        assert_eq!(cpu.pc, 0x0100);

        // Lower nibble of F must always be masked to 0
        cpu.set_af(0x12FF);
        assert_eq!(cpu.a, 0x12);
        assert_eq!(cpu.f, 0xF0);
        assert_eq!(cpu.af(), 0x12F0);

        cpu.set_bc(0x3456);
        assert_eq!(cpu.b, 0x34);
        assert_eq!(cpu.c, 0x56);
        assert_eq!(cpu.bc(), 0x3456);

        cpu.set_de(0x789A);
        assert_eq!(cpu.d, 0x78);
        assert_eq!(cpu.e, 0x9A);
        assert_eq!(cpu.de(), 0x789A);

        cpu.set_hl(0xBCDE);
        assert_eq!(cpu.h, 0xBC);
        assert_eq!(cpu.l, 0xDE);
        assert_eq!(cpu.hl(), 0xBCDE);
    }

    #[test]
    fn add_and_sub_half_carry_and_carry_flags() {
        let mut gb = GameBoy::new();
        // Program at 0x0100:
        // LD A, 0x0F (3E 0F)
        // ADD A, 0x01 (C6 01) -> 0x10: Z=0, N=0, H=1, C=0
        // LD A, 0xF0 (3E F0)
        // ADD A, 0x10 (C6 10) -> 0x00: Z=1, N=0, H=0, C=1
        // LD A, 0x10 (3E 10)
        // SUB 0x01    (D6 01) -> 0x0F: Z=0, N=1, H=1, C=0
        // LD A, 0x00 (3E 00)
        // SUB 0x01    (D6 01) -> 0xFF: Z=0, N=1, H=1, C=1
        let program = [
            0x3E, 0x0F, 0xC6, 0x01, // ADD half-carry
            0x3E, 0xF0, 0xC6, 0x10, // ADD carry + zero
            0x3E, 0x10, 0xD6, 0x01, // SUB half-borrow
            0x3E, 0x00, 0xD6, 0x01, // SUB borrow + half-borrow
        ];
        gb.load_rom(&make_test_rom(&program)).unwrap();

        // 1. ADD A, 0x01 (0x0F + 0x01 = 0x10)
        gb.cpu.step(&mut gb.bus);
        gb.cpu.step(&mut gb.bus);
        assert_eq!(gb.cpu.a, 0x10);
        assert!(!gb.cpu.flag_z());
        assert!(!gb.cpu.flag_n());
        assert!(gb.cpu.flag_h());
        assert!(!gb.cpu.flag_c());

        // 2. ADD A, 0x10 (0xF0 + 0x10 = 0x00)
        gb.cpu.step(&mut gb.bus);
        gb.cpu.step(&mut gb.bus);
        assert_eq!(gb.cpu.a, 0x00);
        assert!(gb.cpu.flag_z());
        assert!(!gb.cpu.flag_n());
        assert!(!gb.cpu.flag_h());
        assert!(gb.cpu.flag_c());

        // 3. SUB 0x01 (0x10 - 0x01 = 0x0F)
        gb.cpu.step(&mut gb.bus);
        gb.cpu.step(&mut gb.bus);
        assert_eq!(gb.cpu.a, 0x0F);
        assert!(!gb.cpu.flag_z());
        assert!(gb.cpu.flag_n());
        assert!(gb.cpu.flag_h());
        assert!(!gb.cpu.flag_c());

        // 4. SUB 0x01 (0x00 - 0x01 = 0xFF)
        gb.cpu.step(&mut gb.bus);
        gb.cpu.step(&mut gb.bus);
        assert_eq!(gb.cpu.a, 0xFF);
        assert!(!gb.cpu.flag_z());
        assert!(gb.cpu.flag_n());
        assert!(gb.cpu.flag_h());
        assert!(gb.cpu.flag_c());
    }

    #[test]
    fn serial_port_capture_and_sc_bit7_clear() {
        let mut gb = GameBoy::new();

        gb.bus.write(0xFF01, b'A');
        gb.bus.write(0xFF02, 0x81);
        assert_eq!(gb.bus.read(0xFF02) & 0x80, 0x00);

        gb.bus.write(0xFF01, b'B');
        gb.bus.write(0xFF02, 0x81);

        assert_eq!(gb.take_serial_output(), b"AB");
        assert!(gb.take_serial_output().is_empty());
    }

    #[test]
    fn execute_program_writing_ok_to_serial() {
        let mut gb = GameBoy::new();

        // Data at 0x0130: "OK\0"
        // Code at 0x0100:
        //   0100: 21 30 01    LD HL, 0x0130
        // loop (0x0103):
        //   0103: 2A          LD A, (HL+)
        //   0104: B7          OR A
        //   0105: 28 08       JR Z, done (0x010F)
        //   0107: E0 01       LDH (0x01), A     ; SB = A
        //   0109: 3E 81       LD A, 0x81
        //   010B: E0 02       LDH (0x02), A     ; SC = 0x81 (transfer)
        //   010D: 18 F4       JR loop (0x0103)
        // done (0x010F):
        //   010F: 76          HALT
        let mut rom = vec![0x00; MAX_ROM_ONLY_SIZE];
        let code = [
            0x21, 0x30, 0x01, // LD HL, 0x0130
            0x2A,             // LD A, (HL+)
            0xB7,             // OR A
            0x28, 0x08,       // JR Z, +8 -> 0x010F
            0xE0, 0x01,       // LDH (0xFF01), A
            0x3E, 0x81,       // LD A, 0x81
            0xE0, 0x02,       // LDH (0xFF02), A
            0x18, 0xF4,       // JR -12 -> 0x0103
            0x76,             // HALT
        ];
        rom[0x0100..0x0100 + code.len()].copy_from_slice(&code);
        rom[0x0130..0x0133].copy_from_slice(b"OK\0");

        gb.load_rom(&rom).unwrap();
        gb.step_frame();

        assert_eq!(gb.take_serial_output(), b"OK");
        assert!(gb.cpu.halted);
    }

    #[test]
    fn mbc1_rom_and_ram_banking() {
        // 64 KiB (4 ROM banks) + 32 KiB RAM (4 RAM banks), MBC1+RAM+BATTERY (0x03)
        let mut rom = vec![0x00; 0x10000];
        rom[0x0147] = 0x03;
        rom[0x0149] = 0x03; // 32 KiB RAM

        // Tag each 16 KiB ROM bank at offset 0x0100
        rom[0x00100] = 0xAA; // Bank 0
        rom[0x04100] = 0xBB; // Bank 1
        rom[0x08100] = 0xCC; // Bank 2

        let mut cart = Cartridge::from_bytes(&rom).unwrap();

        // Bank 0 at 0x0000..=0x3FFF, Bank 1 (default) at 0x4000..=0x7FFF
        assert_eq!(cart.read(0x0100), 0xAA);
        assert_eq!(cart.read(0x4100), 0xBB);

        // Writing 0x00 to 0x2000 selects Bank 1 (MBC1 0->1 quirk)
        cart.write(0x2000, 0x00);
        assert_eq!(cart.read(0x4100), 0xBB);

        // Switch to Bank 2
        cart.write(0x2000, 0x02);
        assert_eq!(cart.read(0x4100), 0xCC);

        // RAM is disabled by default (reads 0xFF)
        cart.write_ram(0xA000, 0x42);
        assert_eq!(cart.read_ram(0xA000), 0xFF);

        // Enable RAM and test banking mode 1
        cart.write(0x0000, 0x0A);
        cart.write(0x6000, 0x01); // RAM banking mode
        cart.write(0x4000, 0x00); // RAM bank 0
        cart.write_ram(0xA000, 0x11);
        cart.write(0x4000, 0x01); // RAM bank 1
        cart.write_ram(0xA000, 0x22);

        cart.write(0x4000, 0x00);
        assert_eq!(cart.read_ram(0xA000), 0x11);
        cart.write(0x4000, 0x01);
        assert_eq!(cart.read_ram(0xA000), 0x22);
    }

    #[test]
    fn ppu_renders_background_tile_pixel() {
        let mut gb = GameBoy::new();

        // LCDC: LCD on (0x80), BG unsigned tile data 0x8000 (0x10), BG on (0x01)
        gb.bus.write(0xFF40, 0x91);
        // BGP: identity palette (0->0, 1->1, 2->2, 3->3) = 0b11_10_01_00 = 0xE4
        gb.bus.write(0xFF47, 0xE4);

        // Tile 1, row 0: pixel 0 has color index 3 (lo bit 7 = 1, hi bit 7 = 1)
        gb.bus.write(0x8010, 0x80);
        gb.bus.write(0x8011, 0x80);
        // Place Tile 1 at top-left of BG map (0x9800)
        gb.bus.write(0x9800, 0x01);

        // Step 1 scanline (456 T-cycles)
        gb.bus.step_cycles(456);

        let fb = gb.framebuffer_rgba();
        // Pixel (0, 0) should be darkest DMG shade [0x08, 0x18, 0x20, 0xFF]
        assert_eq!(&fb[0..4], &[0x08, 0x18, 0x20, 0xFF]);
        // Pixel (1, 0) has color 0 -> lightest DMG shade [0xE0, 0xF8, 0xD0, 0xFF]
        assert_eq!(&fb[4..8], &[0xE0, 0xF8, 0xD0, 0xFF]);
    }

    #[test]
    fn apu_generates_audio_samples_on_frame() {
        let mut gb = GameBoy::new();
        // Trigger Channel 1 (Pulse)
        gb.bus.write(0xFF11, 0x80); // 50% duty
        gb.bus.write(0xFF12, 0xF0); // Max volume, no envelope
        gb.bus.write(0xFF13, 0x00);
        gb.bus.write(0xFF14, 0x87); // Trigger + freq high

        gb.step_frame();
        let samples = gb.take_audio_samples();
        // ~738 stereo frames (~1476 f32 samples) per 70_224 T-cycles at 44.1 kHz
        assert!(samples.len() > 1400);
        assert!(samples.iter().any(|&s| s != 0.0));
    }

    #[test]
    fn gameboy_state_restores_and_resumes_exactly() {
        let rom = make_test_rom(&[0x3E, 0x42, 0xEA, 0x00, 0xC0, 0x18, 0xF9]);
        let mut original = GameBoy::new();
        original.load_rom(&rom).unwrap();
        original.step_frame();
        let saved = original.save_state().unwrap();

        let mut restored = GameBoy::new();
        restored.load_rom(&rom).unwrap();
        restored.load_state(&saved).unwrap();
        assert_eq!(restored.framebuffer_rgba(), original.framebuffer_rgba());
        assert_eq!(restored.save_state().unwrap(), saved);

        original.step_frame();
        restored.step_frame();
        assert_eq!(restored.save_state().unwrap(), original.save_state().unwrap());
    }
}
