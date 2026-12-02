use super::RAM_WORDS;

const MAX_LEVEL: i32 = 0x7fff;
const BLOCK_SAMPLES: usize = 28;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Off,
    Attack,
    Decay,
    Sustain,
    Release,
}

pub(super) struct Voice {
    phase: Phase,
    level: i32,
    envelope_ticks: u32,
    address: usize,
    repeat_address: usize,
    position: usize,
    fraction: u32,
    flags: u8,
    block: [i16; BLOCK_SAMPLES],
    previous: i32,
    predictor: [i32; 2],
}

impl Voice {
    pub fn new() -> Self {
        Self {
            phase: Phase::Off,
            level: 0,
            envelope_ticks: 0,
            address: 0,
            repeat_address: 0,
            position: BLOCK_SAMPLES,
            fraction: 0,
            flags: 0,
            block: [0; BLOCK_SAMPLES],
            previous: 0,
            predictor: [0; 2],
        }
    }

    pub fn key_on(&mut self, start: u16, repeat: u16) {
        *self = Self::new();
        self.phase = Phase::Attack;
        self.address = usize::from(start) * 4;
        self.repeat_address = usize::from(repeat) * 4;
    }

    pub fn key_off(&mut self) {
        if self.phase != Phase::Off {
            self.set_phase(Phase::Release);
        }
    }

    pub fn level(&self) -> u16 {
        self.level as u16
    }

    pub fn set_level(&mut self, level: u16) {
        self.level = i32::from(level.min(MAX_LEVEL as u16));
    }

    pub fn repeat(&self) -> u16 {
        (self.repeat_address / 4) as u16
    }

    pub fn set_repeat(&mut self, address: u16) {
        self.repeat_address = usize::from(address) * 4;
    }

    /// Return the mono sample, loop-end flag and block address read on this tick.
    pub fn sample(&mut self, ram: &[u16], adsr: [u16; 2], pitch: u32) -> (i32, bool, Option<usize>) {
        if self.phase == Phase::Off {
            return (0, false, None);
        }

        let mut ended = false;
        let mut block_read = None;
        if self.position == BLOCK_SAMPLES {
            if self.flags & 1 != 0 {
                ended = true;
                if self.flags & 2 == 0 {
                    self.level = 0;
                    self.set_phase(Phase::Off);
                    return (0, ended, None);
                }
                self.address = self.repeat_address;
            }
            block_read = Some(self.address);
            self.decode_block(ram);
            self.advance_samples();
        }

        let current = i32::from(self.block[self.position]);
        let wave = self.previous + (((current - self.previous) * self.fraction as i32) >> 12);
        let sample = (wave * self.level) >> 15;
        self.tick_envelope(adsr);

        self.fraction += pitch;
        self.advance_samples();
        (sample, ended, block_read)
    }

    fn advance_samples(&mut self) {
        while self.fraction >= 0x1000 && self.position < BLOCK_SAMPLES {
            self.fraction -= 0x1000;
            self.previous = i32::from(self.block[self.position]);
            self.position += 1;
        }
    }

    fn decode_block(&mut self, ram: &[u16]) {
        let header = ram[self.address];
        self.flags = (header >> 8) as u8;
        if self.flags & 4 != 0 {
            self.repeat_address = self.address;
        }
        let mut shift = header & 15;
        if shift > 12 {
            shift = 9;
        }
        let filters = [(0, 0), (60, 0), (115, -52), (98, -55), (122, -60)];
        let (first, second) = filters.get(((header >> 4) & 7) as usize).copied().unwrap_or((0, 0));
        for (index, sample) in self.block.iter_mut().enumerate() {
            let word = ram[(self.address + 1 + index / 4) % RAM_WORDS];
            let nibble = ((word >> ((index % 4) * 4)) & 15) as i32;
            let signed = ((nibble << 28) >> 28) << 12;
            let predicted = (self.predictor[0] * first + self.predictor[1] * second + 32) >> 6;
            *sample = ((signed >> shift) + predicted).clamp(-32768, MAX_LEVEL) as i16;
            self.predictor = [i32::from(*sample), self.predictor[0]];
        }
        self.address = (self.address + 8) % RAM_WORDS;
        self.position = 0;
    }

    fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
        self.envelope_ticks = 0;
    }

    fn tick_envelope(&mut self, [low, high]: [u16; 2]) {
        let (shift, step, decrease, exponential, frozen) = match self.phase {
            Phase::Off => return,
            Phase::Attack => {
                let rate = (low >> 8) & 0x7f;
                (rate >> 2, rate & 3, false, low & 0x8000 != 0, rate == 0x7f)
            }
            Phase::Decay => ((low >> 4) & 15, 0, true, true, false),
            Phase::Sustain => {
                let rate = (high >> 6) & 0x7f;
                (rate >> 2, rate & 3, high & 0x4000 != 0, high & 0x8000 != 0, rate == 0x7f)
            }
            Phase::Release => {
                let rate = high & 31;
                (rate, 0, true, high & 0x20 != 0, rate == 31)
            }
        };
        if !frozen {
            self.level = envelope_step(self.level, &mut self.envelope_ticks, shift, step, decrease, exponential)
                .clamp(0, MAX_LEVEL);
        }

        match self.phase {
            Phase::Attack if self.level == MAX_LEVEL => self.set_phase(Phase::Decay),
            Phase::Decay if self.level <= (i32::from(low & 15) + 1) * 0x800 => self.set_phase(Phase::Sustain),
            Phase::Release if self.level == 0 => self.set_phase(Phase::Off),
            _ => {}
        }
    }
}

fn envelope_step(level: i32, counter: &mut u32, shift: u16, rate: u16, decrease: bool, exponential: bool) -> i32 {
    let mut step = 7 - i32::from(rate);
    if decrease {
        step = !step;
    }
    step <<= 11_u16.saturating_sub(shift);
    let mut increment = 0x8000 >> shift.saturating_sub(11);
    if exponential {
        if decrease {
            step = (step * level.max(0)) >> 15;
        } else if level > 0x6000 {
            if shift < 10 {
                step >>= 2;
            } else if shift >= 11 {
                increment >>= 2;
            } else {
                step >>= 1;
                increment >>= 1;
            }
        }
    }
    *counter += increment.max(1);
    if *counter < 0x8000 {
        return level;
    }
    *counter = 0;
    level + step
}

#[derive(Default)]
pub(super) struct Volume {
    level: i32,
    ticks: u32,
}

impl Volume {
    pub fn reset_counter(&mut self) {
        self.ticks = 0;
    }

    pub fn current(&self) -> u16 {
        self.level as i16 as u16
    }

    pub fn tick(&mut self, register: u16) -> i32 {
        if register & 0x8000 == 0 {
            self.level = i32::from((register << 1) as i16);
        } else {
            let rate = register & 0x7f;
            if rate != 0x7f {
                let sign = if register & 0x1000 != 0 { -1 } else { 1 };
                let next = envelope_step(
                    (self.level * sign).clamp(0, 32768), &mut self.ticks,
                    rate >> 2, rate & 3, register & 0x2000 != 0, register & 0x4000 != 0,
                );
                self.level = sign * next.clamp(0, if sign < 0 { 32768 } else { MAX_LEVEL });
            }
        }
        self.level
    }
}
