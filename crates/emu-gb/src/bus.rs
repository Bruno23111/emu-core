use emu_core::JoypadState;

use crate::apu::Apu;
use crate::cartridge::Cartridge;
use crate::ppu::Ppu;

/// 64 KiB Game Boy (DMG) memory bus.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Bus {
    #[serde(skip, default = "Cartridge::empty")]
    cartridge: Cartridge,
    #[serde(with = "crate::state::hex_bytes")]
    vram: [u8; 0x2000],
    #[serde(with = "crate::state::hex_bytes")]
    wram: [u8; 0x2000],
    #[serde(with = "crate::state::hex_bytes")]
    oam: [u8; 0x00A0],
    #[serde(with = "crate::state::hex_bytes")]
    io: [u8; 0x0080],
    #[serde(with = "crate::state::hex_bytes")]
    hram: [u8; 0x007F],
    ie: u8,
    if_reg: u8,
    pub ppu: Ppu,
    pub apu: Apu,
    joypad: JoypadState,
    serial_sb: u8,
    serial_sc: u8,
    serial_buffer: Vec<u8>,
    div_counter: u16,
    tima: u8,
    tma: u8,
    tac: u8,
    timer_counter: u32,
}

impl Default for Bus {
    fn default() -> Self {
        Self::new(Cartridge::empty())
    }
}

impl Bus {
    pub(crate) fn valid_state(&self) -> bool {
        self.ppu.valid_state()
            && self.timer_counter < 256
    }

    pub(crate) fn cartridge(&self) -> &Cartridge { &self.cartridge }
    pub(crate) fn cartridge_mut(&mut self) -> &mut Cartridge { &mut self.cartridge }

    pub fn new(cartridge: Cartridge) -> Self {
        Self {
            cartridge,
            vram: [0; 0x2000],
            wram: [0; 0x2000],
            oam: [0; 0x00A0],
            io: [0; 0x0080],
            hram: [0; 0x007F],
            ie: 0x00,
            if_reg: 0xE1,
            ppu: Ppu::new(),
            apu: Apu::new(),
            joypad: JoypadState::default(),
            serial_sb: 0x00,
            serial_sc: 0x7E,
            serial_buffer: Vec::new(),
            div_counter: 0xABCC,
            tima: 0x00,
            tma: 0x00,
            tac: 0xF8,
            timer_counter: 0,
        }
    }

    pub fn set_joypad(&mut self, state: JoypadState) {
        self.joypad = state;
    }

    pub fn take_serial_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.serial_buffer)
    }

    pub fn ie(&self) -> u8 {
        self.ie
    }

    pub fn if_reg(&self) -> u8 {
        self.if_reg
    }

    pub fn set_if_reg(&mut self, val: u8) {
        self.if_reg = val;
    }

    pub fn request_interrupt(&mut self, bit: u8) {
        self.if_reg |= 1 << bit;
    }

    pub fn read(&self, addr: u16) -> u8 {
        match addr {
            0x0000..=0x7FFF => self.cartridge.read(addr),
            0x8000..=0x9FFF => self.vram[(addr - 0x8000) as usize],
            0xA000..=0xBFFF => self.cartridge.read_ram(addr),
            0xC000..=0xDFFF => self.wram[(addr - 0xC000) as usize],
            0xE000..=0xFDFF => self.wram[(addr - 0xE000) as usize],
            0xFE00..=0xFE9F => self.oam[(addr - 0xFE00) as usize],
            0xFEA0..=0xFEFF => 0xFF,
            0xFF00..=0xFF7F => self.read_io(addr),
            0xFF80..=0xFFFE => self.hram[(addr - 0xFF80) as usize],
            0xFFFF => self.ie,
        }
    }

    pub fn write(&mut self, addr: u16, val: u8) {
        match addr {
            0x0000..=0x7FFF => self.cartridge.write(addr, val),
            0x8000..=0x9FFF => self.vram[(addr - 0x8000) as usize] = val,
            0xA000..=0xBFFF => self.cartridge.write_ram(addr, val),
            0xC000..=0xDFFF => self.wram[(addr - 0xC000) as usize] = val,
            0xE000..=0xFDFF => self.wram[(addr - 0xE000) as usize] = val,
            0xFE00..=0xFE9F => self.oam[(addr - 0xFE00) as usize] = val,
            0xFEA0..=0xFEFF => {}
            0xFF00..=0xFF7F => self.write_io(addr, val),
            0xFF80..=0xFFFE => self.hram[(addr - 0xFF80) as usize] = val,
            0xFFFF => self.ie = val,
        }
    }

    /// Advances peripherals (PPU and Timer) by `t_cycles`.
    pub fn step_cycles(&mut self, t_cycles: u32) {
        let ppu_res = self.ppu.step(t_cycles, &self.vram, &self.oam);
        if ppu_res.vblank_irq {
            self.request_interrupt(0);
        }
        if ppu_res.stat_irq {
            self.request_interrupt(1);
        }
        self.apu.step(t_cycles);
        self.step_timer(t_cycles);
    }

    fn read_io(&self, addr: u16) -> u8 {
        match addr {
            0xFF00 => self.read_joypad(),
            0xFF01 => self.serial_sb,
            0xFF02 => self.serial_sc | 0x7E,
            0xFF04 => (self.div_counter >> 8) as u8,
            0xFF05 => self.tima,
            0xFF06 => self.tma,
            0xFF07 => self.tac | 0xF8,
            0xFF0F => self.if_reg | 0xE0,
            0xFF10..=0xFF26 | 0xFF30..=0xFF3F => self.apu.read(addr),
            0xFF40 => self.ppu.lcdc,
            0xFF41 => self.ppu.stat | 0x80,
            0xFF42 => self.ppu.scy,
            0xFF43 => self.ppu.scx,
            0xFF44 => self.ppu.ly,
            0xFF45 => self.ppu.lyc,
            0xFF47 => self.ppu.bgp,
            0xFF48 => self.ppu.obp0,
            0xFF49 => self.ppu.obp1,
            0xFF4A => self.ppu.wy,
            0xFF4B => self.ppu.wx,
            _ => self.io[(addr - 0xFF00) as usize],
        }
    }

    fn write_io(&mut self, addr: u16, val: u8) {
        match addr {
            0xFF00 => self.io[0x00] = val & 0x30,
            0xFF01 => self.serial_sb = val,
            0xFF02 => {
                if val & 0x80 != 0 {
                    self.serial_buffer.push(self.serial_sb);
                    self.serial_sc = val & 0x7F;
                } else {
                    self.serial_sc = val;
                }
            }
            0xFF04 => self.div_counter = 0,
            0xFF05 => self.tima = val,
            0xFF06 => self.tma = val,
            0xFF07 => self.tac = val & 0x07,
            0xFF0F => self.if_reg = val & 0x1F,
            0xFF10..=0xFF26 | 0xFF30..=0xFF3F => self.apu.write(addr, val),
            0xFF40 => self.ppu.lcdc = val,
            0xFF41 => self.ppu.stat = (self.ppu.stat & 0x07) | (val & 0x78),
            0xFF42 => self.ppu.scy = val,
            0xFF43 => self.ppu.scx = val,
            0xFF44 => {} // LY is read-only
            0xFF45 => self.ppu.lyc = val,
            0xFF46 => self.oam_dma(val),
            0xFF47 => self.ppu.bgp = val,
            0xFF48 => self.ppu.obp0 = val,
            0xFF49 => self.ppu.obp1 = val,
            0xFF4A => self.ppu.wy = val,
            0xFF4B => self.ppu.wx = val,
            _ => self.io[(addr - 0xFF00) as usize] = val,
        }
    }

    fn read_joypad(&self) -> u8 {
        let select = self.io[0x00] & 0x30;
        let mut result = 0xCF | select;

        // Active-low: bit = 0 means pressed.
        if select & 0x10 == 0 {
            if self.joypad.right {
                result &= !0x01;
            }
            if self.joypad.left {
                result &= !0x02;
            }
            if self.joypad.up {
                result &= !0x04;
            }
            if self.joypad.down {
                result &= !0x08;
            }
        }

        if select & 0x20 == 0 {
            if self.joypad.a {
                result &= !0x01;
            }
            if self.joypad.b {
                result &= !0x02;
            }
            if self.joypad.select {
                result &= !0x04;
            }
            if self.joypad.start {
                result &= !0x08;
            }
        }

        result
    }

    fn oam_dma(&mut self, page: u8) {
        let base = (page as u16) << 8;
        let mut buf = [0u8; 0x00A0];
        for (i, slot) in buf.iter_mut().enumerate() {
            *slot = self.read(base.wrapping_add(i as u16));
        }
        self.oam.copy_from_slice(&buf);
    }

    fn step_timer(&mut self, t_cycles: u32) {
        self.div_counter = self.div_counter.wrapping_add(t_cycles as u16);

        if self.tac & 0x04 == 0 {
            return;
        }

        let period = match self.tac & 0x03 {
            0 => 1024,
            1 => 16,
            2 => 64,
            3 => 256,
            _ => unreachable!(),
        };

        self.timer_counter += t_cycles;
        while self.timer_counter >= period {
            self.timer_counter -= period;
            let (next, overflow) = self.tima.overflowing_add(1);
            if overflow {
                self.tima = self.tma;
                self.request_interrupt(2);
            } else {
                self.tima = next;
            }
        }
    }
}
