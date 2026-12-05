use crate::rdp::Rdp;

pub const MEMORY_BASE: u32 = 0x0400_0000;
pub const REG_BASE: u32 = 0x0404_0000;
pub const PC_ADDRESS: u32 = 0x0408_0000;

const BANK_SIZE: usize = 4096;
const HALT: u32 = 1;
const BROKE: u32 = 2;
const SINGLE_STEP: u32 = 1 << 5;
const INTERRUPT_ON_BREAK: u32 = 1 << 6;

pub struct Rsp {
    memory: [u8; BANK_SIZE * 2],
    registers: [u32; 32],
    vectors: [[u16; 8]; 32],
    accumulators: [i64; 8],
    vector_flags: [u16; 3],
    division_high: Option<u16>,
    division_result: u32,
    status: u32,
    semaphore: bool,
    pc: u32,
    next_pc: u32,
    dma_memory: u32,
    dma_dram: u32,
    dma_length: u32,
    pub interrupt: bool,
}

impl Default for Rsp {
    fn default() -> Self {
        Self {
            memory: [0; BANK_SIZE * 2],
            registers: [0; 32],
            vectors: [[0; 8]; 32],
            accumulators: [0; 8],
            vector_flags: [0; 3],
            division_high: None,
            division_result: 0,
            status: HALT,
            semaphore: false,
            pc: 0,
            next_pc: 4,
            dma_memory: 0,
            dma_dram: 0,
            dma_length: 0,
            interrupt: false,
        }
    }
}

impl Rsp {
    pub fn read_memory(&self, address: u32, width: usize) -> u32 {
        let offset = address as usize & (self.memory.len() - 1);
        self.memory[offset..offset + width].iter()
            .fold(0, |word, &byte| (word << 8) | u32::from(byte))
    }

    pub fn write_memory(&mut self, address: u32, width: usize, word: u32) {
        let offset = address as usize & (self.memory.len() - 1);
        self.memory[offset..offset + width].copy_from_slice(&word.to_be_bytes()[4 - width..]);
    }

    pub fn read_register(&mut self, index: usize) -> u32 {
        match index {
            0 => self.dma_memory,
            1 => self.dma_dram,
            2 | 3 => self.dma_length,
            4 => self.status,
            5 | 6 => 0,
            7 => u32::from(std::mem::replace(&mut self.semaphore, true)),
            _ => unreachable!(),
        }
    }

    pub fn write_register(&mut self, index: usize, word: u32, ram: &mut [u8]) -> Result<(), String> {
        match index {
            0 => self.dma_memory = word & 0x1ff8,
            1 => self.dma_dram = word & 0x00ff_fff8,
            2 | 3 => self.transfer(word, index == 2, ram)?,
            4 => self.write_status(word),
            5 | 6 => {}
            7 => self.semaphore = false,
            _ => unreachable!(),
        }
        Ok(())
    }

    pub fn dmem(&self) -> &[u8] {
        &self.memory[..BANK_SIZE]
    }

    pub fn pc(&self) -> u32 {
        self.pc
    }

    pub fn set_pc(&mut self, word: u32) {
        self.pc = word & 0xffc;
        self.next_pc = (self.pc + 4) & 0xffc;
    }

    fn write_status(&mut self, word: u32) {
        if word & 4 != 0 {
            self.status &= !BROKE;
        }
        match (word >> 3) & 3 {
            1 => self.interrupt = false,
            2 => self.interrupt = true,
            _ => {}
        }
        for (command, flag) in [(0, 0), (5, 5), (7, 6)]
            .into_iter().chain((0..8).map(|signal| (9 + signal * 2, 7 + signal)))
        {
            match (word >> command) & 3 {
                1 => self.status &= !(1 << flag),
                2 => self.status |= 1 << flag,
                _ => {}
            }
        }
    }

    fn transfer(&mut self, word: u32, to_rsp: bool, ram: &mut [u8]) -> Result<(), String> {
        let length = ((word as usize & 0xff8) + 8).min(BANK_SIZE);
        let rows = ((word >> 12) & 0xff) as usize + 1;
        let skip = ((word >> 20) & 0xff8) as usize;
        let bank = self.dma_memory as usize & BANK_SIZE;
        let dram = self.dma_dram as usize;
        if dram + (rows - 1) * (length + skip) + length > ram.len() {
            return Err(format!("DMA do RSP fora da RDRAM: {dram:#08x}"));
        }
        let mut offset = self.dma_memory as usize & (BANK_SIZE - 1);
        for row in 0..rows {
            let start = dram + row * (length + skip);
            let first_length = length.min(BANK_SIZE - offset);
            let (dram_first, dram_wrapped) = ram[start..start + length].split_at_mut(first_length);
            let sp_first = bank + offset..bank + offset + first_length;
            let sp_wrapped = bank..bank + dram_wrapped.len();
            if to_rsp {
                self.memory[sp_first].copy_from_slice(dram_first);
                self.memory[sp_wrapped].copy_from_slice(dram_wrapped);
            } else {
                dram_first.copy_from_slice(&self.memory[sp_first]);
                dram_wrapped.copy_from_slice(&self.memory[sp_wrapped]);
            }
            offset = (offset + length) & (BANK_SIZE - 1);
        }
        self.dma_memory = (bank | offset) as u32;
        self.dma_dram = (dram + rows * (length + skip)) as u32 & 0x00ff_fff8;
        self.dma_length = (word & 0xfff0_0000) | 0xff8;
        Ok(())
    }

    pub fn halted(&self) -> bool {
        self.status & HALT != 0
    }

    pub fn run(&mut self, cycles: usize, ram: &mut [u8], rdp: &mut Rdp) -> Result<(), String> {
        for _ in 0..cycles {
            if self.halted() {
                break;
            }
            self.step(ram, rdp)?;
        }
        Ok(())
    }

    fn step(&mut self, ram: &mut [u8], rdp: &mut Rdp) -> Result<(), String> {
        let pc = self.pc;
        let offset = BANK_SIZE + pc as usize;
        let word = u32::from_be_bytes(self.memory[offset..offset + 4].try_into().unwrap());
        self.pc = self.next_pc;
        self.next_pc = (self.next_pc + 4) & 0xffc;
        let result = self.execute(word, ram, rdp);
        if self.status & SINGLE_STEP != 0 {
            self.status |= HALT;
        }
        result.map_err(|error| format!("RSP PC={pc:#05x} | {error}"))
    }

    fn execute(&mut self, word: u32, ram: &mut [u8], rdp: &mut Rdp) -> Result<(), String> {
        let rs = ((word >> 21) & 31) as usize;
        let rt = ((word >> 16) & 31) as usize;
        let rd = ((word >> 11) & 31) as usize;
        let shift = (word >> 6) & 31;
        let immediate = word as u16;
        let lhs = self.registers[rs];
        let rhs = self.registers[rt];
        let signed = immediate as i16 as u32;
        let address = lhs.wrapping_add(signed);
        let unsupported = || format!("instrução não implementada: {word:#010x}");
        let (destination, value) = match word >> 26 {
            0 => {
                let value = match word & 63 {
                    0 => rhs << shift,
                    2 => rhs >> shift,
                    3 => (rhs as i32 >> shift) as u32,
                    4 => rhs << (lhs & 31),
                    6 => rhs >> (lhs & 31),
                    7 => (rhs as i32 >> (lhs & 31)) as u32,
                    8 | 9 => {
                        let link = (self.next_pc + 0x1000) & 0x1ffc;
                        self.next_pc = lhs & 0xffc;
                        if word & 1 != 0 && rd != 0 {
                            self.registers[rd] = link;
                        }
                        return Ok(());
                    }
                    0x0d => {
                        self.status |= HALT | BROKE;
                        self.interrupt |= self.status & INTERRUPT_ON_BREAK != 0;
                        return Ok(());
                    }
                    0x20 | 0x21 => lhs.wrapping_add(rhs),
                    0x22 | 0x23 => lhs.wrapping_sub(rhs),
                    0x24 => lhs & rhs,
                    0x25 => lhs | rhs,
                    0x26 => lhs ^ rhs,
                    0x27 => !(lhs | rhs),
                    0x2a => u32::from((lhs as i32) < (rhs as i32)),
                    0x2b => u32::from(lhs < rhs),
                    _ => return Err(unsupported()),
                };
                (rd, value)
            }
            2 | 3 => {
                let link = (self.next_pc + 0x1000) & 0x1ffc;
                self.next_pc = (word << 2) & 0xffc;
                (if word >> 26 == 3 { 31 } else { 0 }, link)
            }
            1 | 4..=7 => {
                let taken = match word >> 26 {
                    1 if matches!(rt, 0 | 1 | 16 | 17) => {
                        if rt & 16 != 0 {
                            self.registers[31] = self.next_pc | 0x1000;
                        }
                        ((lhs as i32) < 0) == (rt & 1 == 0)
                    }
                    4 => lhs == rhs,
                    5 => lhs != rhs,
                    6 => lhs as i32 <= 0,
                    7 => lhs as i32 > 0,
                    _ => return Err(unsupported()),
                };
                if taken {
                    self.next_pc = self.pc.wrapping_add(signed << 2) & 0xffc;
                }
                return Ok(());
            }
            8 | 9 => (rt, address),
            0x0a => (rt, u32::from((lhs as i32) < (signed as i32))),
            0x0b => (rt, u32::from(lhs < signed)),
            0x0c => (rt, lhs & u32::from(immediate)),
            0x0d => (rt, lhs | u32::from(immediate)),
            0x0e => (rt, lhs ^ u32::from(immediate)),
            0x0f => (rt, u32::from(immediate) << 16),
            0x10 if rd < 8 && rs == 0 => (rt, self.read_register(rd)),
            0x10 if rd < 8 && rs == 4 => return self.write_register(rd, rhs, ram),
            0x10 if rd < 16 && rs == 0 => (rt, rdp.read(rd - 8)),
            0x10 if rd < 16 && rs == 4 => return rdp.write(rd - 8, rhs, ram, self.dmem()),
            0x12 if rs >= 16 => return self.vector(word),
            0x12 if rs == 0 => {
                let element = ((word >> 7) & 15) as usize;
                let high = self.vector_byte(rd, element);
                let low = self.vector_byte(rd, (element + 1) & 15);
                (rt, i16::from_be_bytes([high, low]) as i32 as u32)
            }
            0x12 if rs == 2 => (rt, self.vector_flags[(rd & 3).min(2)] as i16 as i32 as u32),
            0x12 if rs == 6 => {
                let index = (rd & 3).min(2);
                self.vector_flags[index] = if index == 2 { rhs as u8 as u16 } else { rhs as u16 };
                return Ok(());
            }
            0x12 if rs == 4 => {
                let element = ((word >> 7) & 15) as usize;
                let [high, low] = (rhs as u16).to_be_bytes();
                self.set_vector_byte(rd, element, high);
                if element < 15 {
                    self.set_vector_byte(rd, element + 1, low);
                }
                return Ok(());
            }
            0x32 | 0x3a => return self.vector_memory(word, lhs),
            0x20 => (rt, self.load(address, 1) as i8 as i32 as u32),
            0x21 => (rt, self.load(address, 2) as i16 as i32 as u32),
            0x23 => (rt, self.load(address, 4)),
            0x24 => (rt, self.load(address, 1)),
            0x25 => (rt, self.load(address, 2)),
            0x28 | 0x29 | 0x2b => {
                let width = ((word >> 26) - 0x27) as usize;
                for (offset, &byte) in rhs.to_be_bytes()[4 - width..].iter().enumerate() {
                    self.memory[(address as usize + offset) & (BANK_SIZE - 1)] = byte;
                }
                return Ok(());
            }
            _ => return Err(unsupported()),
        };
        if destination != 0 {
            self.registers[destination] = value;
        }
        Ok(())
    }

    fn vector(&mut self, word: u32) -> Result<(), String> {
        const LANES: [[usize; 8]; 16] = [
            [0, 1, 2, 3, 4, 5, 6, 7], [0, 1, 2, 3, 4, 5, 6, 7],
            [0, 0, 2, 2, 4, 4, 6, 6], [1, 1, 3, 3, 5, 5, 7, 7],
            [0, 0, 0, 0, 4, 4, 4, 4], [1, 1, 1, 1, 5, 5, 5, 5],
            [2, 2, 2, 2, 6, 6, 6, 6], [3, 3, 3, 3, 7, 7, 7, 7],
            [0; 8], [1; 8], [2; 8], [3; 8], [4; 8], [5; 8], [6; 8], [7; 8],
        ];
        let element = ((word >> 21) & 15) as usize;
        let vt = ((word >> 16) & 31) as usize;
        let vs = ((word >> 11) & 31) as usize;
        let vd = ((word >> 6) & 31) as usize;
        let function = word & 63;
        if function == 0x37 {
            return Ok(());
        }
        let lhs = self.vectors[vs];
        let rhs = self.vectors[vt];
        if (0x30..=0x36).contains(&function) {
            let lane = vs & 7;
            let input = rhs[element & 7];
            let output = match function {
                0x32 | 0x36 => {
                    self.division_high = Some(input);
                    (self.division_result >> 16) as u16
                }
                0x33 => rhs[LANES[element][lane]],
                _ => {
                    let high = self.division_high.take();
                    let input = match high {
                        Some(high) if function & 1 != 0 => {
                            ((u32::from(high) << 16) | u32::from(input)) as i32
                        }
                        _ => i32::from(input as i16),
                    };
                    self.division_result = reciprocal(input, function >= 0x34);
                    self.division_result as u16
                }
            };
            self.vectors[vd][lane] = output;
            for (lane, accumulator) in self.accumulators.iter_mut().enumerate() {
                *accumulator = (*accumulator & !0xffff) | i64::from(rhs[LANES[element][lane]]);
            }
            return Ok(());
        }
        let lanes = LANES[element];
        type Multiply = fn(&mut [i64; 8], [u16; 8], [u16; 8]) -> [u16; 8];
        let multiply: Option<Multiply> = match function {
            0x00 => Some(Self::multiply::<0x00>),
            0x01 => Some(Self::multiply::<0x01>),
            0x04 => Some(Self::multiply::<0x04>),
            0x05 => Some(Self::multiply::<0x05>),
            0x06 => Some(Self::multiply::<0x06>),
            0x07 => Some(Self::multiply::<0x07>),
            0x08 => Some(Self::multiply::<0x08>),
            0x09 => Some(Self::multiply::<0x09>),
            0x0c => Some(Self::multiply::<0x0c>),
            0x0d => Some(Self::multiply::<0x0d>),
            0x0e => Some(Self::multiply::<0x0e>),
            0x0f => Some(Self::multiply::<0x0f>),
            _ => None,
        };
        if let Some(multiply) = multiply {
            self.vectors[vd] = multiply(&mut self.accumulators, lhs, lanes.map(|lane| rhs[lane]));
            return Ok(());
        }

        let mut result = [0; 8];
        let mut carry = 0;
        let mut compare = 0;
        let mut extension = 0;
        for lane in 0..8 {
            let a = lhs[lane];
            let b = rhs[LANES[element][lane]];
            let acc = &mut self.accumulators[lane];
            let signed_a = i64::from(a as i16);
            let signed_b = i64::from(b as i16);
            let signed_limit = |value: i64| value.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as u16;
            result[lane] = match function {
                0x10 | 0x11 | 0x13..=0x15 => {
                    let carry_in = i64::from((self.vector_flags[0] >> lane) & 1);
                    let value = match function {
                        0x10 => signed_a + signed_b + carry_in,
                        0x11 => signed_a - signed_b - carry_in,
                        0x13 => match signed_a.cmp(&0) {
                            std::cmp::Ordering::Less => -signed_b,
                            std::cmp::Ordering::Equal => 0,
                            std::cmp::Ordering::Greater => signed_b,
                        },
                        0x14 => {
                            let sum = i64::from(a) + i64::from(b);
                            carry |= u16::from(sum > 0xffff) << lane;
                            sum
                        }
                        _ => {
                            carry |= u16::from(a < b) << lane;
                            carry |= u16::from(a != b) << (lane + 8);
                            i64::from(a) - i64::from(b)
                        }
                    };
                    *acc = (*acc & !0xffff) | i64::from(value as u16);
                    if function <= 0x13 { signed_limit(value) } else { value as u16 }
                }
                0x1d => match element {
                    8 => (*acc >> 32) as u16,
                    9 => (*acc >> 16) as u16,
                    10 => *acc as u16,
                    _ => 0,
                },
                0x20..=0x23 => {
                    let carry_low = self.vector_flags[0] & (1 << lane) != 0;
                    let carry_high = self.vector_flags[0] & (1 << (lane + 8)) != 0;
                    let selected = match function {
                        0x20 => signed_a < signed_b || (a == b && carry_low && carry_high),
                        0x21 => a == b && !carry_high,
                        0x22 => a != b || carry_high,
                        _ => signed_a > signed_b || (a == b && !(carry_low && carry_high)),
                    };
                    compare |= u16::from(selected) << lane;
                    if selected { a } else { b }
                }
                0x24..=0x26 => {
                    let (low, high, selected) = match function {
                        0x24 => {
                            let opposite_signs = self.vector_flags[0] & (1 << lane) != 0;
                            let preserve = self.vector_flags[0] & (1 << (lane + 8)) != 0;
                            let old_low = self.vector_flags[1] & (1 << lane) != 0;
                            let old_high = self.vector_flags[1] & (1 << (lane + 8)) != 0;
                            if opposite_signs {
                                let sum = a.wrapping_add(b);
                                let overflow = u32::from(a) + u32::from(b) > 0xffff;
                                let low = if preserve {
                                    old_low
                                } else if self.vector_flags[2] & (1 << lane) != 0 {
                                    sum == 0 || !overflow
                                } else {
                                    sum == 0 && !overflow
                                };
                                (low, old_high, if low { b.wrapping_neg() } else { a })
                            } else {
                                let high = if preserve { old_high } else { a >= b };
                                (old_low, high, if high { b } else { a })
                            }
                        }
                        0x25 => {
                            let opposite_signs = (a ^ b) & 0x8000 != 0;
                            let difference = if opposite_signs { a.wrapping_add(b) } else { a.wrapping_sub(b) } as i16;
                            carry |= u16::from(opposite_signs) << lane;
                            carry |= u16::from(difference != 0 && a != !b) << (lane + 8);
                            extension |= u16::from(opposite_signs && difference == -1) << lane;
                            if opposite_signs {
                                (difference <= 0, signed_b < 0, if difference <= 0 { b.wrapping_neg() } else { a })
                            } else {
                                (signed_b < 0, difference >= 0, if difference >= 0 { b } else { a })
                            }
                        }
                        _ if (a ^ b) & 0x8000 != 0 => {
                            let low = signed_a + signed_b < 0;
                            (low, signed_b < 0, if low { !b } else { a })
                        }
                        _ => {
                            let high = signed_a >= signed_b;
                            (signed_b < 0, high, if high { b } else { a })
                        }
                    };
                    compare |= u16::from(low) << lane;
                    compare |= u16::from(high) << (lane + 8);
                    selected
                }
                0x27 => if self.vector_flags[1] & (1 << lane) != 0 { a } else { b },
                0x28 => a & b,
                0x29 => !(a & b),
                0x2a => a | b,
                0x2b => !(a | b),
                0x2c => a ^ b,
                0x2d => !(a ^ b),
                _ => return Err(format!("instrução vetorial não implementada: {word:#010x}")),
            };
            if matches!(function, 0x20..=0x2d) {
                *acc = (*acc & !0xffff) | i64::from(result[lane]);
            }
        }
        if matches!(function, 0x10 | 0x11 | 0x14 | 0x15 | 0x20..=0x27) {
            self.vector_flags[0] = carry;
        }
        if (0x20..=0x26).contains(&function) {
            self.vector_flags[1] = compare;
        }
        if (0x24..=0x26).contains(&function) {
            self.vector_flags[2] = extension;
        }
        self.vectors[vd] = result;
        Ok(())
    }

    fn multiply<const FUNCTION: u32>(accumulators: &mut [i64; 8], lhs: [u16; 8], rhs: [u16; 8]) -> [u16; 8] {
        std::array::from_fn(|lane| {
            let a = lhs[lane];
            let b = rhs[lane];
            let signed_a = i64::from(a as i16);
            let signed_b = i64::from(b as i16);
            let fractional = FUNCTION & 4 == 0;
            let product = if fractional {
                signed_a * signed_b * 2
            } else {
                match FUNCTION & 3 {
                    0 => (i64::from(a) * i64::from(b)) >> 16,
                    1 => signed_a * i64::from(b),
                    2 => i64::from(a) * signed_b,
                    _ => (signed_a * signed_b) << 16,
                }
            };
            let acc = if FUNCTION & 8 != 0 {
                accumulators[lane] + product
            } else if fractional {
                product + 0x8000
            } else {
                product
            };
            let acc = (acc << 16) >> 16;
            accumulators[lane] = acc;
            let high = acc >> 16;
            let signed_min = i64::from(i16::MIN);
            let signed_max = i64::from(i16::MAX);
            match FUNCTION {
                0x01 | 0x09 if high < 0 => 0,
                0x01 | 0x09 if high > signed_max => 0xffff,
                0x01 | 0x05 | 0x09 => high as u16,
                0x04 | 0x06 => acc as u16,
                0x0c | 0x0e if high < signed_min => 0,
                0x0c | 0x0e if high > signed_max => 0xffff,
                0x0c | 0x0e => acc as u16,
                _ => high.clamp(signed_min, signed_max) as u16,
            }
        })
    }

    fn vector_memory(&mut self, word: u32, base: u32) -> Result<(), String> {
        let vector = ((word >> 16) & 31) as usize;
        let kind = (word >> 11) & 31;
        let element = ((word >> 7) & 15) as usize;
        let displacement = ((word << 25) as i32 >> 25) as u32;
        let store = word >> 26 == 0x3a;
        let scale = match kind {
            0..=5 => kind.min(4),
            6 | 7 => 3,
            8 if !store => 4,
            11 => 4,
            _ => return Err(format!("acesso vetorial não implementado: {word:#010x}")),
        };
        let address = base.wrapping_add(displacement << scale) as usize;
        if kind == 11 {
            let group = vector & !7;
            let window = address & !7;
            if store {
                let aligned_element = element & !1;
                let start = (address & 7) + 16 - aligned_element;
                for byte in 0..16 {
                    let source = self.vector_byte(group + byte / 2, (16 - aligned_element + byte) & 15);
                    self.memory[(window + ((start + byte) & 15)) & (BANK_SIZE - 1)] = source;
                }
            } else {
                let start = element + (address & 8);
                for byte in 0..16 {
                    let source = self.memory[(window + ((start + byte) & 15)) & (BANK_SIZE - 1)];
                    let destination = group + ((element / 2 + byte / 2) & 7);
                    self.set_vector_byte(destination, byte, source);
                }
            }
            return Ok(());
        }
        if kind >= 6 {
            for lane in 0..8 {
                if store {
                    let source = (element + lane) & 15;
                    let shift = if (source < 8) == (kind == 6) { 8 } else { 7 };
                    self.memory[(address + lane) & (BANK_SIZE - 1)] =
                        (self.vectors[vector][source & 7] >> shift) as u8;
                } else {
                    let stride = if kind == 8 { 2 } else { 1 };
                    let shift = if kind == 6 { 8 } else { 7 };
                    let offset = ((address & 7) + lane * stride + 16 - element) & 15;
                    let index = ((address & !7) + offset) & (BANK_SIZE - 1);
                    self.vectors[vector][lane] = u16::from(self.memory[index]) << shift;
                }
            }
            return Ok(());
        }
        let (address, start, length) = match kind {
            0..=3 => (address, element, 1 << kind),
            4 => (address, element, 16 - (address & 15)),
            5 => {
                let count = address & 15;
                (address & !15, (16 - count + element) & 15, count.saturating_sub(if store { 0 } else { element }))
            }
            _ => unreachable!(),
        };
        for offset in 0..if store { length } else { length.min(16 - start) } {
            let lane = (start + offset) & 15;
            let memory = (address + offset) & (BANK_SIZE - 1);
            if store {
                self.memory[memory] = self.vector_byte(vector, lane);
            } else {
                self.set_vector_byte(vector, lane, self.memory[memory]);
            }
        }
        Ok(())
    }

    fn vector_byte(&self, vector: usize, element: usize) -> u8 {
        self.vectors[vector][element / 2].to_be_bytes()[element % 2]
    }

    fn set_vector_byte(&mut self, vector: usize, element: usize, byte: u8) {
        let lane = &mut self.vectors[vector][element / 2];
        let shift = (1 - element % 2) * 8;
        *lane = (*lane & !(0xff << shift)) | (u16::from(byte) << shift);
    }

    fn load(&self, address: u32, width: usize) -> u32 {
        (0..width).fold(0, |word, offset| {
            let index = (address as usize + offset) & (BANK_SIZE - 1);
            (word << 8) | u32::from(self.memory[index])
        })
    }
}


// Reconstruct the RSP divider's quantized mantissa for the normalized input.
fn reciprocal(input: i32, square_root: bool) -> u32 {
    if input == 0 {
        return 0x7fff_ffff;
    }
    if input == -32768 {
        return 0xffff_0000;
    }
    let sign = (input >> 31) as u32;
    let mut magnitude = input as u32 ^ sign;
    if input > -32768 {
        magnitude = magnitude.wrapping_sub(sign);
    }
    let shift = magnitude.leading_zeros();
    let index = u64::from((magnitude << shift >> 22) & 0x1ff);
    let (mantissa, exponent) = if square_root {
        let index = (index & !1) | u64::from(shift & 1);
        let divisor = (512 + index) >> (index & 1);
        let root = (((1_u64 << 44) - 1) / divisor).isqrt();
        ((root >> 1) as u16, (31 - shift) >> 1)
    } else {
        let entry = if index == 0 { 0xffff } else { (((1_u64 << 34) / (512 + index) + 1) >> 8) as u16 };
        (entry, 31 - shift)
    };
    (((0x10000 | u32::from(mantissa)) << 14) >> exponent) ^ sign
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dma_wraps_within_the_selected_sp_bank() {
        let mut rsp = Rsp::default();
        let mut ram = [0; 32];
        let data = std::array::from_fn::<_, 16, _>(|index| (index + 1) as u8);
        ram[..16].copy_from_slice(&data);

        rsp.write_register(0, 0x1ff8, &mut ram).unwrap();
        rsp.write_register(2, 8, &mut ram).unwrap();
        assert_eq!(&rsp.memory[0x1ff8..0x2000], &data[..8]);
        assert_eq!(&rsp.memory[0x1000..0x1008], &data[8..]);
        assert_eq!(rsp.read_register(0), 0x1008);

        rsp.write_register(0, 0x1ff8, &mut ram).unwrap();
        rsp.write_register(3, 8, &mut ram).unwrap();
        assert_eq!(&ram[16..], &data);
    }

    #[test]
    fn transposed_vector_transfer_uses_a_group_of_eight_registers() {
        let mut rsp = Rsp::default();
        let data = std::array::from_fn::<_, 16, _>(|index| (index + 1) as u8);
        rsp.memory[0x40..0x50].copy_from_slice(&data);

        rsp.vector_memory(0xc800_5800, 0x40).unwrap(); // ltv v0
        for (lane, bytes) in data.chunks_exact(2).enumerate() {
            assert_eq!(rsp.vectors[lane][lane], u16::from_be_bytes([bytes[0], bytes[1]]));
        }

        rsp.vector_memory(0xe800_5800, 0x60).unwrap(); // stv v0
        assert_eq!(&rsp.memory[0x60..0x70], &data);
    }
}
