use super::{GameBoyAdvance, IWRAM_SIZE};

impl GameBoyAdvance {
    pub(super) fn bios_call(
        &mut self,
        service: u8,
        arguments: [u32; 3],
        address: u32,
    ) -> Result<(), String> {
        let [r0, r1, r2] = arguments;
        match service {
            0x01 => self.register_ram_reset(r0 as u8),
            0x0b | 0x0c => self.cpu_set(r0, r1, r2, service == 0x0c)?,
            _ => return Err(format!(
                "GBA: chamada de BIOS SWI {service:#04x} não suportada em {address:#010x}."
            )),
        }
        Ok(())
    }

    fn cpu_set(
        &mut self,
        source: u32,
        destination: u32,
        mode: u32,
        fast: bool,
    ) -> Result<(), String> {
        let count = mode & 0x001f_ffff;
        let count = if fast { (count + 7) & !7 } else { count };
        let word = fast || mode & (1 << 26) != 0;
        let fill = mode & (1 << 24) != 0;
        let width = if word { 4 } else { 2 };
        let source = source & !(width - 1);
        let destination = destination & !(width - 1);
        let source_bytes = if fill { width } else { count * width };

        if count == 0 || source < 0x4000 || source.wrapping_add(source_bytes - 1) < 0x4000 {
            return Ok(());
        }

        if fast && !fill {
            // CpuFastSet loads a whole block before it writes any of its words.
            for offset in (0..count * 4).step_by(32) {
                let mut block = [0; 8];
                for (index, value) in block.iter_mut().enumerate() {
                    *value = self.read_data_word(source.wrapping_add(offset + index as u32 * 4))?;
                }
                for (index, value) in block.into_iter().enumerate() {
                    self.write_data_word(destination.wrapping_add(offset + index as u32 * 4), value)?;
                }
            }
        } else if word {
            let fixed = if fill { self.read_data_word(source)? } else { 0 };
            for offset in (0..count * 4).step_by(4) {
                let value = if fill { fixed } else { self.read_data_word(source.wrapping_add(offset))? };
                self.write_data_word(destination.wrapping_add(offset), value)?;
            }
        } else {
            let fixed = if fill { self.read_halfword(source)? } else { 0 };
            for offset in (0..count * 2).step_by(2) {
                let value = if fill { fixed } else { self.read_halfword(source.wrapping_add(offset))? };
                self.write_halfword(destination.wrapping_add(offset), value as u16)?;
            }
        }
        Ok(())
    }

    // RegisterRamReset always forces blank. Of the remaining I/O
    // blocks selected by bits 5–7, the core models DMA, LCD status and interrupt control.
    fn register_ram_reset(&mut self, flags: u8) {
        self.display_control = 0x0080;
        if flags & 0x80 != 0 {
            self.dma = Default::default();
            self.interrupts = Default::default();
            self.video_timing.write(crate::video_timing::DISPSTAT, 0, u16::MAX);
        }
        if flags & 0x01 != 0 {
            self.ewram.fill(0);
        }
        if flags & 0x02 != 0 {
            // The BIOS leaves its work area and the default stacks intact.
            self.iwram[..IWRAM_SIZE - 0x200].fill(0);
        }
        if flags & 0x04 != 0 {
            self.palette.fill(0);
        }
        if flags & 0x08 != 0 {
            self.vram.fill(0);
        }
        if flags & 0x10 != 0 {
            self.oam.fill(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_set_copies_halfwords_and_fills_words() {
        let mut gba = GameBoyAdvance {
            rom: vec![1, 2, 3, 4, 5, 6, 7, 8],
            ..GameBoyAdvance::default()
        };
        let source = crate::ROM_BASE;
        let destination = 0x0200_0000;
        gba.bios_call(0x0b, [source, destination, 3], 0).unwrap();
        assert_eq!(&gba.ewram[..8], &[1, 2, 3, 4, 5, 6, 0, 0]);

        gba.bios_call(0x0b, [source + 4, destination, 0x0500_0002], 0).unwrap();
        assert_eq!(&gba.ewram[..12], &[5, 6, 7, 8, 5, 6, 7, 8, 0, 0, 0, 0]);

        gba.bios_call(0x0b, [0x100, destination, 1], 0).unwrap();
        assert_eq!(&gba.ewram[..4], &[5, 6, 7, 8]);
    }

    #[test]
    fn cpu_fast_set_rounds_up_to_eight_words() {
        let mut gba = GameBoyAdvance {
            rom: vec![1, 2, 3, 4],
            ..GameBoyAdvance::default()
        };
        let destination = 0x0300_0020;
        gba.bios_call(0x0c, [crate::ROM_BASE, destination, 0x0100_0001], 0).unwrap();
        assert_eq!(&gba.iwram[0x20..0x40], &[1, 2, 3, 4].repeat(8));
        assert_eq!(gba.iwram[0x40], 0);
    }

    #[test]
    fn cpu_fast_set_reads_each_block_before_overwriting_an_overlapping_source() {
        let mut gba = GameBoyAdvance::default();
        let source = 0x0200_0000;
        for index in 0..8 {
            gba.write_ram_word(source + index * 4, index + 1).unwrap();
        }
        gba.bios_call(0x0c, [source, source + 4, 8], 0).unwrap();
        for index in 0..8 {
            assert_eq!(gba.read_ram_word(source + 4 + index * 4).unwrap(), index + 1);
        }
    }

    #[test]
    fn register_ram_reset_clears_only_selected_memory_and_keeps_stack_area() {
        let mut gba = GameBoyAdvance::default();
        gba.ewram.fill(1);
        gba.iwram.fill(2);
        gba.palette.fill(3);
        gba.vram.fill(4);
        gba.oam.fill(5);

        gba.bios_call(1, [0x0a, 0, 0], 0).unwrap();
        assert!(gba.ewram.iter().all(|&byte| byte == 1));
        assert!(gba.iwram[..IWRAM_SIZE - 0x200].iter().all(|&byte| byte == 0));
        assert!(gba.iwram[IWRAM_SIZE - 0x200..].iter().all(|&byte| byte == 2));
        assert!(gba.palette.iter().all(|&value| value == 3));
        assert!(gba.vram.iter().all(|&value| value == 0));
        assert!(gba.oam.iter().all(|&value| value == 5));
        assert_eq!(gba.display_control, 0x80);

        gba.bios_call(1, [0x15, 0, 0], 0).unwrap();
        assert!(gba.ewram.iter().all(|&byte| byte == 0));
        assert!(gba.palette.iter().all(|&value| value == 0));
        assert!(gba.oam.iter().all(|&value| value == 0));
    }
}
