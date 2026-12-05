use std::collections::VecDeque;

use crate::memory_card::MemoryCard;

#[derive(Clone, Copy, Default)]
enum Transfer {
    #[default]
    Select,
    Command,
    Header,
    ButtonsLow,
    ButtonsHigh,
    MemoryCard,
    Finished,
}

#[derive(Default)]
pub(crate) struct Joy {
    pub(crate) memory_card: Option<MemoryCard>,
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
            *self = Self {
                buttons: self.buttons,
                memory_card: self.memory_card.take(),
                ..Self::default()
            };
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
        let (reply, next, ack) = if self.control & 0x2002 != 2 {
            (0xff, Transfer::Select, false)
        } else {
            match self.transfer {
                Transfer::Select if command == 0x81 && self.memory_card.is_some() => {
                    self.memory_card.as_mut().unwrap().select();
                    (0xff, Transfer::MemoryCard, true)
                }
                Transfer::MemoryCard => {
                    let (reply, ack) = self.memory_card.as_mut().unwrap().exchange(command);
                    let next = if ack { Transfer::MemoryCard } else { Transfer::Finished };
                    (reply, next, ack)
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn transact(joy: &mut Joy, bytes: &[u8]) -> Vec<(u8, bool)> {
        joy.write(10, 2, 0x1001).unwrap();
        joy.write(10, 2, 0x1003).unwrap();
        bytes
            .iter()
            .map(|&byte| {
                joy.write(10, 2, 0x1013).unwrap();
                joy.write(0, 1, u32::from(byte)).unwrap();
                let mut irq = false;
                for _ in 0..256 {
                    irq |= joy.tick();
                }
                (joy.read(0, 1).unwrap() as u8, irq)
            })
            .collect()
    }

    #[test]
    fn memory_card_saves_through_sio_and_survives_reset_and_reopen() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let directory = std::env::temp_dir().join(format!("emu-ps1-card-{}-{nonce}", std::process::id()));
        let path = directory.join("slot1.mcr");
        let mut joy = Joy { memory_card: Some(MemoryCard::open(&path).unwrap()), ..Joy::default() };

        let image = fs::read(&path).unwrap();
        assert_eq!(image.len(), 128 * 1024);
        assert_eq!(&image[..2], b"MC");
        assert!(matches!(MemoryCard::open(&path), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock));

        let id = transact(&mut joy, &[0x81, 0x53, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&id[..4], &[(0xff, true), (8, true), (0x5a, true), (0x5d, true)]);
        assert_eq!(&id[4..], &[(0x5c, true), (0x5d, true), (4, true), (0, true), (0, true), (0x80, false)]);

        let data: [u8; 128] = std::array::from_fn(|index| index as u8);
        let mut write = vec![0x81, 0x57, 0, 0, 3, 0xff];
        write.extend(data);
        write.extend([0, 0, 0, 0]);
        assert_eq!(transact(&mut joy, &write).last(), Some(&(0x4e, false)));
        assert_eq!(fs::read(&path).unwrap(), image);
        write[134] = 0xfc;
        assert_eq!(transact(&mut joy, &write[..137]).last(), Some(&(0x5d, true)));
        joy.write(10, 2, 1 << 6).unwrap();
        assert_eq!(fs::read(&path).unwrap(), image);
        assert_eq!(transact(&mut joy, &write).last(), Some(&(0x47, false)));

        let mut read = vec![0x81, 0x52, 0, 0, 3, 0xff];
        read.resize(140, 0);
        let reply = transact(&mut joy, &read);
        assert_eq!(reply[1], (0, true));
        assert_eq!(&reply[6..10], &[(0x5c, true), (0x5d, true), (3, true), (0xff, true)]);
        assert_eq!(reply[138..], [(0xfc, true), (0x47, false)]);
        assert!(reply[10..138].iter().copied().eq(data.map(|byte| (byte, true))));

        drop(joy);
        let mut joy = Joy { memory_card: Some(MemoryCard::open(&path).unwrap()), ..Joy::default() };
        assert_eq!(transact(&mut joy, &read)[2..], reply[2..]);
        assert_eq!(
            transact(&mut joy, &[1, 0x42, 0, 0, 0]),
            [(0xff, true), (0x41, true), (0x5a, true), (0xff, true), (0xff, false)],
        );
        drop(joy);
        fs::remove_dir_all(directory).unwrap();
    }
}
