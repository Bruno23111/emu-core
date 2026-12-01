use crate::bus::Bus;

pub const FLAG_N: u8 = 0x80;
pub const FLAG_V: u8 = 0x40;
pub const FLAG_M: u8 = 0x20;
pub const FLAG_X: u8 = 0x10;
pub const FLAG_D: u8 = 0x08;
pub const FLAG_I: u8 = 0x04;
pub const FLAG_Z: u8 = 0x02;
pub const FLAG_C: u8 = 0x01;

/// WDC 65C816 CPU for the Super Nintendo Entertainment System (SNES).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Cpu {
    pub a: u16,
    pub x: u16,
    pub y: u16,
    pub sp: u16,
    pub dp: u16,
    pub dbr: u8,
    pub pbr: u8,
    pub pc: u16,
    pub p: u8,
    pub emulation_mode: bool,
    pub waiting: bool,
    pub stopped: bool,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    pub fn new() -> Self {
        Self {
            a: 0,
            x: 0,
            y: 0,
            sp: 0x01FF,
            dp: 0,
            dbr: 0,
            pbr: 0,
            pc: 0x8000,
            p: FLAG_M | FLAG_X | FLAG_I,
            emulation_mode: true,
            waiting: false,
            stopped: false,
        }
    }

    pub fn reset(&mut self, bus: &mut Bus) {
        self.a = 0;
        self.x = 0;
        self.y = 0;
        self.sp = 0x01FF;
        self.dp = 0;
        self.dbr = 0;
        self.pbr = 0;
        self.p = FLAG_M | FLAG_X | FLAG_I;
        self.emulation_mode = true;
        self.waiting = false;
        self.stopped = false;
        let lo = bus.read(0x00, 0xFFFC);
        let hi = bus.read(0x00, 0xFFFD);
        self.pc = u16::from_le_bytes([lo, hi]);
    }

    pub fn is_m8(&self) -> bool {
        self.emulation_mode || (self.p & FLAG_M) != 0
    }

    pub fn is_x8(&self) -> bool {
        self.emulation_mode || (self.p & FLAG_X) != 0
    }

    fn set_flag(&mut self, mask: u8, set: bool) {
        if set {
            self.p |= mask;
        } else {
            self.p &= !mask;
        }
    }

    fn sync_mode_registers(&mut self) {
        if self.emulation_mode {
            self.p |= FLAG_M | FLAG_X;
            self.sp = 0x0100 | (self.sp & 0x00FF);
        }
        if self.is_x8() {
            self.x &= 0x00FF;
            self.y &= 0x00FF;
        }
    }

    /// Executes one 65C816 instruction (or services NMI) and returns master cycles consumed.
    pub fn step(&mut self, bus: &mut Bus) -> u32 {
        if self.stopped {
            return 16;
        }

        if bus.nmi_pending {
            bus.nmi_pending = false;
            self.waiting = false;
            return self.service_interrupt(bus, if self.emulation_mode { 0xFFFA } else { 0xFFEA });
        }

        if self.waiting {
            return 16;
        }

        let opcode = self.fetch_u8(bus);
        self.execute(opcode, bus)
    }

    fn service_interrupt(&mut self, bus: &mut Bus, vector: u16) -> u32 {
        if !self.emulation_mode {
            self.push_u8(bus, self.pbr);
        }
        self.push_u16(bus, self.pc);
        self.push_u8(bus, self.p);
        self.set_flag(FLAG_I, true);
        self.set_flag(FLAG_D, false);
        self.pbr = 0x00;
        let lo = bus.read(0x00, vector);
        let hi = bus.read(0x00, vector.wrapping_add(1));
        self.pc = u16::from_le_bytes([lo, hi]);
        48
    }

    fn fetch_u8(&mut self, bus: &mut Bus) -> u8 {
        let v = bus.read(self.pbr, self.pc);
        self.pc = self.pc.wrapping_add(1);
        v
    }

    fn fetch_u16(&mut self, bus: &mut Bus) -> u16 {
        let lo = self.fetch_u8(bus);
        let hi = self.fetch_u8(bus);
        u16::from_le_bytes([lo, hi])
    }

    fn fetch_u24(&mut self, bus: &mut Bus) -> (u8, u16) {
        let addr = self.fetch_u16(bus);
        let bank = self.fetch_u8(bus);
        (bank, addr)
    }

    fn push_u8(&mut self, bus: &mut Bus, val: u8) {
        bus.write(0x00, self.sp, val);
        if self.emulation_mode {
            self.sp = 0x0100 | ((self.sp.wrapping_sub(1)) & 0x00FF);
        } else {
            self.sp = self.sp.wrapping_sub(1);
        }
    }

    fn pop_u8(&mut self, bus: &mut Bus) -> u8 {
        if self.emulation_mode {
            self.sp = 0x0100 | ((self.sp.wrapping_add(1)) & 0x00FF);
        } else {
            self.sp = self.sp.wrapping_add(1);
        }
        bus.read(0x00, self.sp)
    }

    fn push_u16(&mut self, bus: &mut Bus, val: u16) {
        self.push_u8(bus, (val >> 8) as u8);
        self.push_u8(bus, val as u8);
    }

    fn pop_u16(&mut self, bus: &mut Bus) -> u16 {
        let lo = self.pop_u8(bus);
        let hi = self.pop_u8(bus);
        u16::from_le_bytes([lo, hi])
    }

    fn read_m(&self, bus: &mut Bus, bank: u8, addr: u16) -> u16 {
        if self.is_m8() {
            bus.read(bank, addr) as u16
        } else {
            let lo = bus.read(bank, addr);
            let hi = bus.read(bank, addr.wrapping_add(1));
            u16::from_le_bytes([lo, hi])
        }
    }

    fn write_m(&self, bus: &mut Bus, bank: u8, addr: u16, val: u16) {
        bus.write(bank, addr, val as u8);
        if !self.is_m8() {
            bus.write(bank, addr.wrapping_add(1), (val >> 8) as u8);
        }
    }

    fn read_x(&self, bus: &mut Bus, bank: u8, addr: u16) -> u16 {
        if self.is_x8() {
            bus.read(bank, addr) as u16
        } else {
            let lo = bus.read(bank, addr);
            let hi = bus.read(bank, addr.wrapping_add(1));
            u16::from_le_bytes([lo, hi])
        }
    }

    fn set_nz_m(&mut self, val: u16) {
        if self.is_m8() {
            let v = val as u8;
            self.set_flag(FLAG_Z, v == 0);
            self.set_flag(FLAG_N, (v & 0x80) != 0);
        } else {
            self.set_flag(FLAG_Z, val == 0);
            self.set_flag(FLAG_N, (val & 0x8000) != 0);
        }
    }

    fn set_nz_x(&mut self, val: u16) {
        if self.is_x8() {
            let v = val as u8;
            self.set_flag(FLAG_Z, v == 0);
            self.set_flag(FLAG_N, (v & 0x80) != 0);
        } else {
            self.set_flag(FLAG_Z, val == 0);
            self.set_flag(FLAG_N, (val & 0x8000) != 0);
        }
    }

    fn fetch_imm_m(&mut self, bus: &mut Bus) -> u16 {
        if self.is_m8() {
            self.fetch_u8(bus) as u16
        } else {
            self.fetch_u16(bus)
        }
    }

    fn fetch_imm_x(&mut self, bus: &mut Bus) -> u16 {
        if self.is_x8() {
            self.fetch_u8(bus) as u16
        } else {
            self.fetch_u16(bus)
        }
    }

    // Addressing mode helpers
    fn addr_dp(&mut self, bus: &mut Bus) -> (u8, u16) {
        let off = self.fetch_u8(bus) as u16;
        (0x00, self.dp.wrapping_add(off))
    }

    fn addr_dp_x(&mut self, bus: &mut Bus) -> (u8, u16) {
        let off = self.fetch_u8(bus) as u16;
        (0x00, self.dp.wrapping_add(off).wrapping_add(self.x))
    }

    fn addr_dp_y(&mut self, bus: &mut Bus) -> (u8, u16) {
        let off = self.fetch_u8(bus) as u16;
        (0x00, self.dp.wrapping_add(off).wrapping_add(self.y))
    }

    fn addr_abs(&mut self, bus: &mut Bus) -> (u8, u16) {
        let addr = self.fetch_u16(bus);
        (self.dbr, addr)
    }

    fn addr_abs_x(&mut self, bus: &mut Bus) -> (u8, u16) {
        let base = self.fetch_u16(bus);
        let full = ((self.dbr as u32) << 16) + (base as u32) + (self.x as u32);
        ((full >> 16) as u8, full as u16)
    }

    fn addr_abs_y(&mut self, bus: &mut Bus) -> (u8, u16) {
        let base = self.fetch_u16(bus);
        let full = ((self.dbr as u32) << 16) + (base as u32) + (self.y as u32);
        ((full >> 16) as u8, full as u16)
    }

    fn addr_long(&mut self, bus: &mut Bus) -> (u8, u16) {
        self.fetch_u24(bus)
    }

    fn addr_long_x(&mut self, bus: &mut Bus) -> (u8, u16) {
        let (bank, addr) = self.fetch_u24(bus);
        let full = ((bank as u32) << 16) + (addr as u32) + (self.x as u32);
        ((full >> 16) as u8, full as u16)
    }

    fn addr_dp_ind(&mut self, bus: &mut Bus) -> (u8, u16) {
        let (_, dp_addr) = self.addr_dp(bus);
        let lo = bus.read(0x00, dp_addr);
        let hi = bus.read(0x00, dp_addr.wrapping_add(1));
        (self.dbr, u16::from_le_bytes([lo, hi]))
    }

    fn addr_dp_x_ind(&mut self, bus: &mut Bus) -> (u8, u16) {
        let (_, dp_addr) = self.addr_dp_x(bus);
        let lo = bus.read(0x00, dp_addr);
        let hi = bus.read(0x00, dp_addr.wrapping_add(1));
        (self.dbr, u16::from_le_bytes([lo, hi]))
    }

    fn addr_dp_ind_y(&mut self, bus: &mut Bus) -> (u8, u16) {
        let (bank, base) = self.addr_dp_ind(bus);
        let full = ((bank as u32) << 16) + (base as u32) + (self.y as u32);
        ((full >> 16) as u8, full as u16)
    }

    fn addr_dp_ind_long(&mut self, bus: &mut Bus) -> (u8, u16) {
        let (_, dp_addr) = self.addr_dp(bus);
        let lo = bus.read(0x00, dp_addr);
        let hi = bus.read(0x00, dp_addr.wrapping_add(1));
        let b = bus.read(0x00, dp_addr.wrapping_add(2));
        (b, u16::from_le_bytes([lo, hi]))
    }

    fn addr_dp_ind_long_y(&mut self, bus: &mut Bus) -> (u8, u16) {
        let (b, base) = self.addr_dp_ind_long(bus);
        let full = ((b as u32) << 16) + (base as u32) + (self.y as u32);
        ((full >> 16) as u8, full as u16)
    }

    fn addr_sr(&mut self, bus: &mut Bus) -> (u8, u16) {
        let off = self.fetch_u8(bus) as u16;
        (0x00, self.sp.wrapping_add(off))
    }

    fn addr_sr_y(&mut self, bus: &mut Bus) -> (u8, u16) {
        let (_, sr_addr) = self.addr_sr(bus);
        let lo = bus.read(0x00, sr_addr);
        let hi = bus.read(0x00, sr_addr.wrapping_add(1));
        let full = ((self.dbr as u32) << 16) + (u16::from_le_bytes([lo, hi]) as u32) + (self.y as u32);
        ((full >> 16) as u8, full as u16)
    }

    fn execute(&mut self, opcode: u8, bus: &mut Bus) -> u32 {
        match opcode {
            // NOP / WDM
            0xEA | 0x42 => {
                if opcode == 0x42 {
                    let _ = self.fetch_u8(bus);
                }
                12
            }

            // STP / WAI
            0xDB => {
                self.stopped = true;
                18
            }
            0xCB => {
                self.waiting = true;
                18
            }

            // Flag ops
            0x18 => { self.set_flag(FLAG_C, false); 12 } // CLC
            0x38 => { self.set_flag(FLAG_C, true); 12 }  // SEC
            0x58 => { self.set_flag(FLAG_I, false); 12 } // CLI
            0x78 => { self.set_flag(FLAG_I, true); 12 }  // SEI
            0xB8 => { self.set_flag(FLAG_V, false); 12 } // CLV
            0xD8 => { self.set_flag(FLAG_D, false); 12 } // CLD
            0xF8 => { self.set_flag(FLAG_D, true); 12 }  // SED

            // REP / SEP / XCE
            0xC2 => {
                let mask = self.fetch_u8(bus);
                self.p &= !mask;
                self.sync_mode_registers();
                18
            }
            0xE2 => {
                let mask = self.fetch_u8(bus);
                self.p |= mask;
                self.sync_mode_registers();
                18
            }
            0xFB => {
                let old_c = (self.p & FLAG_C) != 0;
                self.set_flag(FLAG_C, self.emulation_mode);
                self.emulation_mode = old_c;
                self.sync_mode_registers();
                12
            }

            // Transfers & XBA
            0xAA => {
                self.x = if self.is_x8() { self.a & 0xFF } else { self.a };
                self.set_nz_x(self.x);
                12
            }
            0x8A => {
                if self.is_m8() {
                    self.a = (self.a & 0xFF00) | (self.x & 0x00FF);
                } else {
                    self.a = self.x;
                }
                self.set_nz_m(self.a);
                12
            }
            0xA8 => {
                self.y = if self.is_x8() { self.a & 0xFF } else { self.a };
                self.set_nz_x(self.y);
                12
            }
            0x98 => {
                if self.is_m8() {
                    self.a = (self.a & 0xFF00) | (self.y & 0x00FF);
                } else {
                    self.a = self.y;
                }
                self.set_nz_m(self.a);
                12
            }
            0xBA => {
                self.x = if self.is_x8() { self.sp & 0xFF } else { self.sp };
                self.set_nz_x(self.x);
                12
            }
            0x9A => {
                self.sp = if self.emulation_mode {
                    0x0100 | (self.x & 0xFF)
                } else {
                    self.x
                };
                12
            }
            0x9B => {
                self.y = if self.is_x8() { self.x & 0xFF } else { self.x };
                self.set_nz_x(self.y);
                12
            }
            0xBB => {
                self.x = if self.is_x8() { self.y & 0xFF } else { self.y };
                self.set_nz_x(self.x);
                12
            }
            0x5B => {
                self.dp = self.a;
                self.set_flag(FLAG_Z, self.dp == 0);
                self.set_flag(FLAG_N, (self.dp & 0x8000) != 0);
                12
            }
            0x7B => {
                self.a = self.dp;
                self.set_flag(FLAG_Z, self.a == 0);
                self.set_flag(FLAG_N, (self.a & 0x8000) != 0);
                12
            }
            0x1B => {
                self.sp = if self.emulation_mode {
                    0x0100 | (self.a & 0xFF)
                } else {
                    self.a
                };
                12
            }
            0x3B => {
                self.a = self.sp;
                self.set_flag(FLAG_Z, self.a == 0);
                self.set_flag(FLAG_N, (self.a & 0x8000) != 0);
                12
            }
            0xEB => {
                self.a = self.a.swap_bytes();
                let lo = self.a as u8;
                self.set_flag(FLAG_Z, lo == 0);
                self.set_flag(FLAG_N, (lo & 0x80) != 0);
                18
            }

            // Stack ops
            0x48 => {
                if self.is_m8() {
                    self.push_u8(bus, self.a as u8);
                } else {
                    self.push_u16(bus, self.a);
                }
                18
            }
            0x68 => {
                if self.is_m8() {
                    let v = self.pop_u8(bus);
                    self.a = (self.a & 0xFF00) | (v as u16);
                } else {
                    self.a = self.pop_u16(bus);
                }
                self.set_nz_m(self.a);
                24
            }
            0xDA => {
                if self.is_x8() {
                    self.push_u8(bus, self.x as u8);
                } else {
                    self.push_u16(bus, self.x);
                }
                18
            }
            0xFA => {
                self.x = if self.is_x8() {
                    self.pop_u8(bus) as u16
                } else {
                    self.pop_u16(bus)
                };
                self.set_nz_x(self.x);
                24
            }
            0x5A => {
                if self.is_x8() {
                    self.push_u8(bus, self.y as u8);
                } else {
                    self.push_u16(bus, self.y);
                }
                18
            }
            0x7A => {
                self.y = if self.is_x8() {
                    self.pop_u8(bus) as u16
                } else {
                    self.pop_u16(bus)
                };
                self.set_nz_x(self.y);
                24
            }
            0x08 => { self.push_u8(bus, self.p); 18 }
            0x28 => {
                self.p = self.pop_u8(bus);
                self.sync_mode_registers();
                24
            }
            0x8B => { self.push_u8(bus, self.dbr); 18 }
            0xAB => {
                self.dbr = self.pop_u8(bus);
                self.set_flag(FLAG_Z, self.dbr == 0);
                self.set_flag(FLAG_N, (self.dbr & 0x80) != 0);
                24
            }
            0x4B => { self.push_u8(bus, self.pbr); 18 }
            0x0B => { self.push_u16(bus, self.dp); 24 }
            0x2B => {
                self.dp = self.pop_u16(bus);
                self.set_flag(FLAG_Z, self.dp == 0);
                self.set_flag(FLAG_N, (self.dp & 0x8000) != 0);
                30
            }
            0xF4 => {
                let v = self.fetch_u16(bus);
                self.push_u16(bus, v);
                30
            }
            0x62 => {
                // PER rel16
                let off = self.fetch_u16(bus) as i16;
                let target = self.pc.wrapping_add(off as u16);
                self.push_u16(bus, target);
                36
            }
            0xD4 => {
                // PEI (dp)
                let (b, a) = self.addr_dp(bus);
                let lo = bus.read(b, a);
                let hi = bus.read(b, a.wrapping_add(1));
                self.push_u16(bus, u16::from_le_bytes([lo, hi]));
                36
            }

            // Branches
            0x80 => { let off = self.fetch_u8(bus) as i8 as i16; self.pc = self.pc.wrapping_add(off as u16); 18 }
            0x82 => { let off = self.fetch_u16(bus) as i16; self.pc = self.pc.wrapping_add(off as u16); 24 }
            0x10 => self.branch(bus, (self.p & FLAG_N) == 0),
            0x30 => self.branch(bus, (self.p & FLAG_N) != 0),
            0x50 => self.branch(bus, (self.p & FLAG_V) == 0),
            0x70 => self.branch(bus, (self.p & FLAG_V) != 0),
            0x90 => self.branch(bus, (self.p & FLAG_C) == 0),
            0xB0 => self.branch(bus, (self.p & FLAG_C) != 0),
            0xD0 => self.branch(bus, (self.p & FLAG_Z) == 0),
            0xF0 => self.branch(bus, (self.p & FLAG_Z) != 0),

            // Jumps / Calls / Returns
            0x4C => { self.pc = self.fetch_u16(bus); 18 }
            0x5C => { let (b, a) = self.fetch_u24(bus); self.pbr = b; self.pc = a; 24 }
            0x6C => {
                let ptr = self.fetch_u16(bus);
                let lo = bus.read(0x00, ptr);
                let hi = bus.read(0x00, ptr.wrapping_add(1));
                self.pc = u16::from_le_bytes([lo, hi]);
                30
            }
            0x7C => {
                let ptr = self.fetch_u16(bus).wrapping_add(self.x);
                let lo = bus.read(self.pbr, ptr);
                let hi = bus.read(self.pbr, ptr.wrapping_add(1));
                self.pc = u16::from_le_bytes([lo, hi]);
                36
            }
            0xDC => {
                let ptr = self.fetch_u16(bus);
                let lo = bus.read(0x00, ptr);
                let hi = bus.read(0x00, ptr.wrapping_add(1));
                let b = bus.read(0x00, ptr.wrapping_add(2));
                self.pbr = b;
                self.pc = u16::from_le_bytes([lo, hi]);
                36
            }
            0x20 => {
                let target = self.fetch_u16(bus);
                self.push_u16(bus, self.pc.wrapping_sub(1));
                self.pc = target;
                36
            }
            0x22 => {
                let (b, target) = self.fetch_u24(bus);
                self.push_u8(bus, self.pbr);
                self.push_u16(bus, self.pc.wrapping_sub(1));
                self.pbr = b;
                self.pc = target;
                48
            }
            0xFC => {
                let ptr = self.fetch_u16(bus).wrapping_add(self.x);
                self.push_u16(bus, self.pc.wrapping_sub(1));
                let lo = bus.read(self.pbr, ptr);
                let hi = bus.read(self.pbr, ptr.wrapping_add(1));
                self.pc = u16::from_le_bytes([lo, hi]);
                48
            }
            0x60 => {
                self.pc = self.pop_u16(bus).wrapping_add(1);
                36
            }
            0x6B => {
                self.pc = self.pop_u16(bus).wrapping_add(1);
                self.pbr = self.pop_u8(bus);
                36
            }
            0x40 => {
                self.p = self.pop_u8(bus);
                self.pc = self.pop_u16(bus);
                if !self.emulation_mode {
                    self.pbr = self.pop_u8(bus);
                }
                self.sync_mode_registers();
                42
            }

            // LDA
            0xA9 => { let v = self.fetch_imm_m(bus); self.load_a(v); 16 }
            0xA5 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); self.load_a(v); 20 }
            0xB5 => { let (b, a) = self.addr_dp_x(bus); let v = self.read_m(bus, b, a); self.load_a(v); 24 }
            0xAD => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); self.load_a(v); 24 }
            0xBD => { let (b, a) = self.addr_abs_x(bus); let v = self.read_m(bus, b, a); self.load_a(v); 24 }
            0xB9 => { let (b, a) = self.addr_abs_y(bus); let v = self.read_m(bus, b, a); self.load_a(v); 24 }
            0xAF => { let (b, a) = self.addr_long(bus); let v = self.read_m(bus, b, a); self.load_a(v); 30 }
            0xBF => { let (b, a) = self.addr_long_x(bus); let v = self.read_m(bus, b, a); self.load_a(v); 30 }
            0xB2 => { let (b, a) = self.addr_dp_ind(bus); let v = self.read_m(bus, b, a); self.load_a(v); 30 }
            0xB1 => { let (b, a) = self.addr_dp_ind_y(bus); let v = self.read_m(bus, b, a); self.load_a(v); 30 }
            0xA7 => { let (b, a) = self.addr_dp_ind_long(bus); let v = self.read_m(bus, b, a); self.load_a(v); 36 }
            0xB7 => { let (b, a) = self.addr_dp_ind_long_y(bus); let v = self.read_m(bus, b, a); self.load_a(v); 36 }
            0xA3 => { let (b, a) = self.addr_sr(bus); let v = self.read_m(bus, b, a); self.load_a(v); 24 }
            0xB3 => { let (b, a) = self.addr_sr_y(bus); let v = self.read_m(bus, b, a); self.load_a(v); 42 }

            // LDX / LDY
            0xA2 => { self.x = self.fetch_imm_x(bus); self.set_nz_x(self.x); 16 }
            0xA6 => { let (b, a) = self.addr_dp(bus); self.x = self.read_x(bus, b, a); self.set_nz_x(self.x); 20 }
            0xB6 => { let (b, a) = self.addr_dp_y(bus); self.x = self.read_x(bus, b, a); self.set_nz_x(self.x); 24 }
            0xAE => { let (b, a) = self.addr_abs(bus); self.x = self.read_x(bus, b, a); self.set_nz_x(self.x); 24 }
            0xBE => { let (b, a) = self.addr_abs_y(bus); self.x = self.read_x(bus, b, a); self.set_nz_x(self.x); 24 }

            0xA0 => { self.y = self.fetch_imm_x(bus); self.set_nz_x(self.y); 16 }
            0xA4 => { let (b, a) = self.addr_dp(bus); self.y = self.read_x(bus, b, a); self.set_nz_x(self.y); 20 }
            0xB4 => { let (b, a) = self.addr_dp_x(bus); self.y = self.read_x(bus, b, a); self.set_nz_x(self.y); 24 }
            0xAC => { let (b, a) = self.addr_abs(bus); self.y = self.read_x(bus, b, a); self.set_nz_x(self.y); 24 }
            0xBC => { let (b, a) = self.addr_abs_x(bus); self.y = self.read_x(bus, b, a); self.set_nz_x(self.y); 24 }

            // STA / STX / STY / STZ
            0x85 => { let (b, a) = self.addr_dp(bus); self.write_m(bus, b, a, self.a); 20 }
            0x95 => { let (b, a) = self.addr_dp_x(bus); self.write_m(bus, b, a, self.a); 24 }
            0x8D => { let (b, a) = self.addr_abs(bus); self.write_m(bus, b, a, self.a); 24 }
            0x9D => { let (b, a) = self.addr_abs_x(bus); self.write_m(bus, b, a, self.a); 30 }
            0x99 => { let (b, a) = self.addr_abs_y(bus); self.write_m(bus, b, a, self.a); 30 }
            0x8F => { let (b, a) = self.addr_long(bus); self.write_m(bus, b, a, self.a); 30 }
            0x9F => { let (b, a) = self.addr_long_x(bus); self.write_m(bus, b, a, self.a); 30 }
            0x92 => { let (b, a) = self.addr_dp_ind(bus); self.write_m(bus, b, a, self.a); 30 }
            0x91 => { let (b, a) = self.addr_dp_ind_y(bus); self.write_m(bus, b, a, self.a); 36 }
            0x87 => { let (b, a) = self.addr_dp_ind_long(bus); self.write_m(bus, b, a, self.a); 36 }
            0x97 => { let (b, a) = self.addr_dp_ind_long_y(bus); self.write_m(bus, b, a, self.a); 36 }
            0x83 => { let (b, a) = self.addr_sr(bus); self.write_m(bus, b, a, self.a); 24 }
            0x93 => { let (b, a) = self.addr_sr_y(bus); self.write_m(bus, b, a, self.a); 42 }

            0x86 => { let (b, a) = self.addr_dp(bus); self.write_x(bus, b, a, self.x); 20 }
            0x96 => { let (b, a) = self.addr_dp_y(bus); self.write_x(bus, b, a, self.x); 24 }
            0x8E => { let (b, a) = self.addr_abs(bus); self.write_x(bus, b, a, self.x); 24 }
            0x84 => { let (b, a) = self.addr_dp(bus); self.write_x(bus, b, a, self.y); 20 }
            0x94 => { let (b, a) = self.addr_dp_x(bus); self.write_x(bus, b, a, self.y); 24 }
            0x8C => { let (b, a) = self.addr_abs(bus); self.write_x(bus, b, a, self.y); 24 }

            0x64 => { let (b, a) = self.addr_dp(bus); self.write_m(bus, b, a, 0); 20 }
            0x74 => { let (b, a) = self.addr_dp_x(bus); self.write_m(bus, b, a, 0); 24 }
            0x9C => { let (b, a) = self.addr_abs(bus); self.write_m(bus, b, a, 0); 24 }
            0x9E => { let (b, a) = self.addr_abs_x(bus); self.write_m(bus, b, a, 0); 30 }

            // INC / DEC
            0x1A => { self.a = self.inc_m_val(self.a); 12 }
            0x3A => { self.a = self.dec_m_val(self.a); 12 }
            0xE6 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); let r = self.inc_m_val(v); self.write_m(bus, b, a, r); 30 }
            0xF6 => { let (b, a) = self.addr_dp_x(bus); let v = self.read_m(bus, b, a); let r = self.inc_m_val(v); self.write_m(bus, b, a, r); 36 }
            0xEE => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); let r = self.inc_m_val(v); self.write_m(bus, b, a, r); 36 }
            0xFE => { let (b, a) = self.addr_abs_x(bus); let v = self.read_m(bus, b, a); let r = self.inc_m_val(v); self.write_m(bus, b, a, r); 42 }
            0xC6 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); let r = self.dec_m_val(v); self.write_m(bus, b, a, r); 30 }
            0xD6 => { let (b, a) = self.addr_dp_x(bus); let v = self.read_m(bus, b, a); let r = self.dec_m_val(v); self.write_m(bus, b, a, r); 36 }
            0xCE => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); let r = self.dec_m_val(v); self.write_m(bus, b, a, r); 36 }
            0xDE => { let (b, a) = self.addr_abs_x(bus); let v = self.read_m(bus, b, a); let r = self.dec_m_val(v); self.write_m(bus, b, a, r); 42 }

            0xE8 => { self.x = if self.is_x8() { (self.x as u8).wrapping_add(1) as u16 } else { self.x.wrapping_add(1) }; self.set_nz_x(self.x); 12 }
            0xC8 => { self.y = if self.is_x8() { (self.y as u8).wrapping_add(1) as u16 } else { self.y.wrapping_add(1) }; self.set_nz_x(self.y); 12 }
            0xCA => { self.x = if self.is_x8() { (self.x as u8).wrapping_sub(1) as u16 } else { self.x.wrapping_sub(1) }; self.set_nz_x(self.x); 12 }
            0x88 => { self.y = if self.is_x8() { (self.y as u8).wrapping_sub(1) as u16 } else { self.y.wrapping_sub(1) }; self.set_nz_x(self.y); 12 }

            // Full 65C816 ALU groups: ORA(0), AND(1), EOR(2), ADC(3), CMP(6), SBC(7)
            0x01 | 0x03 | 0x05 | 0x07 | 0x09 | 0x0D | 0x0F | 0x11 | 0x12 | 0x13 | 0x15 | 0x17
            | 0x19 | 0x1D | 0x1F | 0x21 | 0x23 | 0x25 | 0x27 | 0x29 | 0x2D | 0x2F | 0x31 | 0x32
            | 0x33 | 0x35 | 0x37 | 0x39 | 0x3D | 0x3F | 0x41 | 0x43 | 0x45 | 0x47 | 0x49 | 0x4D
            | 0x4F | 0x51 | 0x52 | 0x53 | 0x55 | 0x57 | 0x59 | 0x5D | 0x5F | 0x61 | 0x63 | 0x65
            | 0x67 | 0x69 | 0x6D | 0x6F | 0x71 | 0x72 | 0x73 | 0x75 | 0x77 | 0x79 | 0x7D | 0x7F
            | 0xC1 | 0xC3 | 0xC5 | 0xC7 | 0xC9 | 0xCD | 0xCF | 0xD1 | 0xD2 | 0xD3 | 0xD5 | 0xD7
            | 0xD9 | 0xDD | 0xDF | 0xE1 | 0xE3 | 0xE5 | 0xE7 | 0xE9 | 0xED | 0xEF | 0xF1 | 0xF2
            | 0xF3 | 0xF5 | 0xF7 | 0xF9 | 0xFD | 0xFF => self.execute_alu_group(opcode, bus),

            0xE0 => { let v = self.fetch_imm_x(bus); self.alu_cmp(self.x, v, self.is_x8()); 16 }
            0xE4 => { let (b, a) = self.addr_dp(bus); let v = self.read_x(bus, b, a); self.alu_cmp(self.x, v, self.is_x8()); 20 }
            0xEC => { let (b, a) = self.addr_abs(bus); let v = self.read_x(bus, b, a); self.alu_cmp(self.x, v, self.is_x8()); 24 }
            0xC0 => { let v = self.fetch_imm_x(bus); self.alu_cmp(self.y, v, self.is_x8()); 16 }
            0xC4 => { let (b, a) = self.addr_dp(bus); let v = self.read_x(bus, b, a); self.alu_cmp(self.y, v, self.is_x8()); 20 }
            0xCC => { let (b, a) = self.addr_abs(bus); let v = self.read_x(bus, b, a); self.alu_cmp(self.y, v, self.is_x8()); 24 }

            0x89 => {
                let v = self.fetch_imm_m(bus);
                if self.is_m8() {
                    self.set_flag(FLAG_Z, ((self.a as u8) & (v as u8)) == 0);
                } else {
                    self.set_flag(FLAG_Z, (self.a & v) == 0);
                }
                16
            }
            0x24 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); self.alu_bit(v); 20 }
            0x34 => { let (b, a) = self.addr_dp_x(bus); let v = self.read_m(bus, b, a); self.alu_bit(v); 24 }
            0x2C => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); self.alu_bit(v); 24 }
            0x3C => { let (b, a) = self.addr_abs_x(bus); let v = self.read_m(bus, b, a); self.alu_bit(v); 24 }

            // TSB / TRB
            0x04 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); let r = self.alu_tsb(v); self.write_m(bus, b, a, r); 30 }
            0x0C => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); let r = self.alu_tsb(v); self.write_m(bus, b, a, r); 36 }
            0x14 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); let r = self.alu_trb(v); self.write_m(bus, b, a, r); 30 }
            0x1C => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); let r = self.alu_trb(v); self.write_m(bus, b, a, r); 36 }

            // Shifts on A and memory (ASL, LSR, ROL, ROR)
            0x0A => { self.a = self.asl_val(self.a); 12 }
            0x06 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); let r = self.asl_val(v); self.write_m(bus, b, a, r); 30 }
            0x16 => { let (b, a) = self.addr_dp_x(bus); let v = self.read_m(bus, b, a); let r = self.asl_val(v); self.write_m(bus, b, a, r); 36 }
            0x0E => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); let r = self.asl_val(v); self.write_m(bus, b, a, r); 36 }
            0x1E => { let (b, a) = self.addr_abs_x(bus); let v = self.read_m(bus, b, a); let r = self.asl_val(v); self.write_m(bus, b, a, r); 42 }

            0x4A => { self.a = self.lsr_val(self.a); 12 }
            0x46 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); let r = self.lsr_val(v); self.write_m(bus, b, a, r); 30 }
            0x56 => { let (b, a) = self.addr_dp_x(bus); let v = self.read_m(bus, b, a); let r = self.lsr_val(v); self.write_m(bus, b, a, r); 36 }
            0x4E => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); let r = self.lsr_val(v); self.write_m(bus, b, a, r); 36 }
            0x5E => { let (b, a) = self.addr_abs_x(bus); let v = self.read_m(bus, b, a); let r = self.lsr_val(v); self.write_m(bus, b, a, r); 42 }

            0x2A => { self.a = self.rol_val(self.a); 12 }
            0x26 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); let r = self.rol_val(v); self.write_m(bus, b, a, r); 30 }
            0x36 => { let (b, a) = self.addr_dp_x(bus); let v = self.read_m(bus, b, a); let r = self.rol_val(v); self.write_m(bus, b, a, r); 36 }
            0x2E => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); let r = self.rol_val(v); self.write_m(bus, b, a, r); 36 }
            0x3E => { let (b, a) = self.addr_abs_x(bus); let v = self.read_m(bus, b, a); let r = self.rol_val(v); self.write_m(bus, b, a, r); 42 }

            0x6A => { self.a = self.ror_val(self.a); 12 }
            0x66 => { let (b, a) = self.addr_dp(bus); let v = self.read_m(bus, b, a); let r = self.ror_val(v); self.write_m(bus, b, a, r); 30 }
            0x76 => { let (b, a) = self.addr_dp_x(bus); let v = self.read_m(bus, b, a); let r = self.ror_val(v); self.write_m(bus, b, a, r); 36 }
            0x6E => { let (b, a) = self.addr_abs(bus); let v = self.read_m(bus, b, a); let r = self.ror_val(v); self.write_m(bus, b, a, r); 36 }
            0x7E => { let (b, a) = self.addr_abs_x(bus); let v = self.read_m(bus, b, a); let r = self.ror_val(v); self.write_m(bus, b, a, r); 42 }

            // Block move (MVN / MVP)
            0x54 | 0x44 => {
                let dst_bank = self.fetch_u8(bus);
                let src_bank = self.fetch_u8(bus);
                self.dbr = dst_bank;
                let byte = bus.read(src_bank, self.x);
                bus.write(dst_bank, self.y, byte);
                if opcode == 0x54 {
                    self.x = self.x.wrapping_add(1);
                    self.y = self.y.wrapping_add(1);
                } else {
                    self.x = self.x.wrapping_sub(1);
                    self.y = self.y.wrapping_sub(1);
                }
                self.sync_mode_registers();
                if self.a != 0 {
                    self.a = self.a.wrapping_sub(1);
                    self.pc = self.pc.wrapping_sub(3);
                } else {
                    self.a = 0xFFFF;
                }
                42
            }

            // Fallback for unmapped opcodes
            _ => 12,
        }
    }

    fn execute_alu_group(&mut self, opcode: u8, bus: &mut Bus) -> u32 {
        let (val, cycles) = match opcode & 0x1F {
            0x01 => { let (b, a) = self.addr_dp_x_ind(bus); (self.read_m(bus, b, a), 36) }
            0x03 => { let (b, a) = self.addr_sr(bus); (self.read_m(bus, b, a), 24) }
            0x05 => { let (b, a) = self.addr_dp(bus); (self.read_m(bus, b, a), 20) }
            0x07 => { let (b, a) = self.addr_dp_ind_long(bus); (self.read_m(bus, b, a), 36) }
            0x09 => (self.fetch_imm_m(bus), 16),
            0x0D => { let (b, a) = self.addr_abs(bus); (self.read_m(bus, b, a), 24) }
            0x0F => { let (b, a) = self.addr_long(bus); (self.read_m(bus, b, a), 30) }
            0x11 => { let (b, a) = self.addr_dp_ind_y(bus); (self.read_m(bus, b, a), 30) }
            0x12 => { let (b, a) = self.addr_dp_ind(bus); (self.read_m(bus, b, a), 30) }
            0x13 => { let (b, a) = self.addr_sr_y(bus); (self.read_m(bus, b, a), 42) }
            0x15 => { let (b, a) = self.addr_dp_x(bus); (self.read_m(bus, b, a), 24) }
            0x17 => { let (b, a) = self.addr_dp_ind_long_y(bus); (self.read_m(bus, b, a), 36) }
            0x19 => { let (b, a) = self.addr_abs_y(bus); (self.read_m(bus, b, a), 24) }
            0x1D => { let (b, a) = self.addr_abs_x(bus); (self.read_m(bus, b, a), 24) }
            0x1F => { let (b, a) = self.addr_long_x(bus); (self.read_m(bus, b, a), 30) }
            _ => unreachable!(),
        };

        match opcode >> 5 {
            0 => self.alu_ora(val),
            1 => self.alu_and(val),
            2 => self.alu_eor(val),
            3 => self.alu_adc(val),
            6 => self.alu_cmp(self.a, val, self.is_m8()),
            7 => self.alu_sbc(val),
            _ => unreachable!(),
        }
        cycles
    }

    fn write_x(&self, bus: &mut Bus, bank: u8, addr: u16, val: u16) {
        bus.write(bank, addr, val as u8);
        if !self.is_x8() {
            bus.write(bank, addr.wrapping_add(1), (val >> 8) as u8);
        }
    }

    fn load_a(&mut self, val: u16) {
        if self.is_m8() {
            self.a = (self.a & 0xFF00) | (val & 0x00FF);
        } else {
            self.a = val;
        }
        self.set_nz_m(self.a);
    }

    fn branch(&mut self, bus: &mut Bus, cond: bool) -> u32 {
        let off = self.fetch_u8(bus) as i8 as i16;
        if cond {
            self.pc = self.pc.wrapping_add(off as u16);
            18
        } else {
            12
        }
    }

    fn inc_m_val(&mut self, val: u16) -> u16 {
        let res = if self.is_m8() {
            (val & 0xFF00) | (((val as u8).wrapping_add(1)) as u16)
        } else {
            val.wrapping_add(1)
        };
        self.set_nz_m(res);
        res
    }

    fn dec_m_val(&mut self, val: u16) -> u16 {
        let res = if self.is_m8() {
            (val & 0xFF00) | (((val as u8).wrapping_sub(1)) as u16)
        } else {
            val.wrapping_sub(1)
        };
        self.set_nz_m(res);
        res
    }

    fn alu_adc(&mut self, val: u16) {
        let carry = u32::from((self.p & FLAG_C) != 0);
        if self.is_m8() {
            let a = (self.a & 0xFF) as u32;
            let v = (val & 0xFF) as u32;
            let sum = a + v + carry;
            let res = sum as u8;
            let overflow = (!(a ^ v) & (a ^ (res as u32)) & 0x80) != 0;
            self.a = (self.a & 0xFF00) | (res as u16);
            self.set_flag(FLAG_C, sum > 0xFF);
            self.set_flag(FLAG_V, overflow);
        } else {
            let a = self.a as u32;
            let v = val as u32;
            let sum = a + v + carry;
            let res = sum as u16;
            let overflow = (!(a ^ v) & (a ^ (res as u32)) & 0x8000) != 0;
            self.a = res;
            self.set_flag(FLAG_C, sum > 0xFFFF);
            self.set_flag(FLAG_V, overflow);
        }
        self.set_nz_m(self.a);
    }

    fn alu_sbc(&mut self, val: u16) {
        let inv = if self.is_m8() { (!val) & 0xFF } else { !val };
        self.alu_adc(inv);
    }

    fn alu_cmp(&mut self, lhs: u16, rhs: u16, is_8bit: bool) {
        if is_8bit {
            let l = lhs as u8;
            let r = rhs as u8;
            let diff = l.wrapping_sub(r);
            self.set_flag(FLAG_C, l >= r);
            self.set_flag(FLAG_Z, diff == 0);
            self.set_flag(FLAG_N, (diff & 0x80) != 0);
        } else {
            let diff = lhs.wrapping_sub(rhs);
            self.set_flag(FLAG_C, lhs >= rhs);
            self.set_flag(FLAG_Z, diff == 0);
            self.set_flag(FLAG_N, (diff & 0x8000) != 0);
        }
    }

    fn alu_and(&mut self, val: u16) {
        if self.is_m8() {
            self.a = (self.a & 0xFF00) | ((self.a & val) & 0xFF);
        } else {
            self.a &= val;
        }
        self.set_nz_m(self.a);
    }

    fn alu_ora(&mut self, val: u16) {
        if self.is_m8() {
            self.a = (self.a & 0xFF00) | ((self.a | val) & 0xFF);
        } else {
            self.a |= val;
        }
        self.set_nz_m(self.a);
    }

    fn alu_eor(&mut self, val: u16) {
        if self.is_m8() {
            self.a = (self.a & 0xFF00) | ((self.a ^ val) & 0xFF);
        } else {
            self.a ^= val;
        }
        self.set_nz_m(self.a);
    }

    fn alu_bit(&mut self, val: u16) {
        if self.is_m8() {
            let v = val as u8;
            self.set_flag(FLAG_Z, ((self.a as u8) & v) == 0);
            self.set_flag(FLAG_N, (v & 0x80) != 0);
            self.set_flag(FLAG_V, (v & 0x40) != 0);
        } else {
            self.set_flag(FLAG_Z, (self.a & val) == 0);
            self.set_flag(FLAG_N, (val & 0x8000) != 0);
            self.set_flag(FLAG_V, (val & 0x4000) != 0);
        }
    }

    fn alu_tsb(&mut self, val: u16) -> u16 {
        if self.is_m8() {
            let a = self.a as u8;
            let v = val as u8;
            self.set_flag(FLAG_Z, (a & v) == 0);
            (val & 0xFF00) | ((v | a) as u16)
        } else {
            self.set_flag(FLAG_Z, (self.a & val) == 0);
            val | self.a
        }
    }

    fn alu_trb(&mut self, val: u16) -> u16 {
        if self.is_m8() {
            let a = self.a as u8;
            let v = val as u8;
            self.set_flag(FLAG_Z, (a & v) == 0);
            (val & 0xFF00) | ((v & !a) as u16)
        } else {
            self.set_flag(FLAG_Z, (self.a & val) == 0);
            val & !self.a
        }
    }

    fn asl_val(&mut self, val: u16) -> u16 {
        if self.is_m8() {
            let b = val as u8;
            self.set_flag(FLAG_C, (b & 0x80) != 0);
            let res = (val & 0xFF00) | ((b << 1) as u16);
            self.set_nz_m(res);
            res
        } else {
            self.set_flag(FLAG_C, (val & 0x8000) != 0);
            let res = val << 1;
            self.set_nz_m(res);
            res
        }
    }

    fn lsr_val(&mut self, val: u16) -> u16 {
        if self.is_m8() {
            let b = val as u8;
            self.set_flag(FLAG_C, (b & 0x01) != 0);
            let res = (val & 0xFF00) | ((b >> 1) as u16);
            self.set_nz_m(res);
            res
        } else {
            self.set_flag(FLAG_C, (val & 0x0001) != 0);
            let res = val >> 1;
            self.set_nz_m(res);
            res
        }
    }

    fn rol_val(&mut self, val: u16) -> u16 {
        let old_c = u16::from((self.p & FLAG_C) != 0);
        if self.is_m8() {
            let b = val as u8;
            self.set_flag(FLAG_C, (b & 0x80) != 0);
            let res = (val & 0xFF00) | (((b << 1) as u16) | old_c);
            self.set_nz_m(res);
            res
        } else {
            self.set_flag(FLAG_C, (val & 0x8000) != 0);
            let res = (val << 1) | old_c;
            self.set_nz_m(res);
            res
        }
    }

    fn ror_val(&mut self, val: u16) -> u16 {
        if self.is_m8() {
            let old_c = if (self.p & FLAG_C) != 0 { 0x80 } else { 0 };
            let b = val as u8;
            self.set_flag(FLAG_C, (b & 0x01) != 0);
            let res = (val & 0xFF00) | (((b >> 1) | old_c) as u16);
            self.set_nz_m(res);
            res
        } else {
            let old_c = if (self.p & FLAG_C) != 0 { 0x8000 } else { 0 };
            self.set_flag(FLAG_C, (val & 0x0001) != 0);
            let res = (val >> 1) | old_c;
            self.set_nz_m(res);
            res
        }
    }
}
