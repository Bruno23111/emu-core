use crate::disc::Disc;
use std::collections::VecDeque;

const SECTOR_INTERVAL: u32 = 451_584;
const COMMAND_DELAY: u32 = 0x5000;
const COMPLETION_DELAY: u32 = 0x10000;

struct Reply {
    code: u8,
    clocks_left: u32,
    bytes: Vec<u8>,
}

pub(crate) struct CdRom {
    disc: Option<Disc>,
    index: u8,
    parameters: Vec<u8>,
    responses: VecDeque<u8>,
    replies: VecDeque<Reply>,
    irq_enable: u8,
    irq_flags: u8,
    mode: u8,
    location: u32,
    head: u32,
    next_sector: Option<u32>,
    countdown: u32,
    sector: Vec<u8>,
    sector_pending: bool,
    data: VecDeque<u8>,
}

impl CdRom {
    pub fn new() -> Self {
        Self {
            disc: None,
            index: 0,
            parameters: Vec::new(),
            responses: VecDeque::new(),
            replies: VecDeque::new(),
            irq_enable: 0,
            irq_flags: 0,
            mode: 0,
            location: 0,
            head: 0,
            next_sector: None,
            countdown: 0,
            sector: Vec::new(),
            sector_pending: false,
            data: VecDeque::new(),
        }
    }

    pub fn insert(&mut self, disc: Disc) {
        *self = Self::new();
        self.disc = Some(disc);
    }

    pub fn irq(&self) -> bool {
        self.irq_flags & self.irq_enable != 0
    }

    pub fn read(&mut self, register: u32) -> u8 {
        match register {
            0 => {
                self.index
                    | (u8::from(self.parameters.is_empty()) << 3)
                    | (u8::from(self.parameters.len() < 16) << 4)
                    | (u8::from(!self.responses.is_empty()) << 5)
                    | (u8::from(!self.data.is_empty()) << 6)
            }
            1 => self.responses.pop_front().unwrap_or(0),
            2 => self.data.pop_front().unwrap_or(0),
            3 if self.index & 1 == 0 => self.irq_enable | 0xe0,
            3 => self.irq_flags | 0xe0,
            _ => unreachable!(),
        }
    }

    pub fn write(&mut self, register: u32, value: u8) {
        match (register, self.index) {
            (0, _) => self.index = value & 3,
            (1, 0) => self.command(value),
            (2, 0) if self.parameters.len() < 16 => self.parameters.push(value),
            (2, 1) => self.irq_enable = value & 0x1f,
            (3, 0) if value & 0x80 == 0 => self.data.clear(),
            (3, 0) if self.sector_pending => {
                self.data.clear();
                self.data.extend(self.sector.iter().copied());
                self.sector_pending = false;
            }
            (3, 1) => {
                self.irq_flags &= !(value & 0x1f);
                if value & 0x40 != 0 {
                    self.parameters.clear();
                }
            }
            _ => {}
        }
    }

    pub fn data_bytes(&self) -> usize {
        self.data.len()
    }

    pub fn take_word(&mut self) -> Option<u32> {
        if self.data.len() < 4 {
            return None;
        }
        let mut bytes = [0; 4];
        for byte in &mut bytes {
            *byte = self.read(2);
        }
        Some(u32::from_le_bytes(bytes))
    }

    #[inline]
    pub fn tick(&mut self) -> bool {
        let reply_due = if let Some(reply) = self.replies.front_mut() {
            reply.clocks_left = reply.clocks_left.saturating_sub(1);
            reply.clocks_left == 0 && self.irq_flags == 0
        } else {
            false
        };
        let sector = if let Some(lba) = self.next_sector {
            if self.countdown == 0 {
                (self.irq_flags == 0).then_some(lba)
            } else {
                self.countdown -= 1;
                None
            }
        } else {
            None
        };
        if !reply_due && sector.is_none() {
            return false;
        }
        let irq = self.irq();
        if reply_due {
            self.publish_reply();
        }
        if let Some(lba) = sector {
            if self.irq_flags == 0 {
                self.read_sector(lba);
            }
        }
        !irq && self.irq()
    }

    #[inline(never)]
    fn read_sector(&mut self, lba: u32) {
        let result = self.disc.as_mut().map(|disc| disc.read_raw_sector(lba));
        match result {
            Some(Ok(raw)) => {
                self.head = lba;
                self.next_sector = lba.checked_add(1);
                self.countdown = self.sector_interval();
                // Real-time Mode 2 audio goes to the XA decoder instead of
                // the CPU's sector FIFO, even when audio playback is muted.
                if self.mode & 0x40 != 0 && raw[15] == 2 && raw[18] & 0x44 == 0x44 {
                    return;
                }
                let payload = if self.mode & 0x20 != 0 {
                    &raw[12..]
                } else if raw[15] == 2 {
                    &raw[24..2072]
                } else {
                    &raw[16..2064]
                };
                self.sector.clear();
                self.sector.extend_from_slice(payload);
                self.sector_pending = true;
                self.reply(1, &[self.status()]);
            }
            _ => {
                self.next_sector = None;
                self.error(0x80);
            }
        }
    }

    fn status(&self) -> u8 {
        match (&self.disc, self.next_sector) {
            (None, _) => 0x10,
            (Some(_), None) => 0x02,
            (Some(_), Some(_)) => 0x22,
        }
    }

    fn sector_interval(&self) -> u32 {
        if self.mode & 0x80 != 0 { SECTOR_INTERVAL / 2 } else { SECTOR_INTERVAL }
    }

    fn publish_reply(&mut self) {
        if self.irq_flags == 0 && self.replies.front().is_some_and(|reply| reply.clocks_left == 0) {
            if let Some(reply) = self.replies.pop_front() {
                self.responses = reply.bytes.into();
                self.irq_flags = reply.code;
            }
        }
    }

    fn reply(&mut self, code: u8, bytes: &[u8]) {
        let clocks_left = match code {
            1 => 0, // Sector arrival was already timed by the read engine.
            2 => COMPLETION_DELAY,
            _ => COMMAND_DELAY,
        };
        self.replies.push_back(Reply { code, clocks_left, bytes: bytes.to_vec() });
        self.publish_reply();
    }

    fn error(&mut self, reason: u8) {
        self.reply(5, &[self.status() | 1, reason]);
    }

    fn command(&mut self, command: u8) {
        let params = std::mem::take(&mut self.parameters);
        // A new command replaces pending responses from the previous operation.
        self.replies.clear();
        let status = self.status();
        match (command, params.as_slice()) {
            (0x01, []) => self.reply(3, &[status]),
            (0x02, [min, sec, frame]) => {
                let lba = (|| {
                    let (min, sec, frame) = (from_bcd(*min)?, from_bcd(*sec)?, from_bcd(*frame)?);
                    if sec >= 60 || frame >= 75 { return None; }
                    ((min * 60 + sec) * 75 + frame).checked_sub(150)
                })();
                if let Some(lba) = lba {
                    self.location = lba;
                    self.reply(3, &[status]);
                } else {
                    self.error(0x10);
                }
            }
            (0x06 | 0x1b, []) if self.disc.is_some() => {
                self.next_sector = Some(self.location);
                self.countdown = self.sector_interval();
                self.reply(3, &[status]);
            }
            (0x08 | 0x09 | 0x0a, []) => {
                self.next_sector = None;
                if command == 0x0a {
                    self.mode = 0;
                    self.location = 0;
                    self.head = 0;
                    self.sector.clear();
                    self.sector_pending = false;
                    self.data.clear();
                }
                self.reply(3, &[status]);
                self.reply(2, &[self.status()]);
            }
            // CD audio is not routed to the SPU yet. The drive still acknowledges mute commands.
            (0x0b | 0x0c, []) => self.reply(3, &[status]),
            (0x0e, [mode]) => {
                self.mode = *mode;
                self.reply(3, &[status]);
            }
            (0x0f, []) => self.reply(3, &[status, self.mode, 0, 0, 0]),
            (0x11, []) if self.disc.is_some() => {
                let [min, sec, frame] = sector_msf(self.head);
                let [abs_min, abs_sec, abs_frame] = sector_msf(self.head.saturating_add(150));
                self.reply(3, &[1, 1, min, sec, frame, abs_min, abs_sec, abs_frame]);
            }
            (0x13, []) if self.disc.is_some() => self.reply(3, &[status, 1, 1]),
            (0x14, [track]) if self.disc.is_some() && matches!(track, 0 | 1) => {
                let frames = if *track == 0 {
                    self.disc.as_ref().unwrap().sector_count().saturating_add(150)
                } else {
                    150
                };
                self.reply(3, &[status, bcd(frames / 4500), bcd(frames / 75 % 60)]);
            }
            (0x15 | 0x16, []) if self.disc.is_some() => {
                self.next_sector = None;
                self.head = self.location;
                self.reply(3, &[status]);
                self.reply(2, &[self.status()]);
            }
            (0x19, [0x20]) => self.reply(3, &[0x94, 0x09, 0x19, 0xc0]),
            (0x1a, []) => {
                self.reply(3, &[status]);
                let region = self.disc.as_mut().and_then(Disc::license_region);
                if let Some(region) = region {
                    self.reply(2, &[0x02, 0, 0x20, 0, b'S', b'C', b'E', region]);
                } else {
                    self.reply(5, &[status | 0x08, 0x80, 0, 0, 0, 0, 0, 0]);
                }
            }
            _ if self.disc.is_none() && matches!(command, 0x06 | 0x13..=0x16 | 0x1b) => self.error(0x80),
            _ => self.error(0x40),
        }
    }
}

fn sector_msf(sector: u32) -> [u8; 3] {
    [bcd(sector / 4500), bcd(sector / 75 % 60), bcd(sector % 75)]
}

fn from_bcd(value: u8) -> Option<u32> {
    let (high, low) = (value >> 4, value & 15);
    (high < 10 && low < 10).then_some(u32::from(high) * 10 + u32::from(low))
}

fn bcd(value: u32) -> u8 {
    let value = value.min(99) as u8;
    ((value / 10) << 4) | (value % 10)
}
