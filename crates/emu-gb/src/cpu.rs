use crate::bus::Bus;

const FLAG_Z: u8 = 0b1000_0000;
const FLAG_N: u8 = 0b0100_0000;
const FLAG_H: u8 = 0b0010_0000;
const FLAG_C: u8 = 0b0001_0000;

/// Sharp LR35902 (SM83) CPU for the classic Game Boy (DMG).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Cpu {
    pub a: u8,
    pub f: u8,
    pub b: u8,
    pub c: u8,
    pub d: u8,
    pub e: u8,
    pub h: u8,
    pub l: u8,
    pub sp: u16,
    pub pc: u16,
    pub ime: bool,
    ime_scheduled: bool,
    pub halted: bool,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    /// Initializes the CPU to the DMG post-boot ROM state.
    pub fn new() -> Self {
        Self {
            a: 0x01,
            f: 0xB0,
            b: 0x00,
            c: 0x13,
            d: 0x00,
            e: 0xD8,
            h: 0x01,
            l: 0x4D,
            sp: 0xFFFE,
            pc: 0x0100,
            ime: false,
            ime_scheduled: false,
            halted: false,
        }
    }

    pub fn af(&self) -> u16 {
        ((self.a as u16) << 8) | (self.f as u16)
    }

    pub fn set_af(&mut self, val: u16) {
        self.a = (val >> 8) as u8;
        self.f = (val as u8) & 0xF0;
    }

    pub fn bc(&self) -> u16 {
        ((self.b as u16) << 8) | (self.c as u16)
    }

    pub fn set_bc(&mut self, val: u16) {
        self.b = (val >> 8) as u8;
        self.c = val as u8;
    }

    pub fn de(&self) -> u16 {
        ((self.d as u16) << 8) | (self.e as u16)
    }

    pub fn set_de(&mut self, val: u16) {
        self.d = (val >> 8) as u8;
        self.e = val as u8;
    }

    pub fn hl(&self) -> u16 {
        ((self.h as u16) << 8) | (self.l as u16)
    }

    pub fn set_hl(&mut self, val: u16) {
        self.h = (val >> 8) as u8;
        self.l = val as u8;
    }

    pub fn flag_z(&self) -> bool {
        self.f & FLAG_Z != 0
    }

    pub fn flag_n(&self) -> bool {
        self.f & FLAG_N != 0
    }

    pub fn flag_h(&self) -> bool {
        self.f & FLAG_H != 0
    }

    pub fn flag_c(&self) -> bool {
        self.f & FLAG_C != 0
    }

    pub fn set_flag_z(&mut self, set: bool) {
        self.set_flag_bit(FLAG_Z, set);
    }

    pub fn set_flag_n(&mut self, set: bool) {
        self.set_flag_bit(FLAG_N, set);
    }

    pub fn set_flag_h(&mut self, set: bool) {
        self.set_flag_bit(FLAG_H, set);
    }

    pub fn set_flag_c(&mut self, set: bool) {
        self.set_flag_bit(FLAG_C, set);
    }

    fn set_flag_bit(&mut self, mask: u8, set: bool) {
        if set {
            self.f |= mask;
        } else {
            self.f &= !mask;
        }
        self.f &= 0xF0;
    }

    pub fn set_flags(&mut self, z: bool, n: bool, h: bool, c: bool) {
        self.f = (if z { FLAG_Z } else { 0 })
            | (if n { FLAG_N } else { 0 })
            | (if h { FLAG_H } else { 0 })
            | (if c { FLAG_C } else { 0 });
    }

    /// Executes one CPU instruction (or services an interrupt) and returns T-cycles consumed.
    pub fn step(&mut self, bus: &mut Bus) -> u8 {
        if let Some(cycles) = self.handle_interrupts(bus) {
            return cycles;
        }

        if self.halted {
            return 4;
        }

        let enable_ime_after = self.ime_scheduled;
        self.ime_scheduled = false;

        let opcode = self.fetch_u8(bus);
        let cycles = self.execute(opcode, bus);

        if enable_ime_after {
            self.ime = true;
        }

        cycles
    }

    fn handle_interrupts(&mut self, bus: &mut Bus) -> Option<u8> {
        let pending = bus.ie() & bus.if_reg() & 0x1F;
        if pending == 0 {
            return None;
        }

        self.halted = false;
        if !self.ime {
            return None;
        }

        let bit = pending.trailing_zeros() as u8;
        bus.set_if_reg(bus.if_reg() & !(1 << bit));
        self.ime = false;
        self.ime_scheduled = false;

        self.push_u16(bus, self.pc);
        self.pc = 0x0040 + (bit as u16) * 8;
        Some(20)
    }

    fn fetch_u8(&mut self, bus: &Bus) -> u8 {
        let val = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        val
    }

    fn fetch_u16(&mut self, bus: &Bus) -> u16 {
        let lo = self.fetch_u8(bus) as u16;
        let hi = self.fetch_u8(bus) as u16;
        (hi << 8) | lo
    }

    fn push_u16(&mut self, bus: &mut Bus, val: u16) {
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, (val >> 8) as u8);
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, val as u8);
    }

    fn pop_u16(&mut self, bus: &Bus) -> u16 {
        let lo = bus.read(self.sp) as u16;
        self.sp = self.sp.wrapping_add(1);
        let hi = bus.read(self.sp) as u16;
        self.sp = self.sp.wrapping_add(1);
        (hi << 8) | lo
    }

    fn read_r8(&self, bus: &Bus, idx: u8) -> u8 {
        match idx & 0x07 {
            0 => self.b,
            1 => self.c,
            2 => self.d,
            3 => self.e,
            4 => self.h,
            5 => self.l,
            6 => bus.read(self.hl()),
            7 => self.a,
            _ => unreachable!(),
        }
    }

    fn write_r8(&mut self, bus: &mut Bus, idx: u8, val: u8) {
        match idx & 0x07 {
            0 => self.b = val,
            1 => self.c = val,
            2 => self.d = val,
            3 => self.e = val,
            4 => self.h = val,
            5 => self.l = val,
            6 => bus.write(self.hl(), val),
            7 => self.a = val,
            _ => unreachable!(),
        }
    }

    fn check_cond(&self, cc: u8) -> bool {
        match cc & 0x03 {
            0 => !self.flag_z(), // NZ
            1 => self.flag_z(),  // Z
            2 => !self.flag_c(), // NC
            3 => self.flag_c(),  // C
            _ => unreachable!(),
        }
    }

    fn execute(&mut self, opcode: u8, bus: &mut Bus) -> u8 {
        match opcode {
            // NOP
            0x00 => 4,

            // LD rr, d16
            0x01 => {
                let v = self.fetch_u16(bus);
                self.set_bc(v);
                12
            }
            0x11 => {
                let v = self.fetch_u16(bus);
                self.set_de(v);
                12
            }
            0x21 => {
                let v = self.fetch_u16(bus);
                self.set_hl(v);
                12
            }
            0x31 => {
                self.sp = self.fetch_u16(bus);
                12
            }

            // LD (rr), A / LD A, (rr)
            0x02 => {
                bus.write(self.bc(), self.a);
                8
            }
            0x12 => {
                bus.write(self.de(), self.a);
                8
            }
            0x22 => {
                let addr = self.hl();
                bus.write(addr, self.a);
                self.set_hl(addr.wrapping_add(1));
                8
            }
            0x32 => {
                let addr = self.hl();
                bus.write(addr, self.a);
                self.set_hl(addr.wrapping_sub(1));
                8
            }
            0x0A => {
                self.a = bus.read(self.bc());
                8
            }
            0x1A => {
                self.a = bus.read(self.de());
                8
            }
            0x2A => {
                let addr = self.hl();
                self.a = bus.read(addr);
                self.set_hl(addr.wrapping_add(1));
                8
            }
            0x3A => {
                let addr = self.hl();
                self.a = bus.read(addr);
                self.set_hl(addr.wrapping_sub(1));
                8
            }

            // LD (a16), SP
            0x08 => {
                let addr = self.fetch_u16(bus);
                bus.write(addr, self.sp as u8);
                bus.write(addr.wrapping_add(1), (self.sp >> 8) as u8);
                20
            }

            // 16-bit INC / DEC
            0x03 => {
                self.set_bc(self.bc().wrapping_add(1));
                8
            }
            0x13 => {
                self.set_de(self.de().wrapping_add(1));
                8
            }
            0x23 => {
                self.set_hl(self.hl().wrapping_add(1));
                8
            }
            0x33 => {
                self.sp = self.sp.wrapping_add(1);
                8
            }
            0x0B => {
                self.set_bc(self.bc().wrapping_sub(1));
                8
            }
            0x1B => {
                self.set_de(self.de().wrapping_sub(1));
                8
            }
            0x2B => {
                self.set_hl(self.hl().wrapping_sub(1));
                8
            }
            0x3B => {
                self.sp = self.sp.wrapping_sub(1);
                8
            }

            // ADD HL, rr
            0x09 => {
                self.alu_add_hl(self.bc());
                8
            }
            0x19 => {
                self.alu_add_hl(self.de());
                8
            }
            0x29 => {
                self.alu_add_hl(self.hl());
                8
            }
            0x39 => {
                self.alu_add_hl(self.sp);
                8
            }

            // 8-bit INC r
            0x04 | 0x0C | 0x14 | 0x1C | 0x24 | 0x2C | 0x34 | 0x3C => {
                let idx = (opcode >> 3) & 0x07;
                let val = self.read_r8(bus, idx);
                let res = self.alu_inc(val);
                self.write_r8(bus, idx, res);
                if idx == 6 { 12 } else { 4 }
            }

            // 8-bit DEC r
            0x05 | 0x0D | 0x15 | 0x1D | 0x25 | 0x2D | 0x35 | 0x3D => {
                let idx = (opcode >> 3) & 0x07;
                let val = self.read_r8(bus, idx);
                let res = self.alu_dec(val);
                self.write_r8(bus, idx, res);
                if idx == 6 { 12 } else { 4 }
            }

            // LD r, d8
            0x06 | 0x0E | 0x16 | 0x1E | 0x26 | 0x2E | 0x36 | 0x3E => {
                let idx = (opcode >> 3) & 0x07;
                let val = self.fetch_u8(bus);
                self.write_r8(bus, idx, val);
                if idx == 6 { 12 } else { 8 }
            }

            // Accumulator rotates & misc
            0x07 => {
                // RLCA
                let c = (self.a & 0x80) != 0;
                self.a = self.a.rotate_left(1);
                self.set_flags(false, false, false, c);
                4
            }
            0x0F => {
                // RRCA
                let c = (self.a & 0x01) != 0;
                self.a = self.a.rotate_right(1);
                self.set_flags(false, false, false, c);
                4
            }
            0x17 => {
                // RLA
                let old_c = u8::from(self.flag_c());
                let new_c = (self.a & 0x80) != 0;
                self.a = (self.a << 1) | old_c;
                self.set_flags(false, false, false, new_c);
                4
            }
            0x1F => {
                // RRA
                let old_c = if self.flag_c() { 0x80 } else { 0x00 };
                let new_c = (self.a & 0x01) != 0;
                self.a = (self.a >> 1) | old_c;
                self.set_flags(false, false, false, new_c);
                4
            }
            0x27 => {
                // DAA
                self.alu_daa();
                4
            }
            0x2F => {
                // CPL
                self.a = !self.a;
                self.set_flag_n(true);
                self.set_flag_h(true);
                4
            }
            0x37 => {
                // SCF
                self.set_flag_n(false);
                self.set_flag_h(false);
                self.set_flag_c(true);
                4
            }
            0x3F => {
                // CCF
                let c = !self.flag_c();
                self.set_flag_n(false);
                self.set_flag_h(false);
                self.set_flag_c(c);
                4
            }

            // STOP
            0x10 => {
                let _ = self.fetch_u8(bus);
                4
            }

            // JR r8 & JR cc, r8
            0x18 => {
                let offset = self.fetch_u8(bus) as i8 as i16;
                self.pc = self.pc.wrapping_add(offset as u16);
                12
            }
            0x20 | 0x28 | 0x30 | 0x38 => {
                let offset = self.fetch_u8(bus) as i8 as i16;
                let cc = (opcode >> 3) & 0x03;
                if self.check_cond(cc) {
                    self.pc = self.pc.wrapping_add(offset as u16);
                    12
                } else {
                    8
                }
            }

            // HALT
            0x76 => {
                self.halted = true;
                4
            }

            // LD r, r'
            0x40..=0x7F => {
                let dst = (opcode >> 3) & 0x07;
                let src = opcode & 0x07;
                let val = self.read_r8(bus, src);
                self.write_r8(bus, dst, val);
                if dst == 6 || src == 6 { 8 } else { 4 }
            }

            // 8-bit ALU r
            0x80..=0xBF => {
                let op = (opcode >> 3) & 0x07;
                let src = opcode & 0x07;
                let val = self.read_r8(bus, src);
                self.alu_op(op, val);
                if src == 6 { 8 } else { 4 }
            }

            // 8-bit ALU d8
            0xC6 | 0xCE | 0xD6 | 0xDE | 0xE6 | 0xEE | 0xF6 | 0xFE => {
                let op = (opcode >> 3) & 0x07;
                let val = self.fetch_u8(bus);
                self.alu_op(op, val);
                8
            }

            // RET cc
            0xC0 | 0xC8 | 0xD0 | 0xD8 => {
                let cc = (opcode >> 3) & 0x03;
                if self.check_cond(cc) {
                    self.pc = self.pop_u16(bus);
                    20
                } else {
                    8
                }
            }

            // RET / RETI
            0xC9 => {
                self.pc = self.pop_u16(bus);
                16
            }
            0xD9 => {
                self.pc = self.pop_u16(bus);
                self.ime = true;
                16
            }

            // JP cc, a16 / JP a16 / JP (HL)
            0xC2 | 0xCA | 0xD2 | 0xDA => {
                let addr = self.fetch_u16(bus);
                let cc = (opcode >> 3) & 0x03;
                if self.check_cond(cc) {
                    self.pc = addr;
                    16
                } else {
                    12
                }
            }
            0xC3 => {
                self.pc = self.fetch_u16(bus);
                16
            }
            0xE9 => {
                self.pc = self.hl();
                4
            }

            // CALL cc, a16 / CALL a16
            0xC4 | 0xCC | 0xD4 | 0xDC => {
                let addr = self.fetch_u16(bus);
                let cc = (opcode >> 3) & 0x03;
                if self.check_cond(cc) {
                    self.push_u16(bus, self.pc);
                    self.pc = addr;
                    24
                } else {
                    12
                }
            }
            0xCD => {
                let addr = self.fetch_u16(bus);
                self.push_u16(bus, self.pc);
                self.pc = addr;
                24
            }

            // RST
            0xC7 | 0xCF | 0xD7 | 0xDF | 0xE7 | 0xEF | 0xF7 | 0xFF => {
                let vec = (opcode & 0x38) as u16;
                self.push_u16(bus, self.pc);
                self.pc = vec;
                16
            }

            // POP / PUSH
            0xC1 => {
                let v = self.pop_u16(bus);
                self.set_bc(v);
                12
            }
            0xD1 => {
                let v = self.pop_u16(bus);
                self.set_de(v);
                12
            }
            0xE1 => {
                let v = self.pop_u16(bus);
                self.set_hl(v);
                12
            }
            0xF1 => {
                let v = self.pop_u16(bus);
                self.set_af(v);
                12
            }
            0xC5 => {
                self.push_u16(bus, self.bc());
                16
            }
            0xD5 => {
                self.push_u16(bus, self.de());
                16
            }
            0xE5 => {
                self.push_u16(bus, self.hl());
                16
            }
            0xF5 => {
                self.push_u16(bus, self.af());
                16
            }

            // High RAM & absolute A loads
            0xE0 => {
                let offset = self.fetch_u8(bus) as u16;
                bus.write(0xFF00 | offset, self.a);
                12
            }
            0xF0 => {
                let offset = self.fetch_u8(bus) as u16;
                self.a = bus.read(0xFF00 | offset);
                12
            }
            0xE2 => {
                bus.write(0xFF00 | (self.c as u16), self.a);
                8
            }
            0xF2 => {
                self.a = bus.read(0xFF00 | (self.c as u16));
                8
            }
            0xEA => {
                let addr = self.fetch_u16(bus);
                bus.write(addr, self.a);
                16
            }
            0xFA => {
                let addr = self.fetch_u16(bus);
                self.a = bus.read(addr);
                16
            }

            // SP arithmetic & HL=SP+r8 / SP=HL
            0xE8 => {
                let r8 = self.fetch_u8(bus) as i8 as i16 as u16;
                self.sp = self.alu_add_sp_offset(r8);
                16
            }
            0xF8 => {
                let r8 = self.fetch_u8(bus) as i8 as i16 as u16;
                let res = self.alu_add_sp_offset(r8);
                self.set_hl(res);
                12
            }
            0xF9 => {
                self.sp = self.hl();
                8
            }

            // DI / EI
            0xF3 => {
                self.ime = false;
                self.ime_scheduled = false;
                4
            }
            0xFB => {
                self.ime_scheduled = true;
                4
            }

            // CB prefix
            0xCB => {
                let cb = self.fetch_u8(bus);
                self.execute_cb(cb, bus)
            }

            // Illegal / unmapped opcodes act as 1-byte 4-cycle NOP
            _ => 4,
        }
    }

    fn execute_cb(&mut self, cb: u8, bus: &mut Bus) -> u8 {
        let reg = cb & 0x07;
        let bit = (cb >> 3) & 0x07;
        let val = self.read_r8(bus, reg);
        let is_hl = reg == 6;

        match cb >> 6 {
            0 => {
                let res = match bit {
                    0 => {
                        // RLC
                        let c = (val & 0x80) != 0;
                        let r = val.rotate_left(1);
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    1 => {
                        // RRC
                        let c = (val & 0x01) != 0;
                        let r = val.rotate_right(1);
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    2 => {
                        // RL
                        let old_c = u8::from(self.flag_c());
                        let c = (val & 0x80) != 0;
                        let r = (val << 1) | old_c;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    3 => {
                        // RR
                        let old_c = if self.flag_c() { 0x80 } else { 0x00 };
                        let c = (val & 0x01) != 0;
                        let r = (val >> 1) | old_c;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    4 => {
                        // SLA
                        let c = (val & 0x80) != 0;
                        let r = val << 1;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    5 => {
                        // SRA
                        let c = (val & 0x01) != 0;
                        let r = ((val as i8) >> 1) as u8;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    6 => {
                        // SWAP
                        let r = val.rotate_left(4);
                        self.set_flags(r == 0, false, false, false);
                        r
                    }
                    7 => {
                        // SRL
                        let c = (val & 0x01) != 0;
                        let r = val >> 1;
                        self.set_flags(r == 0, false, false, c);
                        r
                    }
                    _ => unreachable!(),
                };
                self.write_r8(bus, reg, res);
                if is_hl { 16 } else { 8 }
            }
            1 => {
                // BIT b, r
                let z = (val & (1 << bit)) == 0;
                self.set_flag_z(z);
                self.set_flag_n(false);
                self.set_flag_h(true);
                if is_hl { 12 } else { 8 }
            }
            2 => {
                // RES b, r
                self.write_r8(bus, reg, val & !(1 << bit));
                if is_hl { 16 } else { 8 }
            }
            3 => {
                // SET b, r
                self.write_r8(bus, reg, val | (1 << bit));
                if is_hl { 16 } else { 8 }
            }
            _ => unreachable!(),
        }
    }

    fn alu_op(&mut self, op: u8, val: u8) {
        match op {
            0 => self.alu_add(val, false), // ADD
            1 => self.alu_add(val, true),  // ADC
            2 => self.alu_sub(val, false), // SUB
            3 => self.alu_sub(val, true),  // SBC
            4 => {
                self.a &= val;
                self.set_flags(self.a == 0, false, true, false);
            }
            5 => {
                self.a ^= val;
                self.set_flags(self.a == 0, false, false, false);
            }
            6 => {
                self.a |= val;
                self.set_flags(self.a == 0, false, false, false);
            }
            7 => {
                let _ = self.sub_with_flags(val, 0);
            }
            _ => unreachable!(),
        }
    }

    fn alu_add(&mut self, val: u8, with_carry: bool) {
        let carry = if with_carry && self.flag_c() { 1 } else { 0 };
        let sum = self.a as u16 + val as u16 + carry as u16;
        let res = sum as u8;
        let h = ((self.a & 0x0F) + (val & 0x0F) + carry) > 0x0F;
        let c = sum > 0xFF;
        self.a = res;
        self.set_flags(res == 0, false, h, c);
    }

    fn alu_sub(&mut self, val: u8, with_carry: bool) {
        let carry = if with_carry && self.flag_c() { 1 } else { 0 };
        self.a = self.sub_with_flags(val, carry);
    }

    fn sub_with_flags(&mut self, val: u8, carry: u8) -> u8 {
        let diff = (self.a as i16) - (val as i16) - (carry as i16);
        let res = diff as u8;
        let h = ((self.a & 0x0F) as i16 - (val & 0x0F) as i16 - (carry as i16)) < 0;
        let c = diff < 0;
        self.set_flags(res == 0, true, h, c);
        res
    }

    fn alu_inc(&mut self, val: u8) -> u8 {
        let res = val.wrapping_add(1);
        self.set_flag_z(res == 0);
        self.set_flag_n(false);
        self.set_flag_h((val & 0x0F) == 0x0F);
        res
    }

    fn alu_dec(&mut self, val: u8) -> u8 {
        let res = val.wrapping_sub(1);
        self.set_flag_z(res == 0);
        self.set_flag_n(true);
        self.set_flag_h((val & 0x0F) == 0x00);
        res
    }

    fn alu_add_hl(&mut self, val: u16) {
        let hl = self.hl();
        let sum = hl as u32 + val as u32;
        let h = ((hl & 0x0FFF) + (val & 0x0FFF)) > 0x0FFF;
        let c = sum > 0xFFFF;
        self.set_hl(sum as u16);
        self.set_flag_n(false);
        self.set_flag_h(h);
        self.set_flag_c(c);
    }

    fn alu_add_sp_offset(&mut self, offset: u16) -> u16 {
        let h = ((self.sp & 0x000F) + (offset & 0x000F)) > 0x000F;
        let c = ((self.sp & 0x00FF) + (offset & 0x00FF)) > 0x00FF;
        self.set_flags(false, false, h, c);
        self.sp.wrapping_add(offset)
    }

    fn alu_daa(&mut self) {
        let mut adjust = 0u8;
        let mut c = self.flag_c();

        if !self.flag_n() {
            if self.flag_h() || (self.a & 0x0F) > 0x09 {
                adjust |= 0x06;
            }
            if c || self.a > 0x99 {
                adjust |= 0x60;
                c = true;
            }
            self.a = self.a.wrapping_add(adjust);
        } else {
            if self.flag_h() {
                adjust |= 0x06;
            }
            if c {
                adjust |= 0x60;
            }
            self.a = self.a.wrapping_sub(adjust);
        }

        self.set_flag_z(self.a == 0);
        self.set_flag_h(false);
        self.set_flag_c(c);
    }
}
