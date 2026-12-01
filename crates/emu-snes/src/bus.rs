use emu_core::JoypadState;

use crate::cartridge::{Cartridge, MappingMode};
use crate::ppu::Ppu;
use crate::audio::SnesAudio;

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
struct DmaChannel {
    dmap: u8,    // 0x43x0
    bbad: u8,    // 0x43x1
    a1t_l: u8,   // 0x43x2
    a1t_h: u8,   // 0x43x3
    a1b: u8,     // 0x43x4
    das_l: u8,   // 0x43x5
    das_h: u8,   // 0x43x6
}

/// 24-bit SNES memory bus (`bank:addr`), owning WRAM, PPU, DMA, and Cartridge.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Bus {
    #[serde(skip, default = "SnesAudio::new")]
    audio: SnesAudio,
    #[serde(skip, default = "Cartridge::empty")]
    pub cartridge: Cartridge,
    pub ppu: Ppu,
    #[serde(with = "crate::state::hex_bytes")]
    wram: Vec<u8>, // 128 KiB
    wmadd: u32,
    pub nmitimen: u8, // 0x4200
    rdnmi: u8,        // 0x4210
    pub nmi_pending: bool,
    joypad: JoypadState,
    dma: [DmaChannel; 8],
    apu_ports: [u8; 4],
    apu_ipl_stage: u8,
}

impl Default for Bus {
    fn default() -> Self {
        Self::new(Cartridge::empty())
    }
}

impl Bus {
    pub(crate) fn valid_state(&self) -> bool {
        self.wram.len() == 0x20000
            && self.wmadd <= 0x1FFFF
            && self.apu_ipl_stage <= 2
            && self.ppu.valid_state()
    }

    pub fn new(cartridge: Cartridge) -> Self {
        Self {
            cartridge,
            audio: SnesAudio::new(),
            ppu: Ppu::new(),
            wram: vec![0x00; 0x20000],
            wmadd: 0,
            nmitimen: 0,
            rdnmi: 0x02,
            nmi_pending: false,
            joypad: JoypadState::default(),
            dma: [DmaChannel::default(); 8],
            apu_ports: [0xAA, 0xBB, 0x00, 0x00],
            apu_ipl_stage: 0,
        }
    }

    pub fn set_joypad(&mut self, state: JoypadState) {
        self.joypad = state;
    }

    pub fn step_cycles(&mut self, master_cycles: u32) {
        if self.ppu.step(master_cycles) {
            self.rdnmi |= 0x80;
            if (self.nmitimen & 0x80) != 0 {
                self.nmi_pending = true;
            }
        }
        self.audio.step_master_cycles(master_cycles);
    }

    pub fn take_audio_samples(&mut self) -> Vec<f32> { self.audio.take_samples() }

    pub fn read(&mut self, bank: u8, addr: u16) -> u8 {
        match bank {
            0x7E | 0x7F => {
                let offset = (((bank - 0x7E) as usize) << 16) | (addr as usize);
                self.wram[offset]
            }
            _ => {
                let is_hirom = self.cartridge.mapping == MappingMode::HiRom;
                let bank_low = bank & 0x7F;

                if bank_low <= 0x3F {
                    match addr {
                        0x0000..=0x1FFF => self.wram[addr as usize],
                        0x2100..=0x213F => self.ppu.read_register(addr),
                        0x2140..=0x2143 => self.audio.read_port((addr - 0x2140) as usize),
                        0x2180 => {
                            let val = self.wram[(self.wmadd as usize) & 0x1FFFF];
                            self.wmadd = (self.wmadd + 1) & 0x1FFFF;
                            val
                        }
                        0x4210 => {
                            let val = self.rdnmi;
                            self.rdnmi &= 0x7F;
                            val
                        }
                        0x4212 => {
                            let mut val = 0x00;
                            if self.ppu.in_vblank {
                                val |= 0x80;
                            }
                            val
                        }
                        0x4218 => self.joy1_low(),
                        0x4219 => self.joy1_high(),
                        0x4300..=0x437F => self.read_dma(addr),
                        0x6000..=0x7FFF if is_hirom && (0x20..=0x3F).contains(&bank_low) => {
                            self.cartridge.read_sram(bank, addr)
                        }
                        0x8000..=0xFFFF => self.cartridge.read_rom(bank, addr),
                        _ => 0x00,
                    }
                } else if (0x40..=0x7D).contains(&bank_low) {
                    if !is_hirom && (0x70..=0x7D).contains(&bank_low) && addr < 0x8000 {
                        self.cartridge.read_sram(bank, addr)
                    } else if is_hirom || addr >= 0x8000 {
                        self.cartridge.read_rom(bank, addr)
                    } else {
                        0x00
                    }
                } else {
                    self.cartridge.read_rom(bank, addr)
                }
            }
        }
    }

    pub fn write(&mut self, bank: u8, addr: u16, val: u8) {
        match bank {
            0x7E | 0x7F => {
                let offset = (((bank - 0x7E) as usize) << 16) | (addr as usize);
                self.wram[offset] = val;
            }
            _ => {
                let is_hirom = self.cartridge.mapping == MappingMode::HiRom;
                let bank_low = bank & 0x7F;

                if bank_low <= 0x3F {
                    match addr {
                        0x0000..=0x1FFF => self.wram[addr as usize] = val,
                        0x2100..=0x213F => self.ppu.write_register(addr, val),
                        0x2140..=0x2143 => self.audio.write_port((addr - 0x2140) as usize, val),
                        0x2180 => {
                            let idx = (self.wmadd as usize) & 0x1FFFF;
                            self.wram[idx] = val;
                            self.wmadd = (self.wmadd + 1) & 0x1FFFF;
                        }
                        0x2181 => self.wmadd = (self.wmadd & 0x1FF00) | (val as u32),
                        0x2182 => self.wmadd = (self.wmadd & 0x100FF) | ((val as u32) << 8),
                        0x2183 => self.wmadd = (self.wmadd & 0x0FFFF) | (((val as u32) & 1) << 16),
                        0x4200 => self.nmitimen = val,
                        0x420B => self.execute_dma(val),
                        0x4300..=0x437F => self.write_dma(addr, val),
                        0x6000..=0x7FFF if is_hirom && (0x20..=0x3F).contains(&bank_low) => {
                            self.cartridge.write_sram(bank, addr, val);
                        }
                        _ => {}
                    }
                } else if !is_hirom && (0x70..=0x7D).contains(&bank_low) && addr < 0x8000 {
                    self.cartridge.write_sram(bank, addr, val);
                }
            }
        }
    }

    fn read_dma(&self, addr: u16) -> u8 {
        let ch = ((addr - 0x4300) >> 4) as usize;
        let reg = addr & 0x0F;
        let d = self.dma[ch];
        match reg {
            0 => d.dmap,
            1 => d.bbad,
            2 => d.a1t_l,
            3 => d.a1t_h,
            4 => d.a1b,
            5 => d.das_l,
            6 => d.das_h,
            _ => 0x00,
        }
    }

    fn write_dma(&mut self, addr: u16, val: u8) {
        let ch = ((addr - 0x4300) >> 4) as usize;
        let reg = addr & 0x0F;
        let d = &mut self.dma[ch];
        match reg {
            0 => d.dmap = val,
            1 => d.bbad = val,
            2 => d.a1t_l = val,
            3 => d.a1t_h = val,
            4 => d.a1b = val,
            5 => d.das_l = val,
            6 => d.das_h = val,
            _ => {}
        }
    }

    fn execute_dma(&mut self, enable_mask: u8) {
        for ch in 0..8 {
            if (enable_mask & (1 << ch)) == 0 {
                continue;
            }
            let d = self.dma[ch];
            let count = {
                let raw = u16::from_le_bytes([d.das_l, d.das_h]) as usize;
                if raw == 0 { 0x10000 } else { raw }
            };
            let mut a_addr = u16::from_le_bytes([d.a1t_l, d.a1t_h]);
            let a_bank = d.a1b;
            let b_base = 0x2100u16 | (d.bbad as u16);
            let dir_b_to_a = (d.dmap & 0x80) != 0;
            let fixed = (d.dmap & 0x08) != 0;
            let decrement = (d.dmap & 0x10) != 0;
            let mode = d.dmap & 0x07;

            for i in 0..count {
                let b_offset = match mode {
                    0 => 0,
                    1 => (i & 1) as u16,
                    2 => 0,
                    3 => ((i >> 1) & 1) as u16,
                    4 => (i & 3) as u16,
                    _ => (i & 1) as u16,
                };
                let b_addr = b_base.wrapping_add(b_offset);

                if dir_b_to_a {
                    let val = self.read(0x00, b_addr);
                    self.write(a_bank, a_addr, val);
                } else {
                    let val = self.read(a_bank, a_addr);
                    self.write(0x00, b_addr, val);
                }

                if !fixed {
                    a_addr = if decrement {
                        a_addr.wrapping_sub(1)
                    } else {
                        a_addr.wrapping_add(1)
                    };
                }
            }

            self.dma[ch].a1t_l = a_addr as u8;
            self.dma[ch].a1t_h = (a_addr >> 8) as u8;
            self.dma[ch].das_l = 0;
            self.dma[ch].das_h = 0;
        }
    }

    fn joy1_low(&self) -> u8 {
        // Low byte: A (bit 7), X (bit 6), L (bit 5), R (bit 4)
        let mut v = 0u8;
        if self.joypad.a {
            v |= 0x80;
        }
        if self.joypad.x { v |= 0x40; }
        if self.joypad.l { v |= 0x20; }
        if self.joypad.r { v |= 0x10; }
        v
    }

    fn joy1_high(&self) -> u8 {
        // High byte: B(7), Y(6), Select(5), Start(4), Up(3), Down(2), Left(1), Right(0)
        let mut v = 0u8;
        if self.joypad.b { v |= 0x80; }
        if self.joypad.y { v |= 0x40; }
        if self.joypad.select { v |= 0x20; }
        if self.joypad.start { v |= 0x10; }
        if self.joypad.up { v |= 0x08; }
        if self.joypad.down { v |= 0x04; }
        if self.joypad.left { v |= 0x02; }
        if self.joypad.right { v |= 0x01; }
        v
    }
}
