pub const PI_BASE: u32 = 0x0460_0000;
pub const ROM_BASE: u32 = 0x1000_0000;
const SRAM_BASE: u32 = 0x0800_0000;
const SRAM_SIZE: usize = 32 * 1024;

pub struct CartridgeInterface {
    dram: u32,
    cartridge: u32,
    timing: [u32; 8],
    sram: Box<[u8]>,
    pub interrupt: bool,
}

impl Default for CartridgeInterface {
    fn default() -> Self {
        Self {
            dram: 0,
            cartridge: 0,
            timing: [0; 8],
            sram: vec![0xff; SRAM_SIZE].into_boxed_slice(),
            interrupt: false,
        }
    }
}

impl CartridgeInterface {
    pub fn reset(&mut self, header: &[u8]) {
        self.dram = 0;
        self.cartridge = 0;
        self.timing = [0; 8];
        self.interrupt = false;
        if let Some(timing) = header.get(..4) {
            self.timing[0] = u32::from(timing[3]);
            self.timing[1] = u32::from(timing[2]);
            self.timing[2] = u32::from(timing[1] & 0x0f);
            self.timing[3] = u32::from((timing[1] >> 4) & 3);
        }
    }

    pub fn read(&self, offset: u32) -> Option<u32> {
        match offset {
            0 => Some(self.dram),
            4 => Some(self.cartridge),
            8 | 0xc => Some(0x7f),
            0x10 => Some(u32::from(self.interrupt) << 3),
            0x14..=0x30 => Some(self.timing[((offset - 0x14) / 4) as usize]),
            _ => None,
        }
    }

    pub fn clear_sram(&mut self) {
        self.sram.fill(0xff);
    }

    fn transfer(&mut self, to_cartridge: bool, word: u32, rom: &[u8], ram: &mut [u8]) -> Result<(), String> {
        let length = ((word & 0x00ff_ffff) + 1) as usize;
        let address = self.dram as usize;
        let block = ram.get_mut(address..address + length)
            .ok_or_else(|| format!("DMA da PI fora da RDRAM: {address:#08x}"))?;
        if (SRAM_BASE..SRAM_BASE + SRAM_SIZE as u32).contains(&self.cartridge) {
            let address = (self.cartridge - SRAM_BASE) as usize;
            let storage = self.sram.get_mut(address..address + length)
                .ok_or_else(|| format!("DMA da PI fora da SRAM: {:#010x}", self.cartridge))?;
            if to_cartridge {
                storage.copy_from_slice(block);
            } else {
                block.copy_from_slice(storage);
            }
        } else if !to_cartridge {
            let source = self.cartridge.checked_sub(ROM_BASE)
                .and_then(|address| rom.get(address as usize..address as usize + length))
                .ok_or_else(|| format!("DMA da PI fora da ROM: {:#010x}", self.cartridge))?;
            block.copy_from_slice(source);
        } else {
            return Err(format!("destino DMA da PI não implementado: {:#010x}", self.cartridge));
        }
        self.dram = (self.dram + length as u32) & 0x00ff_ffff;
        self.cartridge = self.cartridge.wrapping_add(length as u32);
        self.interrupt = true;
        Ok(())
    }

    pub fn write(&mut self, offset: u32, word: u32, rom: &[u8], ram: &mut [u8]) -> Result<(), String> {
        match offset {
            0 => self.dram = word & 0x00ff_fffe,
            4 => self.cartridge = word & !1,
            8 | 0xc => self.transfer(offset == 8, word, rom, ram)?,
            0x10 => {
                if word & 2 != 0 {
                    self.interrupt = false;
                }
            }
            0x14..=0x30 => {
                let index = ((offset - 0x14) / 4) as usize;
                self.timing[index] = word & [0xff, 0xff, 0x0f, 3][index % 4];
            }
            _ => return Err(format!("registrador de escrita PI não implementado: {offset:#04x}")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_dma_copies_sram_in_both_directions_and_preserves_it_on_reset() {
        let mut pi = CartridgeInterface::default();
        let mut ram = [0; 16];
        ram[..8].copy_from_slice(b"testdata");
        pi.write(4, SRAM_BASE, &[], &mut ram).unwrap();
        pi.write(8, 7, &[], &mut ram).unwrap();
        assert_eq!(pi.read(0x10), Some(8));
        pi.reset(&[]);
        pi.write(0, 8, &[], &mut ram).unwrap();
        pi.write(4, SRAM_BASE, &[], &mut ram).unwrap();
        pi.write(0xc, 7, &[], &mut ram).unwrap();
        assert_eq!(&ram[8..], b"testdata");
    }
}
