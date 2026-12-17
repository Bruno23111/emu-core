const IE: u32 = 0x0400_0200;
const IF: u32 = 0x0400_0202;
const IME: u32 = 0x0400_0208;
const INTERRUPT_MASK: u16 = 0x3fff;
pub(super) const DMA0_IRQ: u16 = 1 << 8;

#[derive(Default)]
pub(super) struct Interrupts {
    enable: u16,
    pending: u16,
    master_enable: u16,
}

impl Interrupts {
    pub(super) fn read(&self, address: u32) -> Option<u16> {
        match address {
            IE => Some(self.enable),
            IF => Some(self.pending),
            IME => Some(self.master_enable),
            0x0400_020a => Some(0),
            _ => None,
        }
    }

    pub(super) fn write(&mut self, address: u32, value: u16, mask: u16) -> bool {
        match address {
            IE => self.enable = ((self.enable & !mask) | (value & mask)) & INTERRUPT_MASK,
            IF => self.pending &= !(value & mask),
            IME => self.master_enable = ((self.master_enable & !mask) | (value & mask)) & 1,
            0x0400_020a => {}
            _ => return false,
        }
        true
    }

    pub(super) fn request(&mut self, flags: u16) {
        self.pending |= flags & INTERRUPT_MASK;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GameBoyAdvance;

    #[test]
    fn io_access_masks_interrupt_registers_and_acknowledges_only_written_flags() {
        let mut gba = GameBoyAdvance::default();
        gba.write_halfword(IE, 0xffff).unwrap();
        gba.write_data_word(IME, 0xffff_ffff).unwrap();
        assert_eq!(gba.read_halfword(IE).unwrap(), 0x3fff);
        assert_eq!(gba.read_data_word(IME).unwrap(), 1);
        gba.write_byte(IME + 1, 0).unwrap();
        assert_eq!(gba.read_byte(IME).unwrap(), 1);

        gba.interrupts.request((DMA0_IRQ << 3) | 1);
        gba.write_byte(IF + 1, 1 << 3).unwrap();
        assert_eq!(gba.read_halfword(IF).unwrap(), 1);
        gba.write_halfword(IF, 0).unwrap();
        assert_eq!(gba.read_halfword(IF).unwrap(), 1);
        gba.write_halfword(IF, 1).unwrap();
        assert_eq!(gba.read_halfword(IF).unwrap(), 0);
    }
}
