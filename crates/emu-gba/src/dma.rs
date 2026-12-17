use super::{interrupts::DMA0_IRQ, GameBoyAdvance};

const DMA_BASE: u32 = 0x0400_00b0;
const REGISTER_BYTES: u32 = 12;
const DMA_END: u32 = DMA_BASE + 4 * REGISTER_BYTES;
const ENABLE: u16 = 1 << 15;

#[derive(Default)]
pub(super) struct DmaChannel {
    source: u32,
    destination: u32,
    count: u16,
    control: u16,
}

impl GameBoyAdvance {
    pub(super) fn read_dma(&self, address: u32) -> Option<u16> {
        if !(DMA_BASE..DMA_END).contains(&address) {
            return None;
        }
        let offset = address - DMA_BASE;
        // Write-only registers use zero until the bus latch is modeled.
        Some(if offset % REGISTER_BYTES == 10 {
            self.dma[(offset / REGISTER_BYTES) as usize].control
        } else {
            0
        })
    }

    pub(super) fn write_dma(&mut self, address: u32, value: u16) -> Result<bool, String> {
        if !(DMA_BASE..DMA_END).contains(&address) || address & 1 != 0 {
            return Ok(false);
        }
        let offset = address - DMA_BASE;
        let index = (offset / REGISTER_BYTES) as usize;
        let channel = &mut self.dma[index];
        let source_mask = if index == 0 { 0x07ff_ffff } else { 0x0fff_ffff };
        let destination_mask = if index == 3 { 0x0fff_ffff } else { 0x07ff_ffff };
        match offset % REGISTER_BYTES {
            0 => channel.source = (channel.source & 0x0fff_0000) | u32::from(value),
            2 => channel.source = ((channel.source & 0xffff) | (u32::from(value) << 16)) & source_mask,
            4 => channel.destination = (channel.destination & 0x0fff_0000) | u32::from(value),
            6 => channel.destination = ((channel.destination & 0xffff) | (u32::from(value) << 16)) & destination_mask,
            8 => channel.count = value & if index == 3 { 0xffff } else { 0x3fff },
            10 => {
                let previous = channel.control;
                channel.control = value & if index == 3 { 0xffe0 } else { 0xf7e0 };
                if previous & ENABLE == 0 && value & ENABLE != 0 {
                    let sound_fifo = matches!(index, 1 | 2)
                        && channel.control & 0x3000 == 0x3000
                        && matches!(channel.destination & !3, 0x0400_00a0 | 0x0400_00a4);
                    // Audio DMA is armed here. FIFO requests require audio emulation.
                    if !sound_fifo {
                        self.run_immediate_dma(index, source_mask, destination_mask)?;
                    }
                }
            }
            _ => unreachable!("invalid DMA halfword address"),
        }
        Ok(true)
    }

    fn run_immediate_dma(
        &mut self, index: usize, source_mask: u32, destination_mask: u32,
    ) -> Result<(), String> {
        let channel = &self.dma[index];
        let control = channel.control;
        if control & 0x3800 != 0 {
            return Err(format!("GBA: modo de DMA {index} não suportado (controle {control:#06x})."));
        }
        let width: u32 = if control & 0x0400 == 0 { 2 } else { 4 };
        let source_step = match (control >> 7) & 3 {
            0 => width,
            1 => width.wrapping_neg(),
            2 => 0,
            _ => return Err(format!("GBA: modo de endereço de origem inválido no DMA {index}.")),
        };
        let destination_step = match (control >> 5) & 3 {
            1 => width.wrapping_neg(),
            2 => 0,
            _ => width,
        };
        let count = match channel.count {
            0 if index == 3 => 0x1_0000,
            0 => 0x4000,
            count => u32::from(count),
        };
        let mut source = channel.source & !(width - 1);
        let mut destination = channel.destination & !(width - 1);

        for _ in 0..count {
            if !matches!(destination >> 24, 0x02 | 0x03 | 0x05..=0x07) {
                return Err(format!("GBA: destino de DMA {index} não suportado em {destination:#010x}."));
            }
            if width == 4 {
                let value = self.read_data_word(source)?;
                self.write_data_word(destination, value)?;
            } else {
                let value = self.read_halfword(source)?;
                self.write_halfword(destination, value as u16)?;
            }
            source = source.wrapping_add(source_step) & source_mask;
            destination = destination.wrapping_add(destination_step) & destination_mask;
        }
        self.dma[index].control &= !ENABLE;
        if control & 0x4000 != 0 {
            self.interrupts.request(DMA0_IRQ << index);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ROM_BASE;

    const DMA3_SOURCE: u32 = DMA_BASE + 3 * REGISTER_BYTES;
    const DMA3_COUNT: u32 = DMA3_SOURCE + 8;
    const DMA3_CONTROL: u32 = DMA3_COUNT + 2;

    #[test]
    fn copies_words_from_rom_and_clears_enable_on_completion() {
        let mut gba = GameBoyAdvance {
            rom: vec![1, 2, 3, 4, 5, 6, 7, 8],
            ..GameBoyAdvance::default()
        };
        let destination = 0x0300_0100;
        gba.write_data_word(DMA3_SOURCE, ROM_BASE + 1).unwrap();
        gba.write_data_word(DMA3_SOURCE + 4, destination + 2).unwrap();
        gba.write_data_word(DMA3_COUNT, 0xc400_0002).unwrap();

        assert_eq!(gba.read_ram_word(destination).unwrap(), 0x0403_0201);
        assert_eq!(gba.read_ram_word(destination + 4).unwrap(), 0x0807_0605);
        assert_eq!(gba.read_data_word(DMA3_COUNT).unwrap(), 0x4400_0000);
        assert_eq!(gba.read_halfword(0x0400_0202).unwrap(), u32::from(DMA0_IRQ << 3));
    }

    #[test]
    fn fills_video_ram_from_a_fixed_halfword_source() {
        let mut gba = GameBoyAdvance::default();
        let source = 0x0300_0020;
        let destination = crate::VRAM_BASE;
        gba.write_halfword(source, 0x001f).unwrap();
        gba.write_data_word(DMA3_SOURCE, source).unwrap();
        gba.write_data_word(DMA3_SOURCE + 4, destination).unwrap();
        gba.write_halfword(DMA3_COUNT, 3).unwrap();
        gba.write_halfword(DMA3_CONTROL, 0x8100).unwrap();

        assert_eq!(&gba.vram[..4], &[0x001f, 0x001f, 0x001f, 0]);
    }
}
