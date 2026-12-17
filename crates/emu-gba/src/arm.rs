use super::{GameBoyAdvance, ROM_BASE};

mod thumb;

pub(super) struct Arm {
    registers: [u32; 15],
    pc: u32,
    flags: u32,
    control: u8,
    irq_stack_and_link: [u32; 2],
}

impl Default for Arm {
    fn default() -> Self {
        Self {
            registers: [0; 15],
            pc: ROM_BASE,
            flags: 0,
            control: 0x1f, // System mode after direct boot.
            irq_stack_and_link: [0; 2],
        }
    }
}

impl Arm {
    pub(super) fn step(&mut self, bus: &mut GameBoyAdvance) -> Result<(), String> {
        let address = self.pc;
        if self.control & 0x20 != 0 {
            return self.step_thumb(bus);
        }
        let instruction = bus.read_rom_word(address)?;
        self.pc = address.wrapping_add(4);
        let unsupported = || format!("GBA: instrução ARM {instruction:#010x} não suportada em {address:#010x}.");

        let zero = self.flags & (1 << 30) != 0;
        match instruction >> 28 {
            0 if !zero => return Ok(()), // EQ
            1 if zero => return Ok(()),  // NE
            0 | 1 | 14 => {},
            _ => return Err(unsupported()),
        }

        let rn = ((instruction >> 16) & 15) as usize;
        let rd = ((instruction >> 12) & 15) as usize;
        match instruction & 0x0fff_0000 {
            bits if bits & 0x0f00_0000 == 0x0f00_0000 => {
                bus.bios_call((instruction >> 16) as u8, [self.registers[0], self.registers[1], self.registers[2]], address)?;
            }
            _ if instruction & 0x0fff_fff0 == 0x012f_ff10 => {
                let target = self.read_register((instruction & 15) as usize, address);
                self.branch_exchange(target);
            }
            // MSR CPSR_c or CPSR_fc, Rm. Support the System and IRQ register banks.
            _ if instruction & 0x0ff7_fff0 == 0x0121_f000 && instruction & 15 != 15 => {
                let source = self.registers[(instruction & 15) as usize];
                let control = source as u8;
                let mode = control & 0x1f;
                if !matches!(mode, 0x12 | 0x1f) || control & 0x20 != 0 {
                    return Err(unsupported());
                }
                if mode != self.control & 0x1f {
                    self.registers[13..15].swap_with_slice(&mut self.irq_stack_and_link);
                }
                self.control = control;
                if instruction & (1 << 19) != 0 {
                    self.flags = source & 0xf000_0000;
                }
            }
            0x03a0_0000 if rd < 15 => {
                self.registers[rd] = Self::rotated_immediate(instruction);
            }
            0x01a0_0000 if rd < 15 && instruction & 0xff0 == 0 => {
                self.registers[rd] = self.read_register((instruction & 15) as usize, address);
            }
            bits if bits & 0x0ff0_0000 == 0x0280_0000 && rd < 15 => {
                let base = self.read_register(rn, address);
                self.registers[rd] = base.wrapping_add(Self::rotated_immediate(instruction));
            }
            bits if bits & 0x0ff0_0000 == 0x0580_0000 && rd < 15 && rn < 15 => {
                let destination = self.registers[rn].wrapping_add(instruction & 0xfff);
                bus.write_data_word(destination, self.registers[rd])?;
            }
            // B with a signed, word-scaled displacement relative to the ARM pipeline PC.
            bits if bits & 0x0f00_0000 == 0x0a00_0000 => {
                let displacement = ((instruction << 8) as i32 >> 6) as u32;
                self.pc = address.wrapping_add(8).wrapping_add(displacement);
            }
            // LDR Rd, [PC, +/-imm12]
            0x059f_0000 | 0x051f_0000 if rd < 15 => {
                let offset = instruction & 0xfff;
                let base = address.wrapping_add(8);
                let literal = if instruction & (1 << 23) != 0 {
                    base.wrapping_add(offset)
                } else {
                    base.wrapping_sub(offset)
                };
                if literal & 3 != 0 {
                    return Err(unsupported());
                }
                self.registers[rd] = bus.read_rom_word(literal)?;
            }
            // LDRH Rd, [Rn] with a positive, pre-indexed immediate offset.
            bits if bits & 0x0ff0_0000 == 0x01d0_0000
                && instruction & 0xf0 == 0xb0 && rn < 15 && rd < 15 =>
            {
                let offset = ((instruction >> 4) & 0xf0) | (instruction & 15);
                self.registers[rd] = bus.read_halfword(self.registers[rn].wrapping_add(offset))?;
            }
            // STRH Rd, [Rn] or STRH Rd, [Rn], #imm8 (positive offset).
            bits if matches!(bits & 0x0ff0_0000, 0x01c0_0000 | 0x00c0_0000)
                && instruction & 0xf0 == 0xb0 && rn < 15 && rd < 15 =>
            {
                let offset = ((instruction >> 4) & 0xf0) | (instruction & 15);
                let base = self.registers[rn];
                if instruction & (1 << 24) != 0 {
                    bus.write_halfword(base.wrapping_add(offset), self.registers[rd] as u16)?;
                } else {
                    if rn == rd {
                        return Err(unsupported());
                    }
                    bus.write_halfword(base, self.registers[rd] as u16)?;
                    self.registers[rn] = base.wrapping_add(offset);
                }
            }
            // SUBS Rd, Rn, #imm
            bits if bits & 0x0ff0_0000 == 0x0250_0000 && rn < 15 && rd < 15 => {
                let immediate = Self::rotated_immediate(instruction);
                let lhs = self.registers[rn];
                let (result, borrow) = lhs.overflowing_sub(immediate);
                let overflow = ((lhs ^ immediate) & (lhs ^ result)) >> 31;
                self.registers[rd] = result;
                self.flags = (result & 0x8000_0000)
                    | (u32::from(result == 0) << 30)
                    | (u32::from(!borrow) << 29)
                    | (overflow << 28);
            }
            _ => return Err(unsupported()),
        }
        Ok(())
    }

    fn branch_exchange(&mut self, target: u32) {
        self.control = (self.control & !0x20) | ((target as u8 & 1) << 5);
        self.pc = if target & 1 == 0 { target & !3 } else { target & !1 };
    }

    fn read_register(&self, register: usize, address: u32) -> u32 {
        if register == 15 {
            address.wrapping_add(8)
        } else {
            self.registers[register]
        }
    }

    fn rotated_immediate(instruction: u32) -> u32 {
        (instruction & 0xff).rotate_right(((instruction >> 8) & 15) * 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_stack_banks_and_branches_to_thumb() {
        let instructions: [u32; 12] = [
            0xe3a0_d044, // MOV sp, #0x44 (System)
            0xe3a0_0012, // MOV r0, #0x12
            0xe129_f000, // MSR CPSR_fc, r0 (IRQ)
            0xe3a0_d088, // MOV sp, #0x88
            0xe3a0_001f, // MOV r0, #0x1f
            0xe121_f000, // MSR CPSR_c, r0 (System)
            0xe3a0_3403, // MOV r3, #0x03000000
            0xe583_d004, // STR sp, [r3, #4]
            0xe28f_1005, // ADD r1, pc, #5 (Thumb target at offset 44)
            0xe12f_ff11, // BX r1
            0xeaff_fffe, // ARM loop, skipped
            0x0000_de00, // Undefined Thumb instruction
        ];
        let mut bus = GameBoyAdvance {
            rom: instructions.into_iter().flat_map(u32::to_le_bytes).collect(),
            ..GameBoyAdvance::default()
        };
        let mut cpu = Arm::default();

        for _ in 0..10 {
            cpu.step(&mut bus).unwrap();
        }
        assert_eq!(cpu.irq_stack_and_link[0], 0x88);
        assert_eq!(cpu.registers[13], 0x44);
        assert_eq!(&bus.iwram[4..8], &0x44u32.to_le_bytes());
        assert_eq!(cpu.pc, ROM_BASE + 44);
        assert_eq!(cpu.control & 0x20, 0x20);
        let error = cpu.step(&mut bus).unwrap_err();
        assert!(error.contains("Thumb 0xde00"));
    }
}
