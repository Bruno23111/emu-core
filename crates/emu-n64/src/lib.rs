#![forbid(unsafe_code)]

mod audio;
mod cartridge;
mod serial;
mod rsp;
mod rdp;

use audio::{AudioInterface, AI_BASE};
use cartridge::{CartridgeInterface, PI_BASE, ROM_BASE};

use rdp::Rdp;
use rsp::Rsp;
use serial::{Serial, PIF_RAM, SI_BASE};
use emu_core::{EmulatorCore, JoypadState, VideoSpec, RGBA_BYTES_PER_PIXEL};

pub const FRAME_DURATION_SECS: f64 = 1.0 / 60.0;

const WIDTH: usize = 320;
const HEIGHT: usize = 240;
const RDRAM_SIZE: usize = 8 * 1024 * 1024;
const MI_BASE: u32 = 0x0430_0000;
const VI_BASE: u32 = 0x0440_0000;
const BOOT_OFFSET: usize = 0x1000;
const BOOT_WINDOW: usize = 1024 * 1024;
// Approximate CPU throughput while keeping Count, AI and RSP on their own clocks.
const CPU_TICKS_PER_SECOND: usize = 12_000_000;
const COUNT_PER_TICK: u32 = 4;
const RSP_CYCLES_PER_TICK: usize = 5;

#[derive(Clone, Copy)]
#[repr(u32)]
enum Television {
    Pal = 0,
    Ntsc = 1,
    Mpal = 2,
}

impl Television {
    fn for_rom(rom: &[u8]) -> Self {
        // Ocarina of Time's European GameCube release uses the 60 Hz video mode.
        if rom.get(0x10..0x18) == Some(&[0x09, 0x46, 0x5a, 0xc3, 0xf8, 0xcb, 0x50, 0x1b]) {
            return Self::Ntsc;
        }
        match rom.get(0x3e).copied() {
            Some(b'D' | b'F' | b'I' | b'P' | b'S' | b'U' | b'X' | b'Y') => Self::Pal,
            Some(b'B') => Self::Mpal,
            _ => Self::Ntsc,
        }
    }

    fn refresh_hz(self) -> usize {
        match self {
            Self::Pal => 50,
            Self::Ntsc | Self::Mpal => 60,
        }
    }

    fn dac_clock(self) -> u64 {
        match self {
            Self::Pal => 49_656_530,
            Self::Ntsc => 48_681_812,
            Self::Mpal => 48_628_316,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct TlbEntry {
    mask: u32,
    high: u32,
    low: [u32; 2],
}

impl TlbEntry {
    fn matches(self, address: u32, asid: u32) -> bool {
        let global = self.low[0] & self.low[1] & 1 != 0;
        (address ^ self.high) & !(self.mask | 0x1fff) == 0
            && (global || (self.high ^ asid) & 0xff == 0)
    }
}

enum FpuFault {
    Exception,
    Unsupported,
}

pub struct N64 {
    rom: Vec<u8>,
    television: Television,
    ram: Vec<u8>,
    framebuffer: Vec<u8>,
    registers: [u64; 32],
    cop0: [u32; 32],
    tlb: [TlbEntry; 32],
    fcr31: u32,
    fpr: [u64; 32],
    hi: u64,
    lo: u64,
    pc: u32,
    next_pc: u32,
    vi: [u32; 14],
    vi_line: u32,
    vi_phase: u32,
    vi_interrupt: bool,
    mi_mode: u32,
    mi_mask: u32,
    delay_slot: bool,
    joypad: JoypadState,
    analog: [i8; 2],
    c_buttons: [bool; 4],
    ai: AudioInterface,
    serial: Serial,
    rsp: Rsp,
    rdp: Rdp,
    pi: CartridgeInterface,
    error: Option<String>,
}

impl Default for N64 {
    fn default() -> Self {
        Self {
            rom: Vec::new(),
            television: Television::Ntsc,
            ram: vec![0; RDRAM_SIZE],
            framebuffer: vec![0; WIDTH * HEIGHT * RGBA_BYTES_PER_PIXEL],
            registers: [0; 32],
            cop0: [0; 32],
            tlb: [TlbEntry::default(); 32],
            fcr31: 0,
            fpr: [0; 32],
            hi: 0,
            lo: 0,
            pc: 0,
            next_pc: 0,
            vi: [0; 14],
            vi_line: 0,
            vi_phase: 0,
            vi_interrupt: false,
            mi_mode: 0,
            mi_mask: 0,
            delay_slot: false,
            joypad: JoypadState::default(),
            analog: [0; 2],
            c_buttons: [false; 4],
            ai: AudioInterface::new(Television::Ntsc.dac_clock()),
            serial: Serial::default(),
            rsp: Rsp::default(),
            rdp: Rdp::default(),
            pi: CartridgeInterface::default(),
            error: None,
        }
    }
}

impl N64 {
    fn translate(&self, address: u32, width: usize, write: bool) -> Result<u32, String> {
        if address as usize & (width - 1) != 0 {
            return Err(format!("endereço desalinhado {address:#010x}"));
        }
        if (0x8000_0000..0xc000_0000).contains(&address) {
            return Ok(address & 0x1fff_ffff);
        }
        for entry in &self.tlb {
            let pair_mask = entry.mask | 0x1fff;
            if !entry.matches(address, self.cop0[10]) {
                continue;
            }
            let page_size = (pair_mask + 1) >> 1;
            let page = entry.low[usize::from(address & page_size != 0)];
            if page & 2 == 0 || (write && page & 4 == 0) {
                return Err(format!("página TLB inválida ou protegida: {address:#010x}"));
            }
            let offset_mask = page_size - 1;
            return Ok((((page >> 6) << 12) & !offset_mask) | (address & offset_mask));
        }
        Err(format!("endereço ausente na TLB: {address:#010x}"))
    }

    fn branch(&mut self, pc: u32, displacement: u16, taken: bool, likely: bool) {
        self.delay_slot = taken || !likely;
        if taken {
            self.next_pc = pc.wrapping_add(4).wrapping_add((displacement as i16 as u32) << 2);
        } else if likely {
            self.pc = self.next_pc;
            self.next_pc = self.next_pc.wrapping_add(4);
        }
    }

    fn mi_pending(&self) -> u32 {
        u32::from(self.rsp.interrupt)
            | (u32::from(self.serial.interrupt) << 1)
            | (u32::from(self.ai.interrupt) << 2)
            | (u32::from(self.vi_interrupt) << 3)
            | (u32::from(self.pi.interrupt) << 4)
            | (u32::from(self.rdp.interrupt) << 5)
    }

    fn tick(&mut self, frame_ticks: u32) -> bool {
        self.ai.tick(&self.ram);
        let previous = self.cop0[9];
        self.cop0[9] = previous.wrapping_add(COUNT_PER_TICK);
        if (1..=COUNT_PER_TICK).contains(&self.cop0[11].wrapping_sub(previous)) {
            self.cop0[13] |= 1 << 15;
        }

        let total_lines = (self.vi[6] & 0x3ff).max(2);
        self.vi_phase += total_lines;
        if self.vi_phase >= frame_ticks {
            self.vi_phase -= frame_ticks;
            self.vi_line += 1;
            if self.vi_line >= total_lines {
                self.vi_line %= total_lines;
            }
            self.vi_interrupt |= self.vi_line == self.vi[3] & 0x3ff;
        }

        self.cop0[13] = (self.cop0[13] & !(1 << 10))
            | (u32::from(self.mi_pending() & self.mi_mask != 0) << 10);
        let status = self.cop0[12];
        if !self.delay_slot && status & 7 == 1 && status & self.cop0[13] & 0xff00 != 0 {
            self.raise_exception(self.pc, false, 0, 0);
            return true;
        }
        false
    }

    fn raise_exception(&mut self, pc: u32, delay_slot: bool, code: u32, coprocessor: u32) {
        let status = self.cop0[12];
        let mut cause = (self.cop0[13] & !0x3000_007c) | (code << 2) | (coprocessor << 28);
        if status & 2 == 0 {
            self.cop0[14] = if delay_slot { pc.wrapping_sub(4) } else { pc };
            cause = (cause & !(1 << 31)) | (u32::from(delay_slot) << 31);
        }
        self.cop0[13] = cause;
        self.cop0[12] |= 2;
        self.pc = if status & (1 << 22) != 0 { 0xbfc0_0380 } else { 0x8000_0180 };
        self.next_pc = self.pc.wrapping_add(4);
        self.delay_slot = false;
    }

    fn read(&mut self, address: u32, width: usize) -> Result<u32, String> {
        let physical = self.translate(address, width, false)?;
        let offset = physical as usize;
        let bytes = if let Some(bytes) = self.ram.get(offset..offset + width) {
            Some(bytes)
        } else if (PIF_RAM..PIF_RAM + 64).contains(&physical) {
            let offset = (physical - PIF_RAM) as usize;
            self.serial.pif.get(offset..offset + width)
        } else if width == 4 && (SI_BASE..SI_BASE + 0x1c).contains(&physical) {
            return self.serial.read(physical - SI_BASE)
                .ok_or_else(|| format!("registrador de leitura SI não implementado: {address:#010x}"));
        } else if width == 4 && (PI_BASE..PI_BASE + 0x34).contains(&physical) {
            return self.pi.read(physical - PI_BASE)
                .ok_or_else(|| format!("registrador de leitura PI não implementado: {address:#010x}"));
        } else if let Some(index) = register_index(physical, width, rdp::REG_BASE, 8) {
            return Ok(self.rdp.read(index));
        } else if let Some(index) = register_index(physical, width, rsp::REG_BASE, 8) {
            return Ok(self.rsp.read_register(index));
        } else if width == 4 && physical == rsp::PC_ADDRESS {
            return Ok(self.rsp.pc());
        } else if (rsp::MEMORY_BASE..rsp::REG_BASE).contains(&physical) {
            return Ok(self.rsp.read_memory(physical, width));
        } else if let Some(index) = register_index(physical, width, MI_BASE, 4) {
            return Ok(match index {
                0 => self.mi_mode,
                1 => 0x0202_0102,
                2 => self.mi_pending(),
                _ => self.mi_mask,
            });
        } else if let Some(index) = register_index(physical, width, AI_BASE, 6) {
            return Ok(self.ai.read(index));
        } else if (0x0600_0000..0x0800_0000).contains(&physical) {
            return Ok(u32::MAX >> (32 - width * 8)); // No 64DD attached.
        } else if physical >= ROM_BASE {
            let offset = (physical - ROM_BASE) as usize;
            self.rom.get(offset..offset + width)
        } else if let Some(index) = vi_index(physical, width) {
            return Ok(if index == 4 { self.vi_line } else { self.vi[index] });
        } else {
            None
        };
        match bytes {
            Some([byte]) => Ok(u32::from(*byte)),
            Some([high, low]) => Ok(u32::from(u16::from_be_bytes([*high, *low]))),
            Some([a, b, c, d]) => Ok(u32::from_be_bytes([*a, *b, *c, *d])),
            _ => Err(format!("leitura em endereço não mapeado {address:#010x}")),
        }
    }

    fn write(&mut self, address: u32, width: usize, word: u32) -> Result<(), String> {
        let physical = self.translate(address, width, true)?;
        let offset = physical as usize;
        if let Some(bytes) = self.ram.get_mut(offset..offset + width) {
            bytes.copy_from_slice(&word.to_be_bytes()[4 - width..]);
            return Ok(());
        }
        if let Some(index) = vi_index(physical, width) {
            if index == 4 {
                self.vi_interrupt = false;
            } else {
                self.vi[index] = word;
            }
            return Ok(());
        }
        if let Some(index) = register_index(physical, width, rdp::REG_BASE, 8) {
            return self.rdp.write(index, word, &mut self.ram, self.rsp.dmem());
        }
        if let Some(index) = register_index(physical, width, rsp::REG_BASE, 8) {
            return self.rsp.write_register(index, word, &mut self.ram);
        }
        if width == 4 && physical == rsp::PC_ADDRESS {
            self.rsp.set_pc(word);
            return Ok(());
        }
        if (rsp::MEMORY_BASE..rsp::REG_BASE).contains(&physical) {
            self.rsp.write_memory(physical, width, word);
            return Ok(());
        }
        if let Some(index) = register_index(physical, width, MI_BASE, 4) {
            match index {
                0 => {
                    if word & (1 << 11) != 0 {
                        self.rdp.interrupt = false;
                    }
                    self.mi_mode = (self.mi_mode & !0x7f) | (word & 0x7f);
                    for (clear, set, mode) in [(7, 8, 7), (9, 10, 8), (12, 13, 9)] {
                        if word & (1 << clear) != 0 {
                            self.mi_mode &= !(1 << mode);
                        }
                        if word & (1 << set) != 0 {
                            self.mi_mode |= 1 << mode;
                        }
                    }
                }
                3 => {
                    for source in 0..6 {
                        if word & (1 << (source * 2)) != 0 {
                            self.mi_mask &= !(1 << source);
                        }
                        if word & (1 << (source * 2 + 1)) != 0 {
                            self.mi_mask |= 1 << source;
                        }
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        if let Some(index) = register_index(physical, width, AI_BASE, 6) {
            return self.ai.write(index, word, self.ram.len());
        }
        if width == 4 && (PI_BASE..PI_BASE + 0x34).contains(&physical) {
            return self.pi.write(physical - PI_BASE, word, &self.rom, &mut self.ram);
        }
        if width == 4 && (SI_BASE..SI_BASE + 0x1c).contains(&physical) {
            return self.serial.write(physical - SI_BASE, word, &mut self.ram);
        }
        if (PIF_RAM..PIF_RAM + 64).contains(&physical) {
            let offset = (physical - PIF_RAM) as usize;
            self.serial.pif[offset..offset + width].copy_from_slice(&word.to_be_bytes()[4 - width..]);
            return Ok(());
        }
        Err(format!("escrita em endereço não mapeado {address:#010x}"))
    }

    fn fetch_instruction(&mut self, address: u32) -> Result<u32, String> {
        if address & 3 == 0 && (0x8000_0000..0xc000_0000).contains(&address) {
            let offset = (address & 0x1fff_ffff) as usize;
            if let Some(bytes) = self.ram.get(offset..offset + 4) {
                return Ok(u32::from_be_bytes(bytes.try_into().unwrap()));
            }
        }
        self.read(address, 4)
    }

    fn step(&mut self) -> Result<(), String> {
        let pc = self.pc;
        let in_delay_slot = self.delay_slot;
        self.delay_slot = false;
        let word = self.fetch_instruction(pc)?;
        let op = word >> 26;
        if matches!(op, 0x11 | 0x31 | 0x35 | 0x39 | 0x3d)
            && self.cop0[12] & (1 << 29) == 0
        {
            self.raise_exception(pc, in_delay_slot, 11, 1);
            return Ok(());
        }
        self.pc = self.next_pc;
        self.next_pc = self.next_pc.wrapping_add(4);

        let rs = ((word >> 21) & 31) as usize;
        let rt = ((word >> 16) & 31) as usize;
        let rd = ((word >> 11) & 31) as usize;
        let shift = (word >> 6) & 31;
        let imm = word as u16;
        let signed = imm as i16 as i64 as u64;
        let lhs = self.registers[rs];
        let rhs = self.registers[rt];
        let address = lhs.wrapping_add(signed) as u32;

        let (destination, value) = match op {
            0 => match word & 63 {
                0x00 => (rd, sign_word((rhs as u32) << shift)),
                0x02 => (rd, sign_word((rhs as u32) >> shift)),
                0x03 => (rd, (rhs as i32 >> shift) as i64 as u64),
                0x04 => (rd, sign_word((rhs as u32) << (lhs & 31))),
                0x06 => (rd, sign_word((rhs as u32) >> (lhs & 31))),
                0x07 => (rd, (rhs as i32 >> (lhs & 31)) as i64 as u64),
                0x08 => {
                    self.delay_slot = true;
                    self.next_pc = lhs as u32;
                    return Ok(());
                }
                0x09 => {
                    self.delay_slot = true;
                    self.next_pc = lhs as u32;
                    (rd, sign_word(pc.wrapping_add(8)))
                }
                0x10 => (rd, self.hi),
                0x11 => {
                    self.hi = lhs;
                    return Ok(());
                }
                0x12 => (rd, self.lo),
                0x13 => {
                    self.lo = lhs;
                    return Ok(());
                }
                0x18 | 0x19 => {
                    let product = if word & 1 != 0 {
                        u64::from(lhs as u32) * u64::from(rhs as u32)
                    } else {
                        ((lhs as i32 as i64) * (rhs as i32 as i64)) as u64
                    };
                    self.lo = sign_word(product as u32);
                    self.hi = sign_word((product >> 32) as u32);
                    return Ok(());
                }
                0x1a | 0x1b => {
                    let (quotient, remainder) = if word & 1 != 0 {
                        let (dividend, divisor) = (lhs as u32, rhs as u32);
                        (dividend.checked_div(divisor).unwrap_or(u32::MAX),
                         dividend.checked_rem(divisor).unwrap_or(dividend))
                    } else {
                        let (dividend, divisor) = (lhs as i32, rhs as i32);
                        if divisor == 0 {
                            (if dividend < 0 { 1 } else { u32::MAX }, dividend as u32)
                        } else {
                            (dividend.wrapping_div(divisor) as u32, dividend.wrapping_rem(divisor) as u32)
                        }
                    };
                    self.lo = sign_word(quotient);
                    self.hi = sign_word(remainder);
                    return Ok(());
                }
                0x1c | 0x1d => {
                    let product = if word & 1 != 0 {
                        u128::from(lhs) * u128::from(rhs)
                    } else {
                        ((lhs as i64 as i128) * (rhs as i64 as i128)) as u128
                    };
                    self.lo = product as u64;
                    self.hi = (product >> 64) as u64;
                    return Ok(());
                }
                0x1e | 0x1f => {
                    (self.lo, self.hi) = if word & 1 != 0 {
                        (lhs.checked_div(rhs).unwrap_or(u64::MAX), lhs.checked_rem(rhs).unwrap_or(lhs))
                    } else {
                        let (dividend, divisor) = (lhs as i64, rhs as i64);
                        if divisor == 0 {
                            (if dividend < 0 { 1 } else { u64::MAX }, lhs)
                        } else {
                            (dividend.wrapping_div(divisor) as u64, dividend.wrapping_rem(divisor) as u64)
                        }
                    };
                    return Ok(());
                }
                0x20 => (rd, sign_word((lhs as i32).checked_add(rhs as i32)
                    .ok_or("overflow em ADD")? as u32)),
                0x21 => (rd, sign_word(lhs.wrapping_add(rhs) as u32)),
                0x22 => (rd, sign_word((lhs as i32).checked_sub(rhs as i32)
                    .ok_or("overflow em SUB")? as u32)),
                0x23 => (rd, sign_word(lhs.wrapping_sub(rhs) as u32)),
                0x24 => (rd, lhs & rhs),
                0x25 => (rd, lhs | rhs),
                0x26 => (rd, lhs ^ rhs),
                0x27 => (rd, !(lhs | rhs)),
                0x2a => (rd, u64::from((lhs as i64) < (rhs as i64))),
                0x2b => (rd, u64::from(lhs < rhs)),
                0x2c => (rd, (lhs as i64).checked_add(rhs as i64).ok_or("overflow em DADD")? as u64),
                0x2d => (rd, lhs.wrapping_add(rhs)),
                0x2e => (rd, (lhs as i64).checked_sub(rhs as i64).ok_or("overflow em DSUB")? as u64),
                0x2f => (rd, lhs.wrapping_sub(rhs)),
                0x38 => (rd, rhs << shift),
                0x3a => (rd, rhs >> shift),
                0x3b => (rd, (rhs as i64 >> shift) as u64),
                0x3c => (rd, rhs << (shift + 32)),
                0x3e => (rd, rhs >> (shift + 32)),
                0x3f => (rd, (rhs as i64 >> (shift + 32)) as u64),
                _ => return Err(format!("instrução VR4300 não implementada: {word:#010x}")),
            },
            0x01 if matches!(rt, 0..=3 | 16..=19) => {
                let negative = (lhs as i64) < 0;
                self.branch(pc, imm, negative == (rt & 1 == 0), rt & 2 != 0);
                (if rt & 16 != 0 { 31 } else { 0 }, sign_word(pc.wrapping_add(8)))
            }
            0x02 | 0x03 => {
                self.delay_slot = true;
                self.next_pc = (pc.wrapping_add(4) & 0xf000_0000) | ((word & 0x03ff_ffff) << 2);
                (if op == 0x03 { 31 } else { 0 }, sign_word(pc.wrapping_add(8)))
            }
            0x04..=0x07 | 0x14..=0x17 => {
                let taken = match op & 3 {
                    0 => lhs == rhs,
                    1 => lhs != rhs,
                    2 => lhs as i64 <= 0,
                    _ => lhs as i64 > 0,
                };
                self.branch(pc, imm, taken, op & 0x10 != 0);
                return Ok(());
            }
            0x08 => (rt, sign_word((lhs as i32).checked_add(imm as i16 as i32)
                .ok_or("overflow em ADDI")? as u32)),
            0x09 => (rt, sign_word(lhs.wrapping_add(signed) as u32)),
            0x0a => (rt, u64::from((lhs as i64) < (signed as i64))),
            0x0b => (rt, u64::from(lhs < signed)),
            0x0c => (rt, lhs & u64::from(imm)),
            0x0d => (rt, lhs | u64::from(imm)),
            0x0e => (rt, lhs ^ u64::from(imm)),
            0x0f => (rt, sign_word(u32::from(imm) << 16)),
            0x10 => match rs {
                0 => (rt, sign_word(self.cop0[rd])),
                4 => {
                    match rd {
                        0 => self.cop0[rd] = rhs as u32 & 31,
                        2 | 3 => self.cop0[rd] = rhs as u32 & 0x3fff_ffff,
                        5 => self.cop0[rd] = rhs as u32 & 0x01ff_e000,
                        10 => self.cop0[rd] = rhs as u32 & 0xffff_e0ff,
                        11 => {
                            self.cop0[11] = rhs as u32;
                            self.cop0[13] &= !(1 << 15);
                        }
                        9 | 12 | 14 | 18 | 19 | 30 => self.cop0[rd] = rhs as u32,
                        13 => self.cop0[rd] = (self.cop0[rd] & !0x300) | (rhs as u32 & 0x300),
                        15 => {} // Processor ID is read-only.
                        _ => return Err(format!("escrita em COP0 r{rd} não implementada")),
                    }
                    return Ok(());
                }
                16 if word & 63 == 8 => {
                    let high = self.cop0[10];
                    self.cop0[0] = self.tlb.iter()
                        .position(|entry| entry.matches(high, high))
                        .map_or(0x8000_0000, |index| index as u32);
                    return Ok(());
                }
                16 if word & 63 == 1 => {
                    let entry = self.tlb[(self.cop0[0] & 31) as usize];
                    self.cop0[5] = entry.mask;
                    self.cop0[10] = entry.high;
                    [self.cop0[2], self.cop0[3]] = entry.low;
                    return Ok(());
                }
                16 if word & 63 == 0x18 => {
                    let error_level = self.cop0[12] & 4 != 0;
                    self.pc = self.cop0[if error_level { 30 } else { 14 }];
                    self.next_pc = self.pc.wrapping_add(4);
                    self.cop0[12] &= if error_level { !4 } else { !2 };
                    return Ok(());
                }
                16 if word & 63 == 2 => {
                    self.tlb[(self.cop0[0] & 31) as usize] = TlbEntry {
                        mask: self.cop0[5],
                        high: self.cop0[10],
                        low: [self.cop0[2], self.cop0[3]],
                    };
                    return Ok(());
                }
                _ => return Err(format!("instrução COP0 não implementada: {word:#010x}")),
            },
            0x11 => match (rs, rd) {
                (0, _) => (rt, sign_word(self.read_fpu_word(rd))),
                (1, _) => (rt, self.fpr[self.fpu_double_index(rd)]),
                (4, _) => {
                    self.write_fpu_word(rd, rhs as u32);
                    return Ok(());
                }
                (5, _) => {
                    let index = self.fpu_double_index(rd);
                    self.fpr[index] = rhs;
                    return Ok(());
                }
                (2, 0) => (rt, 0x0000_0a00),
                (2, 31) => (rt, sign_word(self.fcr31)),
                (6, 31) => {
                    self.fcr31 = rhs as u32 & 0x0183_ffff;
                    return Ok(());
                }
                (8, _) if rt <= 3 => {
                    let condition = self.fcr31 & (1 << 23) != 0;
                    self.branch(pc, imm, condition == (rt & 1 != 0), rt & 2 != 0);
                    return Ok(());
                }
                (16 | 17 | 20 | 21, _) => {
                    return match self.fpu_operation(word, rs, rt, rd, shift as usize) {
                        Ok(()) => Ok(()),
                        Err(FpuFault::Exception) => {
                            self.raise_exception(pc, in_delay_slot, 15, 0);
                            Ok(())
                        }
                        Err(FpuFault::Unsupported) => {
                            Err(format!("instrução COP1 não implementada: {word:#010x}"))
                        }
                    };
                }
                _ => return Err(format!("instrução COP1 não implementada: {word:#010x}")),
            },
            0x19 => (rt, lhs.wrapping_add(signed)),
            0x20 => (rt, self.read(address, 1)? as i8 as i64 as u64),
            0x21 => (rt, self.read(address, 2)? as i16 as i64 as u64),
            0x22 | 0x26 => {
                let offset = address & 3;
                let memory = self.read(address & !3, 4)?;
                let merged = if op == 0x22 {
                    let shift = offset * 8;
                    (memory << shift) | (rhs as u32 & !(u32::MAX << shift))
                } else {
                    let shift = (3 - offset) * 8;
                    (memory >> shift) | (rhs as u32 & !(u32::MAX >> shift))
                };
                (rt, sign_word(merged))
            }
            0x23 => (rt, sign_word(self.read(address, 4)?)),
            0x24 => (rt, u64::from(self.read(address, 1)?)),
            0x25 => (rt, u64::from(self.read(address, 2)?)),
            0x27 => (rt, u64::from(self.read(address, 4)?)),
            0x28 => return self.write(address, 1, rhs as u32),
            0x29 => return self.write(address, 2, rhs as u32),
            0x2a | 0x2e => {
                let offset = self.translate(address, 1, true)? as usize;
                let first = offset & !3;
                let lane = offset & 3;
                let memory = self.ram.get_mut(first..first + 4)
                    .ok_or_else(|| format!("escrita parcial em endereço não mapeado {address:#010x}"))?;
                let bytes = (rhs as u32).to_be_bytes();
                if op == 0x2a {
                    memory[lane..].copy_from_slice(&bytes[..4 - lane]);
                } else {
                    memory[..=lane].copy_from_slice(&bytes[3 - lane..]);
                }
                return Ok(());
            }
            0x2b => return self.write(address, 4, rhs as u32),
            0x2f => return Ok(()), // The interpreter accesses memory directly.
            0x31 => {
                let word = self.read(address, 4)?;
                self.write_fpu_word(rt, word);
                return Ok(());
            }
            0x35 => {
                let value = self.read_doubleword(address)?;
                let index = self.fpu_double_index(rt);
                self.fpr[index] = value;
                return Ok(());
            }
            0x37 => (rt, self.read_doubleword(address)?),
            0x39 => return self.write(address, 4, self.read_fpu_word(rt)),
            0x3d => return self.write_doubleword(address, self.fpr[self.fpu_double_index(rt)]),
            0x3f => return self.write_doubleword(address, rhs),
            _ => return Err(format!("instrução VR4300 não implementada: {word:#010x}")),
        };
        if destination != 0 {
            self.registers[destination] = value;
        }
        Ok(())
    }

    fn update_controller(&mut self) {
        let pad = self.joypad;
        let buttons = [
            (15, pad.a), (14, pad.b), (13, pad.x), (12, pad.start),
            (11, pad.up), (10, pad.down), (9, pad.left), (8, pad.right),
            (5, pad.l), (4, pad.r),
            (3, self.c_buttons[0]), (2, self.c_buttons[1]),
            (1, self.c_buttons[2]), (0, self.c_buttons[3]),
        ].into_iter().fold(0, |word, (bit, pressed)| word | (u16::from(pressed) << bit));
        let stick = if self.analog == [0; 2] {
            [
                (i8::from(pad.right) - i8::from(pad.left)) * 80,
                (i8::from(pad.up) - i8::from(pad.down)) * 80,
            ]
        } else {
            self.analog
        };
        self.serial.set_controller(buttons, stick);
    }

    fn read_doubleword(&mut self, address: u32) -> Result<u64, String> {
        self.translate(address, 8, false)?;
        let high = u64::from(self.read(address, 4)?);
        let low = u64::from(self.read(address + 4, 4)?);
        Ok((high << 32) | low)
    }

    fn write_doubleword(&mut self, address: u32, value: u64) -> Result<(), String> {
        let offset = self.translate(address, 8, true)? as usize;
        let bytes = self.ram.get_mut(offset..offset + 8)
            .ok_or_else(|| format!("escrita de 64 bits em endereço não mapeado {address:#010x}"))?;
        bytes.copy_from_slice(&value.to_be_bytes());
        Ok(())
    }

    fn fpu_operation(
        &mut self,
        word: u32,
        format: usize,
        ft: usize,
        fs: usize,
        fd: usize,
    ) -> Result<(), FpuFault> {
        let function = word & 63;
        self.fcr31 &= !(0x3f << 12);
        match (format, function) {
            (16, 0..=7) => {
                let lhs = f32::from_bits(self.read_fpu_word(fs));
                let rhs = f32::from_bits(self.read_fpu_word(ft));
                let result = match function {
                    0 => lhs + rhs,
                    1 => lhs - rhs,
                    2 => lhs * rhs,
                    3 => lhs / rhs,
                    4 => lhs.sqrt(),
                    5 => lhs.abs(),
                    6 => lhs,
                    _ => -lhs,
                };
                self.write_fpu_word(fd, result.to_bits());
            }
            (17, 0..=7) => {
                let lhs = f64::from_bits(self.fpr[self.fpu_double_index(fs)]);
                let rhs = f64::from_bits(self.fpr[self.fpu_double_index(ft)]);
                let result = match function {
                    0 => lhs + rhs,
                    1 => lhs - rhs,
                    2 => lhs * rhs,
                    3 => lhs / rhs,
                    4 => lhs.sqrt(),
                    5 => lhs.abs(),
                    6 => lhs,
                    _ => -lhs,
                };
                let index = self.fpu_double_index(fd);
                self.fpr[index] = result.to_bits();
            }
            (16 | 17, 0x30..=0x3f) => {
                let (lhs, rhs) = if format == 16 {
                    (
                        f64::from(f32::from_bits(self.read_fpu_word(fs))),
                        f64::from(f32::from_bits(self.read_fpu_word(ft))),
                    )
                } else {
                    (
                        f64::from_bits(self.fpr[self.fpu_double_index(fs)]),
                        f64::from_bits(self.fpr[self.fpu_double_index(ft)]),
                    )
                };
                let condition = match lhs.partial_cmp(&rhs) {
                    None => function & 1 != 0,
                    Some(std::cmp::Ordering::Equal) => function & 2 != 0,
                    Some(std::cmp::Ordering::Less) => function & 4 != 0,
                    _ => false,
                };
                self.fcr31 = (self.fcr31 & !(1 << 23)) | (u32::from(condition) << 23);
            }
            (16 | 17, 0x08..=0x0f | 0x24 | 0x25) => {
                let value = if format == 16 {
                    f64::from(f32::from_bits(self.read_fpu_word(fs)))
                } else {
                    f64::from_bits(self.fpr[self.fpu_double_index(fs)])
                };
                let mode = if function >= 0x24 { self.fcr31 & 3 } else { function & 3 };
                let rounded = match mode {
                    0 => value.round_ties_even(),
                    1 => value.trunc(),
                    2 => value.ceil(),
                    _ => value.floor(),
                };
                if matches!(function, 0x08..=0x0b | 0x25) {
                    let limit = 2_f64.powi(63);
                    let value = if (-limit..limit).contains(&rounded) {
                        rounded as i64
                    } else {
                        self.signal_invalid_fpu_operation()?;
                        i64::MAX
                    };
                    let index = self.fpu_double_index(fd);
                    self.fpr[index] = value as u64;
                } else {
                    let value = if (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&rounded) {
                        rounded as i32
                    } else {
                        self.signal_invalid_fpu_operation()?;
                        i32::MAX
                    };
                    self.write_fpu_word(fd, value as u32);
                }
            }
            (17, 0x20) => {
                let value = f64::from_bits(self.fpr[self.fpu_double_index(fs)]) as f32;
                self.write_fpu_word(fd, value.to_bits());
            }
            (20, 0x20) => {
                let value = self.read_fpu_word(fs) as i32 as f32;
                self.write_fpu_word(fd, value.to_bits());
            }
            (21, 0x20) => {
                let value = self.fpr[self.fpu_double_index(fs)] as i64 as f32;
                self.write_fpu_word(fd, value.to_bits());
            }
            (16 | 20 | 21, 0x21) => {
                let value = match format {
                    16 => f64::from(f32::from_bits(self.read_fpu_word(fs))),
                    20 => f64::from(self.read_fpu_word(fs) as i32),
                    _ => self.fpr[self.fpu_double_index(fs)] as i64 as f64,
                };
                let index = self.fpu_double_index(fd);
                self.fpr[index] = value.to_bits();
            }
            _ => return Err(FpuFault::Unsupported),
        }
        Ok(())
    }

    fn signal_invalid_fpu_operation(&mut self) -> Result<(), FpuFault> {
        self.fcr31 |= 1 << 16;
        if self.fcr31 & (1 << 11) != 0 {
            return Err(FpuFault::Exception);
        }
        self.fcr31 |= 1 << 6;
        Ok(())
    }

    fn fpu_double_index(&self, index: usize) -> usize {
        if self.cop0[12] & (1 << 26) != 0 { index } else { index & !1 }
    }

    fn read_fpu_word(&self, index: usize) -> u32 {
        let storage = self.fpu_double_index(index);
        (self.fpr[storage] >> ((index - storage) * 32)) as u32
    }

    fn write_fpu_word(&mut self, index: usize, word: u32) {
        let storage = self.fpu_double_index(index);
        let shift = (index - storage) * 32;
        self.fpr[storage] = (self.fpr[storage] & !(u64::from(u32::MAX) << shift))
            | (u64::from(word) << shift);
    }

    fn is_idle_loop(&self) -> bool {
        if self.delay_slot || self.next_pc != self.pc.wrapping_add(4)
            || self.pc & 3 != 0 || !(0x8000_0000..0xc000_0000).contains(&self.pc)
        {
            return false;
        }
        let offset = (self.pc & 0x1fff_ffff) as usize;
        // MIPS "b ." followed by a NOP in the delay slot.
        self.ram.get(offset..offset + 8) == Some(&[0x10, 0, 0xff, 0xff, 0, 0, 0, 0])
    }

    fn emulate_frame(&mut self) -> Result<(), String> {
        let frame_ticks = (CPU_TICKS_PER_SECOND / self.television.refresh_hz()) as u32;
        let mut remaining = frame_ticks;
        while remaining != 0 {
            if remaining % 32 == 0 && self.rsp.halted() && self.is_idle_loop() {
                // Preserve both clock ticks and the interrupt boundary of each
                // branch pair. A halted RSP cannot overwrite the loop.
                while remaining >= 2 {
                    if self.tick(frame_ticks) {
                        let pc = self.pc;
                        self.step().map_err(|error| format!("N64 PC={pc:#010x} | {error}"))?;
                        remaining -= 1;
                        break;
                    }
                    self.delay_slot = true;
                    self.tick(frame_ticks);
                    self.delay_slot = false;
                    remaining -= 2;
                }
                continue;
            }
            if !self.rsp.halted() {
                self.rsp.run(RSP_CYCLES_PER_TICK, &mut self.ram, &mut self.rdp)?;
            }
            self.tick(frame_ticks);
            let pc = self.pc;
            self.step().map_err(|error| format!("N64 PC={pc:#010x} | {error}"))?;
            remaining -= 1;
        }
        Ok(())
    }

    fn render(&mut self) {
        let bytes_per_pixel = match self.vi[0] & 3 {
            2 => 2,
            3 => 4,
            _ => 0,
        };
        let origin = (self.vi[1] & 0x00ff_ffff) as usize;
        let stride = (self.vi[2] & 0xfff) as usize;
        let vertical_start = ((self.vi[10] >> 16) & 0x3ff) as usize;
        let vertical_end = (self.vi[10] & 0x3ff) as usize;
        // VI_V_START describes the active interval in half-lines. Leave the
        // remaining output rows blank instead of reading past that interval.
        let (active_rows, y_scale, y_offset) = if self.vi[10] != 0 && self.vi[0] & (1 << 6) == 0 {
            (
                vertical_end.saturating_sub(vertical_start) / 2,
                (self.vi[13] & 0xfff) as usize,
                ((self.vi[13] >> 16) & 0xfff) as usize,
            )
        } else {
            // Keep direct framebuffer output for unconfigured and interlaced modes.
            (HEIGHT, 1024, 0)
        };
        let expand_5 = |value: u16| {
            let value = (value & 31) as u8;
            (value << 3) | (value >> 2)
        };
        let row_bytes = WIDTH * RGBA_BYTES_PER_PIXEL;
        for (y, row) in self.framebuffer.chunks_exact_mut(row_bytes).enumerate() {
            let source = if y < active_rows {
                let source_y = (y_offset + y * y_scale) >> 10;
                let start = origin + source_y * stride * bytes_per_pixel;
                self.ram.get(start..).unwrap_or_default()
            } else {
                &[]
            };
            let mut pixels = row.chunks_exact_mut(RGBA_BYTES_PER_PIXEL);
            match bytes_per_pixel {
                2 => {
                    for input in source.chunks_exact(2).take(stride).take(WIDTH) {
                        let color = u16::from_be_bytes([input[0], input[1]]);
                        let rgba = [expand_5(color >> 11), expand_5(color >> 6), expand_5(color >> 1), 255];
                        pixels.next().unwrap().copy_from_slice(&rgba);
                    }
                }
                4 => {
                    for input in source.chunks_exact(4).take(stride).take(WIDTH) {
                        pixels.next().unwrap().copy_from_slice(&[input[0], input[1], input[2], 255]);
                    }
                }
                _ => {}
            }
            for pixel in pixels {
                pixel.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }
}

impl EmulatorCore for N64 {
    fn video_spec(&self) -> VideoSpec {
        VideoSpec { width: WIDTH as u32, height: HEIGHT as u32 }
    }

    fn frame_duration_secs(&self) -> f64 {
        1.0 / self.television.refresh_hz() as f64
    }

    fn load_rom(&mut self, rom: &[u8]) -> Result<(), String> {
        if rom.len() < BOOT_OFFSET + 4 || !rom.starts_with(&[0x80, 0x37, 0x12, 0x40]) {
            return Err("N64: esperada uma ROM de teste .z64 em ordem big-endian.".into());
        }
        let entry = boot_entry(rom);
        let destination = entry & 0x1fff_ffff;
        let length = (rom.len() - BOOT_OFFSET).min(BOOT_WINDOW);
        if entry & 3 != 0 || !(0x8000_0000..0xc000_0000).contains(&entry)
            || destination as usize + length > self.ram.len()
        {
            return Err(format!("N64: entrada fora da RDRAM: {entry:#010x}"));
        }
        self.television = Television::for_rom(rom);
        self.pi.clear_sram();
        self.rom.clear();
        self.rom.extend_from_slice(rom);
        self.reset();
        Ok(())
    }

    fn reset(&mut self) {
        self.ram.fill(0);
        self.registers = [0; 32];
        self.cop0 = [0; 32];
        self.tlb = [TlbEntry::default(); 32];
        self.fcr31 = 0;
        self.fpr = [0; 32];
        self.hi = 0;
        self.lo = 0;
        self.cop0[12] = 0x3400_0000;
        self.cop0[15] = 0x0000_0b00;
        self.vi = [0; 14];
        self.vi_line = 0;
        self.vi_phase = 0;
        self.vi_interrupt = false;
        self.mi_mode = 0;
        self.mi_mask = 0;
        self.delay_slot = false;
        self.ai = AudioInterface::new(self.television.dac_clock());
        self.serial = Serial::default();
        self.rsp = Rsp::default();
        self.rdp = Rdp::default();
        self.pi.reset(&self.rom);
        self.error = None;
        if !self.rom.is_empty() {
            // Direct boot for bare-metal test ROMs.
            self.pc = boot_entry(&self.rom);
            self.next_pc = self.pc.wrapping_add(4);
            let destination = (self.pc & 0x1fff_ffff) as usize;
            let length = (self.rom.len() - BOOT_OFFSET).min(BOOT_WINDOW);
            self.ram[0x300..0x304].copy_from_slice(&(self.television as u32).to_be_bytes());
            self.ram[destination..destination + length]
                .copy_from_slice(&self.rom[BOOT_OFFSET..BOOT_OFFSET + length]);
            self.ram[0x318..0x31c].copy_from_slice(&(RDRAM_SIZE as u32).to_be_bytes());
        }
        self.render();
    }

    fn step_frame(&mut self) {
        if self.rom.is_empty() || self.error.is_some() {
            return;
        }
        self.error = self.emulate_frame().err();
        self.render();
    }

    fn framebuffer_rgba(&self) -> &[u8] {
        &self.framebuffer
    }

    fn set_joypad(&mut self, state: JoypadState) {
        self.joypad = state;
        self.update_controller();
    }

    fn set_analog_stick(&mut self, x: f32, y: f32) {
        let scale = |axis: f32| if axis.abs() < 0.15 { 0 } else { (axis.clamp(-1.0, 1.0) * 80.0) as i8 };
        self.analog = [scale(x), scale(y)];
        self.update_controller();
    }

    fn set_auxiliary_directions(&mut self, directions: [bool; 4]) {
        self.c_buttons = directions;
        self.update_controller();
    }

    fn take_audio_samples(&mut self) -> Vec<f32> {
        self.ai.take_samples()
    }

    fn runtime_error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

fn boot_entry(rom: &[u8]) -> u32 {
    u32::from_be_bytes(rom[8..12].try_into().unwrap())
}

fn sign_word(word: u32) -> u64 {
    word as i32 as i64 as u64
}

fn vi_index(address: u32, width: usize) -> Option<usize> {
    register_index(address, width, VI_BASE, 14)
}

fn register_index(address: u32, width: usize, base: u32, count: usize) -> Option<usize> {
    (width == 4 && (base..base + count as u32 * 4).contains(&address))
        .then(|| ((address - base) / 4) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progressive_scanout_blanks_rows_after_the_active_interval() {
        let mut core = N64::default();
        core.vi[0] = 2; // RGBA5551
        core.vi[2] = WIDTH as u32;
        core.vi[10] = (37 << 16) | 511;
        core.vi[13] = 1024;
        let row_bytes = WIDTH * 2;
        let active_rows = 237;
        core.ram[(active_rows - 1) * row_bytes..active_rows * row_bytes].fill(0xff);

        for outside in [0x55, 0xaa] {
            core.ram[active_rows * row_bytes..HEIGHT * row_bytes].fill(outside);
            core.render();
            let active_end = active_rows * WIDTH * RGBA_BYTES_PER_PIXEL;
            assert_eq!(&core.framebuffer[active_end - 4..active_end], &[255; 4]);
            assert!(core.framebuffer[active_end..].chunks_exact(4).all(|pixel| pixel == [0, 0, 0, 255]));
        }
    }

    #[test]
    fn direct_boot_sets_the_television_and_produces_a_frame_of_audio() {
        let mut core = N64::default();
        let mut rom = vec![0; BOOT_OFFSET + 8];
        rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
        rom[8..12].copy_from_slice(&0x8000_0400_u32.to_be_bytes());
        rom[BOOT_OFFSET..BOOT_OFFSET + 4].copy_from_slice(&0x1000_ffff_u32.to_be_bytes());
        rom[0x3e] = b'P';
        core.load_rom(&rom).unwrap();
        assert_eq!(core.frame_duration_secs(), 1.0 / 50.0);
        assert_eq!(core.read(0x8000_0300, 4).unwrap(), Television::Pal as u32);
        core.step_frame();
        assert!(core.runtime_error().is_none());
        assert_eq!(core.take_audio_samples(), vec![0.0; 2 * 882]);

        rom[0x10..0x18].copy_from_slice(&[0x09, 0x46, 0x5a, 0xc3, 0xf8, 0xcb, 0x50, 0x1b]);
        core.load_rom(&rom).unwrap();
        core.reset();
        assert_eq!(core.frame_duration_secs(), FRAME_DURATION_SECS);
        assert_eq!(core.read(0x8000_0300, 4).unwrap(), Television::Ntsc as u32);
        core.step_frame();
        assert!(core.runtime_error().is_none());
        assert_eq!(core.take_audio_samples(), vec![0.0; 2 * 735]);
    }

    #[test]
    fn idle_loop_preserves_timer_interrupt_and_delay_slot() {
        let mut core = N64::default();
        core.pc = 0x8000_0400;
        core.next_pc = 0x8000_0404;
        core.cop0[12] = (1 << 15) | 1;
        core.cop0[11] = 2 * COUNT_PER_TICK;
        core.write(0x8000_0400, 4, 0x1000_ffff).unwrap();
        core.write(0x8000_0180, 4, 0x2402_0007).unwrap();

        core.emulate_frame().unwrap();

        assert_eq!(core.cop0[14], 0x8000_0400);
        assert_eq!(core.cop0[13] >> 31, 0);
        assert_eq!(core.registers[2], 7);
        assert_eq!(core.cop0[9], (CPU_TICKS_PER_SECOND / 60) as u32 * COUNT_PER_TICK);
    }

    #[test]
    fn cop1_unusable_in_a_delay_slot_saves_the_branch_pc() {
        let mut core = N64::default();
        core.pc = 0x8000_0400;
        core.next_pc = 0x8000_0404;
        core.write(0x8000_0400, 4, 0x1000_0002).unwrap(); // beq zero, zero
        core.write(0x8000_0404, 4, 0x4480_0000).unwrap(); // mtc1 zero, f0
        core.step().unwrap();
        core.step().unwrap();
        assert_eq!(core.pc, 0x8000_0180);
        assert_eq!(core.cop0[14], 0x8000_0400);
        assert_eq!(core.cop0[13], 0x9000_002c);
        assert_eq!(core.cop0[12] & 2, 2);
    }

    #[test]
    fn untaken_branch_likely_annuls_its_delay_slot() {
        let mut core = N64::default();
        core.pc = 0x8000_0400;
        core.next_pc = 0x8000_0404;
        core.registers[1] = 1;
        core.write(0x8000_0400, 4, 0x5020_0002).unwrap(); // beql at, zero
        core.write(0x8000_0404, 4, 0xffff_ffff).unwrap(); // must be skipped
        core.write(0x8000_0408, 4, 0x2402_0007).unwrap(); // addiu v0, zero, 7
        core.step().unwrap();
        core.step().unwrap();
        assert_eq!(core.registers[2], 7);
    }
}
