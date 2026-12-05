pub const SI_BASE: u32 = 0x0480_0000;
pub const PIF_RAM: u32 = 0x1fc0_07c0;
const SIZE: usize = 64;

pub struct Serial {
    pub pif: [u8; SIZE],
    dram: u32,
    controller: [u8; 4],
    pub interrupt: bool,
}

impl Default for Serial {
    fn default() -> Self {
        Self {
            pif: [0; SIZE],
            dram: 0,
            controller: [0; 4],
            interrupt: false,
        }
    }
}

impl Serial {
    pub fn read(&self, offset: u32) -> Option<u32> {
        match offset {
            0 => Some(self.dram),
            0x18 => Some(u32::from(self.interrupt) << 12),
            _ => None,
        }
    }

    pub fn write(&mut self, offset: u32, word: u32, ram: &mut [u8]) -> Result<(), String> {
        match offset {
            0 => self.dram = word & 0x00ff_fff8,
            4 | 0x10 => {
                if word & 0x1fff_fffc != PIF_RAM {
                    return Err(format!("endereço de DMA da SI não implementado: {word:#010x}"));
                }
                let address = self.dram as usize;
                let block = ram.get_mut(address..address + SIZE)
                    .ok_or_else(|| format!("DMA da SI fora da RDRAM: {address:#08x}"))?;
                if offset == 0x10 {
                    self.pif.copy_from_slice(block);
                } else {
                    self.process();
                    block.copy_from_slice(&self.pif);
                }
                self.interrupt = true;
            }
            0x18 => self.interrupt = false,
            _ => return Err(format!("registrador de escrita SI não implementado: {offset:#04x}")),
        }
        Ok(())
    }

    pub fn set_controller(&mut self, buttons: u16, stick: [i8; 2]) {
        let [high, low] = buttons.to_be_bytes();
        self.controller = [high, low, stick[0] as u8, stick[1] as u8];
    }

    fn process(&mut self) {
        if self.pif[63] & 1 == 0 {
            return;
        }
        let mut offset = 0;
        let mut channel = 0;
        while offset < 63 {
            match self.pif[offset] {
                0xfe => break,
                0x00 | 0xfd => {
                    channel += 1;
                    offset += 1;
                }
                0xff => offset += 1,
                tx => {
                    if offset + 1 >= 63 {
                        break;
                    }
                    let rx = self.pif[offset + 1];
                    let tx_len = usize::from(tx & 0x3f);
                    let rx_len = usize::from(rx & 0x3f);
                    let response_start = offset + 2 + tx_len;
                    let end = response_start + rx_len;
                    if end > 63 || tx_len == 0 {
                        break;
                    }
                    let command = self.pif[offset + 2];
                    let response: Option<&[u8]> = if channel == 0 {
                        match command {
                            0 | 0xff => Some(&[0x05, 0, 0x02]),
                            1 => Some(&self.controller),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(response) = response.filter(|response| response.len() <= rx_len) {
                        self.pif[response_start..response_start + response.len()].copy_from_slice(response);
                        self.pif[offset + 1] = (rx & 0x3f) | (u8::from(response.len() != rx_len) << 6);
                    } else {
                        self.pif[offset + 1] = (rx & 0x3f) | 0x80;
                    }
                    channel += 1;
                    offset = end;
                }
            }
        }
        self.pif[63] &= !1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn si_dma_returns_controller_buttons_and_signed_stick() {
        let mut serial = Serial::default();
        let mut ram = [0; SIZE];
        ram[..8].copy_from_slice(&[1, 4, 1, 0xff, 0xff, 0xff, 0xff, 0xfe]);
        ram[63] = 1;
        serial.set_controller(0x9000, [-80, 80]);
        serial.write(0x10, PIF_RAM, &mut ram).unwrap();
        serial.write(0x18, 0, &mut ram).unwrap();
        assert_eq!(serial.read(0x18), Some(0));
        serial.write(4, PIF_RAM, &mut ram).unwrap();
        assert_eq!(&ram[3..7], &[0x90, 0, (-80_i8) as u8, 80]);
        assert_eq!(ram[63], 0);
        assert_eq!(serial.read(0x18), Some(1 << 12));
    }
}
