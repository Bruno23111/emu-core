use std::collections::VecDeque;

#[derive(Clone, Copy, Default)]
enum Transfer {
    #[default]
    Select,
    Command,
    Header,
    ButtonsLow,
    ButtonsHigh,
    Finished,
}

#[derive(Default)]
pub(crate) struct Joy {
    mode: u16,
    control: u16,
    baud: u16,
    buttons: u16,
    response: VecDeque<u8>,
    transfer: Transfer,
    pending: Option<(u32, u8, bool)>,
    ack_delay: u16,
    ack_pulse: u8,
    irq_pending: bool,
}

impl Joy {
    pub fn set_buttons(&mut self, pressed: u16) {
        self.buttons = pressed;
    }

    pub fn read(&mut self, offset: u32, width: usize) -> Option<u32> {
        match (offset, width) {
            (0, 1) => Some(u32::from(self.response.pop_front().unwrap_or(0xff))),
            (0, 2 | 4) => Some(u32::from_le_bytes(std::array::from_fn(|index| {
                if index < width { self.response.pop_front().unwrap_or(0xff) } else { 0 }
            }))),
            (4, 2 | 4) => Some(u32::from(self.pending.is_none()) * 0x05
                | (u32::from(!self.response.is_empty()) << 1)
                | (u32::from(self.ack_pulse != 0) << 7)
                | (u32::from(self.irq_pending) << 9)),
            (8, 2) => Some(u32::from(self.mode)),
            (8, 4) => Some(u32::from(self.mode) | (u32::from(self.control) << 16)),
            (10, 2) => Some(u32::from(self.control)),
            (14, 2) => Some(u32::from(self.baud)),
            _ => None,
        }
    }

    pub fn write(&mut self, offset: u32, width: usize, value: u32) -> Option<()> {
        match (offset, width) {
            (0, 1 | 2 | 4) => self.send(value as u8),
            (8, 2) => self.mode = value as u16,
            (8, 4) => {
                self.mode = value as u16;
                self.write_control((value >> 16) as u16);
            }
            (10, 2) => self.write_control(value as u16),
            (14, 2) => self.baud = value as u16,
            _ => return None,
        }
        Some(())
    }

    #[inline]
    pub fn tick(&mut self) -> bool {
        self.ack_pulse = self.ack_pulse.saturating_sub(1);
        if let Some((clocks, byte, ack)) = self.pending {
            if clocks > 1 {
                self.pending = Some((clocks - 1, byte, ack));
            } else {
                self.pending = None;
                if self.response.len() < 8 {
                    self.response.push_back(byte);
                }
                if ack {
                    // The pad asserts /ACK after the serial byte has arrived.
                    self.ack_delay = 128;
                }
            }
        }
        if self.ack_delay == 0 {
            return false;
        }
        self.ack_delay -= 1;
        if self.ack_delay != 0 {
            return false;
        }
        self.ack_pulse = 32;
        if self.control & (1 << 12) != 0 && !self.irq_pending {
            self.irq_pending = true;
            return true;
        }
        false
    }

    fn write_control(&mut self, value: u16) {
        if value & (1 << 6) != 0 {
            *self = Self { buttons: self.buttons, ..Self::default() };
            return;
        }
        if value & (1 << 4) != 0 {
            self.irq_pending = false;
        }
        if value & 2 == 0 || (self.control ^ value) & (1 << 13) != 0 {
            self.transfer = Transfer::Select;
            self.pending = None;
            self.ack_delay = 0;
            self.ack_pulse = 0;
        }
        self.control = value & !0x50;
    }

    fn send(&mut self, command: u8) {
        if self.control & 1 == 0 || self.pending.is_some() {
            return;
        }
        // Only the first port has a digital pad; the memory card is absent.
        let (reply, next, ack) = if self.control & 0x2002 != 2 {
            (0xff, Transfer::Select, false)
        } else {
            match self.transfer {
                Transfer::Select if command == 1 => (0xff, Transfer::Command, true),
                Transfer::Command if command == 0x42 => (0x41, Transfer::Header, true),
                Transfer::Header => (0x5a, Transfer::ButtonsLow, true),
                Transfer::ButtonsLow => (!self.buttons as u8, Transfer::ButtonsHigh, true),
                Transfer::ButtonsHigh => ((!self.buttons >> 8) as u8, Transfer::Finished, false),
                _ => (0xff, Transfer::Finished, false),
            }
        };
        self.transfer = next;
        let clocks = (u32::from(self.baud) * 8).max(64);
        self.pending = Some((clocks, reply, ack));
    }
}
