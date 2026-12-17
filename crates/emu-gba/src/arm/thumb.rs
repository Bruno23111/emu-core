use super::{Arm, GameBoyAdvance};

const SP: usize = 13;
const LR: usize = 14;

impl Arm {
    pub(super) fn step_thumb(&mut self, bus: &mut GameBoyAdvance) -> Result<(), String> {
        let address = self.pc;
        let instruction = bus.read_rom_halfword(address)?;
        self.pc = address.wrapping_add(2);
        let operand = u32::from(instruction & 0x7ff);

        let low_register = (instruction & 7) as usize;
        let middle_register = ((instruction >> 3) & 7) as usize;
        let high_register = ((instruction >> 8) & 7) as usize;
        let immediate = u32::from(instruction & 0xff);

        match instruction & 0xf800 {
            0x0000 | 0x0800 | 0x1000 => {
                let value = self.registers[middle_register];
                let amount = (operand >> 6) & 31;
                let old_carry = self.flags & (1 << 29) != 0;
                let (result, carry) = match (instruction >> 11, amount) {
                    (0, 0) => (value, old_carry),
                    (0, amount) => (value << amount, value & (1 << (32 - amount)) != 0),
                    (1, 0) => (0, value >> 31 != 0),
                    (1, amount) => (value >> amount, value & (1 << (amount - 1)) != 0),
                    (_, 0) => (((value as i32) >> 31) as u32, value >> 31 != 0),
                    (_, amount) => (
                        ((value as i32) >> amount) as u32,
                        value & (1 << (amount - 1)) != 0,
                    ),
                };
                self.registers[low_register] = result;
                self.flags = Self::thumb_nz(result) | (u32::from(carry) << 29)
                    | (self.flags & (1 << 28));
            }
            0x1800 => {
                let lhs = self.registers[middle_register];
                let operand = (operand >> 6) & 7;
                let rhs = if instruction & 0x0400 != 0 {
                    operand
                } else {
                    self.registers[operand as usize]
                };
                self.registers[low_register] =
                    self.thumb_add_sub(lhs, rhs, instruction & 0x0200 != 0);
            }
            0x2000 => {
                // MOVS Rd, #imm8 updates N and Z while preserving C and V.
                self.registers[high_register] = immediate;
                self.flags = (self.flags & 0x3000_0000) | Self::thumb_nz(immediate);
            }
            0x2800 => {
                self.thumb_add_sub(self.registers[high_register], immediate, true);
            }
            0x3000 | 0x3800 => {
                self.registers[high_register] = self.thumb_add_sub(
                    self.registers[high_register],
                    immediate,
                    instruction & 0x0800 != 0,
                );
            }
            0x4000 if instruction & 0xfc00 == 0x4000 => {
                let lhs = self.registers[low_register];
                let rhs = self.registers[middle_register];
                match (instruction >> 6) & 15 {
                    0 => self.thumb_logical(low_register, lhs & rhs),
                    1 => self.thumb_logical(low_register, lhs ^ rhs),
                    8 => self.flags = (self.flags & 0x3000_0000) | Self::thumb_nz(lhs & rhs),
                    9 => self.registers[low_register] = self.thumb_add_sub(0, rhs, true),
                    10 => { self.thumb_add_sub(lhs, rhs, true); }
                    11 => { self.thumb_add_sub(lhs, rhs, false); }
                    12 => self.thumb_logical(low_register, lhs | rhs),
                    // ARMv4 leaves the carry result unspecified. Keep the previous value.
                    13 => self.thumb_logical(low_register, lhs.wrapping_mul(rhs)),
                    14 => self.thumb_logical(low_register, lhs & !rhs),
                    15 => self.thumb_logical(low_register, !rhs),
                    _ => return Err(Self::unsupported_thumb(instruction, address)),
                }
            }
            0x4000 if instruction & 0xff87 == 0x4700 => {
                let source = ((instruction >> 3) & 15) as usize;
                let target = self.thumb_read_register(source, address);
                self.branch_exchange(target);
            }
            0x4000 if instruction & 0xff00 == 0x4600 && instruction & 0xc0 != 0 => {
                // MOV between low and high registers, with the Thumb pipeline PC.
                let source = ((instruction >> 3) & 15) as usize;
                let destination = ((instruction & 7) | ((instruction >> 4) & 8)) as usize;
                let value = self.thumb_read_register(source, address);
                if destination == 15 {
                    self.pc = value & !1;
                } else {
                    self.registers[destination] = value;
                }
            }
            0x4800 => {
                let literal = (address.wrapping_add(4) & !3).wrapping_add(immediate * 4);
                self.registers[high_register] = bus.read_rom_word(literal)?;
            }
            0x6000 | 0x6800 => {
                let location = self.registers[middle_register].wrapping_add((operand >> 6) * 4);
                if instruction & 0x0800 == 0 {
                    bus.write_data_word(location, self.registers[low_register])?;
                } else {
                    self.registers[low_register] = bus.read_data_word(location)?;
                }
            }
            0x7000 | 0x7800 => {
                let location = self.registers[middle_register].wrapping_add(operand >> 6);
                if instruction & 0x0800 == 0 {
                    bus.write_byte(location, self.registers[low_register] as u8)?;
                } else {
                    self.registers[low_register] = u32::from(bus.read_byte(location)?);
                }
            }
            0x8000 | 0x8800 => {
                let location = self.registers[middle_register].wrapping_add((operand >> 6) * 2);
                if instruction & 0x0800 == 0 {
                    bus.write_halfword(location & !1, self.registers[low_register] as u16)?;
                } else {
                    self.registers[low_register] = bus.read_halfword(location)?;
                }
            }
            0x9000 | 0x9800 => {
                let location = self.registers[SP].wrapping_add(immediate * 4);
                if instruction & 0x0800 == 0 {
                    bus.write_data_word(location, self.registers[high_register])?;
                } else {
                    self.registers[high_register] = bus.read_data_word(location)?;
                }
            }
            0xb000 if instruction & 0xff00 == 0xb000 => {
                let offset = u32::from(instruction & 0x7f) * 4;
                self.registers[SP] = if instruction & 0x80 == 0 {
                    self.registers[SP].wrapping_add(offset)
                } else {
                    self.registers[SP].wrapping_sub(offset)
                };
            }
            0xb000 if instruction & 0xfe00 == 0xb400 && instruction & 0x1ff != 0 => {
                self.thumb_push(bus, instruction)?;
            }
            0xb800 if instruction & 0xfe00 == 0xbc00 && instruction & 0x1ff != 0 => {
                self.thumb_pop(bus, instruction)?;
            }
            0xc000 | 0xc800 if immediate != 0 => {
                let base = self.registers[high_register];
                let end = base.wrapping_add(immediate.count_ones() * 4);
                let mut location = base & !3;
                let load = instruction & 0x0800 != 0;
                for register in (0..8).filter(|&register| immediate & (1 << register) != 0) {
                    if load {
                        self.registers[register] = bus.read_data_word(location)?;
                    } else {
                        let value = if register == high_register && location != base & !3 {
                            end
                        } else {
                            self.registers[register]
                        };
                        bus.write_data_word(location, value)?;
                    }
                    location = location.wrapping_add(4);
                }
                if !load || immediate & (1 << high_register) == 0 {
                    self.registers[high_register] = end;
                }
            }
            0xd800 if instruction & 0xff00 == 0xdf00 => {
                bus.bios_call(instruction as u8, [self.registers[0], self.registers[1], self.registers[2]], address)?;
            }
            0xd000 | 0xd800 if (instruction >> 8) & 15 < 14 => {
                if self.thumb_condition((instruction >> 8) & 15) {
                    let displacement = (i32::from(instruction as i8) * 2) as u32;
                    self.pc = address.wrapping_add(4).wrapping_add(displacement);
                }
            }
            0xe000 => {
                let displacement = ((operand << 21) as i32 >> 20) as u32;
                self.pc = address.wrapping_add(4).wrapping_add(displacement);
            }
            0xf000 => {
                // BL prefix stores the signed high displacement plus the pipeline PC.
                let displacement = ((operand << 21) as i32 >> 9) as u32;
                self.registers[LR] = address.wrapping_add(4).wrapping_add(displacement);
            }
            0xf800 => {
                // BL suffix adds the low displacement and saves the Thumb return address.
                self.pc = self.registers[LR].wrapping_add(operand << 1) & !1;
                self.registers[LR] = address.wrapping_add(2) | 1;
            }
            _ => return Err(Self::unsupported_thumb(instruction, address)),
        }
        Ok(())
    }

    fn unsupported_thumb(instruction: u16, address: u32) -> String {
        format!("GBA: instrução Thumb {instruction:#06x} não suportada em {address:#010x}.")
    }

    fn thumb_logical(&mut self, register: usize, result: u32) {
        self.registers[register] = result;
        self.flags = (self.flags & 0x3000_0000) | Self::thumb_nz(result);
    }

    fn thumb_add_sub(&mut self, lhs: u32, rhs: u32, subtract: bool) -> u32 {
        let (result, carry, overflow) = if subtract {
            let (result, borrow) = lhs.overflowing_sub(rhs);
            (result, !borrow, ((lhs ^ rhs) & (lhs ^ result)) >> 31)
        } else {
            let (result, carry) = lhs.overflowing_add(rhs);
            (result, carry, (!(lhs ^ rhs) & (lhs ^ result)) >> 31)
        };
        self.flags = Self::thumb_nz(result) | (u32::from(carry) << 29) | (overflow << 28);
        result
    }

    fn thumb_condition(&self, condition: u16) -> bool {
        let negative = self.flags & (1 << 31) != 0;
        let zero = self.flags & (1 << 30) != 0;
        let carry = self.flags & (1 << 29) != 0;
        let overflow = self.flags & (1 << 28) != 0;
        let base = match condition >> 1 {
            0 => zero,
            1 => carry,
            2 => negative,
            3 => overflow,
            4 => carry && !zero,
            5 => negative == overflow,
            6 => !zero && negative == overflow,
            _ => unreachable!("reserved Thumb condition"),
        };
        base != (condition & 1 != 0)
    }

    fn thumb_nz(value: u32) -> u32 {
        (value & (1 << 31)) | (u32::from(value == 0) << 30)
    }

    fn thumb_read_register(&self, register: usize, address: u32) -> u32 {
        if register == 15 {
            address.wrapping_add(4)
        } else {
            self.registers[register]
        }
    }

    fn thumb_push(&mut self, bus: &mut GameBoyAdvance, instruction: u16) -> Result<(), String> {
        let mask = instruction & 0xff;
        let include_lr = instruction & 0x100 != 0;
        let start = self.registers[SP].wrapping_sub((mask.count_ones() + u32::from(include_lr)) * 4);
        let mut address = start;
        for register in (0..8).filter(|&register| mask & (1 << register) != 0) {
            bus.write_ram_word(address, self.registers[register])?;
            address = address.wrapping_add(4);
        }
        if include_lr {
            bus.write_ram_word(address, self.registers[LR])?;
        }
        self.registers[SP] = start;
        Ok(())
    }

    fn thumb_pop(&mut self, bus: &GameBoyAdvance, instruction: u16) -> Result<(), String> {
        let mask = instruction & 0xff;
        let mut address = self.registers[SP];
        for register in (0..8).filter(|&register| mask & (1 << register) != 0) {
            self.registers[register] = bus.read_ram_word(address)?;
            address = address.wrapping_add(4);
        }
        if instruction & 0x100 != 0 {
            self.pc = bus.read_ram_word(address)? & !1;
            address = address.wrapping_add(4);
        }
        self.registers[SP] = address;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ROM_BASE;

    const STACK_TOP: u32 = 0x0300_0100;

    #[test]
    fn thumb_mul_wraps_and_updates_negative_and_zero_flags() {
        let mut bus = GameBoyAdvance::default();
        bus.rom = [0x4368_u16, 0x4368].into_iter().flat_map(u16::to_le_bytes).collect();
        let mut cpu = Arm::default();
        cpu.pc = ROM_BASE;
        cpu.registers[0] = 0x4000_0000;
        cpu.registers[5] = 2;
        cpu.flags = 0x1000_0000;

        cpu.step_thumb(&mut bus).unwrap();
        assert_eq!(cpu.registers[0], 0x8000_0000);
        assert_eq!(cpu.flags, 0x9000_0000);

        cpu.step_thumb(&mut bus).unwrap();
        assert_eq!(cpu.registers[0], 0);
        assert_eq!(cpu.flags, 0x5000_0000);
    }

    #[test]
    fn thumb_stack_frame_adjustment_preserves_flags_and_word_data() {
        let instructions: [u16; 4] = [0xb082, 0x9001, 0x9901, 0xb002];
        let mut bus = GameBoyAdvance {
            rom: instructions.into_iter().flat_map(u16::to_le_bytes).collect(),
            ..GameBoyAdvance::default()
        };
        let mut cpu = Arm::default();
        cpu.control |= 0x20;
        cpu.flags = 0xa000_0000;
        cpu.registers[SP] = STACK_TOP;
        cpu.registers[0] = 0x1234_5678;

        for _ in 0..4 {
            cpu.step(&mut bus).unwrap();
        }
        assert_eq!(cpu.registers[SP], STACK_TOP);
        assert_eq!(cpu.registers[1], 0x1234_5678);
        assert_eq!(bus.read_ram_word(STACK_TOP - 4).unwrap(), 0x1234_5678);
        assert_eq!(cpu.flags, 0xa000_0000);
    }

    #[test]
    fn thumb_shifts_and_literal_store_follow_arm7_rules() {
        let instructions: [u16; 8] = [
            0x2001, // MOVS r0, #1
            0x07c0, // LSLS r0, r0, #31
            0x0801, // LSRS r1, r0, #32
            0x4a01, // LDR r2, [PC, #4], literal at offset 12
            0x1c08, // ADDS r0, r1, #0
            0x8010, // STRH r0, [r2]
            0x0000, 0x0400, // DISPCNT address
        ];
        let mut bus = GameBoyAdvance {
            rom: instructions.into_iter().flat_map(u16::to_le_bytes).collect(),
            display_control: 0x80,
            ..GameBoyAdvance::default()
        };
        let mut cpu = Arm::default();
        cpu.control |= 0x20;

        cpu.step(&mut bus).unwrap();
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.registers[0], 0x8000_0000);
        assert_eq!(cpu.flags, 0x8000_0000);
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.registers[1], 0);
        assert_eq!(cpu.flags, 0x6000_0000);

        for _ in 0..3 {
            cpu.step(&mut bus).unwrap();
        }
        assert_eq!(cpu.flags, 0x4000_0000);
        assert_eq!(bus.display_control, 0);
    }

    #[test]
    fn thumb_byte_loop_uses_ram_mirrors_and_signed_branches() {
        let instructions: [u16; 9] = [
            0x2200, // MOVS r2, #0
            0x2001, // MOVS r0, #1
            0x7008, // STRB r0, [r1]
            0x780b, // LDRB r3, [r1]
            0x4303, // ORRS r3, r0
            0x3101, // ADDS r1, #1
            0x3201, // ADDS r2, #1
            0x2a03, // CMP r2, #3
            0xdbf8, // BLT back to STRB
        ];
        let mut bus = GameBoyAdvance {
            rom: instructions.into_iter().flat_map(u16::to_le_bytes).collect(),
            ..GameBoyAdvance::default()
        };
        let mut cpu = Arm::default();
        cpu.control |= 0x20;
        cpu.registers[1] = 0x0300_8000;

        for _ in 0..23 {
            cpu.step(&mut bus).unwrap();
        }

        assert_eq!(&bus.iwram[..4], &[1, 1, 1, 0]);
        assert_eq!(cpu.registers[2], 3);
        assert_eq!(cpu.registers[3], 1);
        assert_eq!(cpu.pc, ROM_BASE + 18);
    }

    #[test]
    fn thumb_waitcnt_round_trip_masks_reserved_bits() {
        let instructions: [u16; 2] = [0x8008, 0x880a]; // STRH r0, [r1]; LDRH r2, [r1]
        let mut bus = GameBoyAdvance {
            rom: instructions.into_iter().flat_map(u16::to_le_bytes).collect(),
            ..GameBoyAdvance::default()
        };
        let mut cpu = Arm::default();
        cpu.control |= 0x20;
        cpu.registers[0] = 0xffff;
        cpu.registers[1] = crate::WAITCNT;

        cpu.step(&mut bus).unwrap();
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.registers[2], 0x5fff);

        bus.write_byte(crate::WAITCNT + 1, 0xa1).unwrap();
        assert_eq!(bus.read_byte(crate::WAITCNT + 1).unwrap(), 0x01);
        assert_eq!(bus.read_halfword(crate::WAITCNT).unwrap(), 0x01ff);
    }

    #[test]
    fn thumb_unconditional_branch_sign_extends_offset() {
        let mut bus = GameBoyAdvance {
            rom: vec![0x00, 0xe0, 0x00, 0xde, 0xfc, 0xe7],
            ..GameBoyAdvance::default()
        };
        let mut cpu = Arm::default();
        cpu.control |= 0x20;
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.pc, ROM_BASE + 4);
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.pc, ROM_BASE);
    }

    #[test]
    fn thumb_bios_call_returns_through_bx() {
        let mut bus = GameBoyAdvance {
            rom: vec![0x01, 0xdf, 0x70, 0x47],
            ..GameBoyAdvance::default()
        };
        let mut cpu = Arm::default();
        cpu.control |= 0x20;
        cpu.registers[LR] = ROM_BASE + 0x102;

        cpu.step(&mut bus).unwrap();
        assert_eq!(bus.display_control, 0x80);
        assert_eq!(cpu.pc, ROM_BASE + 2);
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.pc, ROM_BASE + 0x100);
        assert_eq!(cpu.control & 0x20, 0);
    }

    #[test]
    fn thumb_call_preserves_stack_and_restores_return_address() {
        let instructions: [u16; 7] = [
            0xf000, // BL high
            0xf802, // BL low, target ROM_BASE + 8
            0xde00, // Return target
            0xde00, // Padding
            0xb501, // PUSH {r0, lr}
            0x2000, // MOVS r0, #0
            0xbd01, // POP {r0, pc}
        ];
        let mut bus = GameBoyAdvance {
            rom: instructions.into_iter().flat_map(u16::to_le_bytes).collect(),
            ..GameBoyAdvance::default()
        };
        let mut cpu = Arm::default();
        cpu.control |= 0x20;
        cpu.registers[SP] = STACK_TOP;
        cpu.registers[0] = 0x1234;

        for _ in 0..3 {
            cpu.step(&mut bus).unwrap();
        }
        assert_eq!(cpu.registers[SP], STACK_TOP - 8);
        assert_eq!(bus.read_ram_word(STACK_TOP - 8).unwrap(), 0x1234);
        assert_eq!(bus.read_ram_word(STACK_TOP - 4).unwrap(), ROM_BASE + 5);

        for _ in 0..2 {
            cpu.step(&mut bus).unwrap();
        }
        assert_eq!(cpu.registers[0], 0x1234);
        assert_eq!(cpu.registers[SP], STACK_TOP);
        assert_eq!(cpu.pc, ROM_BASE + 4);
        assert_eq!(cpu.control & 0x20, 0x20);
    }
}
