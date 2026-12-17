const BASE: u32 = 0x0400_0100;
const START: u16 = 0x80;
const IRQ: u16 = 0x40;
const CASCADE: u16 = 0x04;
const PERIOD: u32 = 0x1_0000;

#[derive(Default)]
pub(super) struct Timers([Timer; 4]);

#[derive(Default)]
struct Timer {
    reload: u16,
    counter: u16,
    control: u16,
    remainder: u32,
}

impl Timers {
    pub(super) fn read(&self, address: u32) -> Option<u16> {
        let offset = address.wrapping_sub(BASE);
        let timer = self.0.get((offset / 4) as usize)?;
        Some(if offset & 2 == 0 { timer.counter } else { timer.control })
    }

    pub(super) fn write(&mut self, address: u32, value: u16, mask: u16) -> bool {
        let offset = address.wrapping_sub(BASE);
        let index = (offset / 4) as usize;
        let Some(timer) = self.0.get_mut(index) else {
            return false;
        };
        if offset & 2 == 0 {
            timer.reload = (timer.reload & !mask) | (value & mask);
        } else {
            let writable = if index == 0 { 0xc3 } else { 0xc7 };
            let previous = timer.control;
            timer.control = ((previous & !mask) | (value & mask)) & writable;
            if previous & START == 0 && timer.control & START != 0 {
                timer.counter = timer.reload;
            }
            if (previous ^ timer.control) & (START | CASCADE | 3) != 0 {
                timer.remainder = 0;
            }
        }
        true
    }

    pub(super) fn advance(&mut self, clocks: u32) -> u16 {
        let mut requests = 0;
        let mut overflows = 0;
        for (index, timer) in self.0.iter_mut().enumerate() {
            if timer.control & START == 0 {
                overflows = 0;
                continue;
            }
            let ticks = if timer.control & CASCADE != 0 {
                overflows
            } else {
                let divisor = [1, 64, 256, 1024][(timer.control & 3) as usize];
                let elapsed = timer.remainder + clocks;
                timer.remainder = elapsed % divisor;
                elapsed / divisor
            };
            let until_overflow = PERIOD - u32::from(timer.counter);
            if ticks < until_overflow {
                timer.counter += ticks as u16;
                overflows = 0;
                continue;
            }

            let remaining = ticks - until_overflow;
            let reload_period = PERIOD - u32::from(timer.reload);
            overflows = 1 + remaining / reload_period;
            timer.counter = timer.reload + (remaining % reload_period) as u16;
            if timer.control & IRQ != 0 {
                requests |= 1 << (3 + index);
            }
        }
        requests
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GameBoyAdvance;

    #[test]
    fn timer_registers_prescale_reload_cascade_and_request_interrupts() {
        let mut gba = GameBoyAdvance::default();
        gba.write_data_word(BASE, 0x00c5_fffe).unwrap();
        gba.write_data_word(BASE + 4, 0x00c4_ffff).unwrap();
        assert_eq!(gba.read_data_word(BASE).unwrap(), 0x00c1_fffe);
        assert_eq!(gba.timers.advance(127), 0);
        assert_eq!(gba.read_halfword(BASE).unwrap(), 0xffff);
        assert_eq!(gba.timers.advance(1), 0x18);
        assert_eq!(gba.read_halfword(BASE).unwrap(), 0xfffe);
        assert_eq!(gba.read_halfword(BASE + 4).unwrap(), 0xffff);

        gba.write_byte(BASE + 2, 0).unwrap();
        assert_eq!(gba.timers.advance(256), 0);
        assert_eq!(gba.read_halfword(BASE).unwrap(), 0xfffe);
    }
}
