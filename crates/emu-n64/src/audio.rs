use std::collections::VecDeque;

use crate::CPU_TICKS_PER_SECOND;

pub const AI_BASE: u32 = 0x0450_0000;
const OUTPUT_RATE: u64 = 44_100;

struct Transfer {
    position: usize,
    end: usize,
}

pub struct AudioInterface {
    address: u32,
    enabled: bool,
    sample_period: u64,
    dac_clock: u64,
    bit_rate: u32,
    queue: VecDeque<Transfer>,
    sample_phase: u64,
    output_phase: u64,
    previous: [f32; 2],
    current: [f32; 2],
    samples: Vec<f32>,
    pub interrupt: bool,
}

impl AudioInterface {
    pub fn new(dac_clock: u64) -> Self {
        Self {
            address: 0,
            enabled: false,
            sample_period: CPU_TICKS_PER_SECOND as u64,
            dac_clock,
            bit_rate: 0,
            queue: VecDeque::with_capacity(2),
            sample_phase: 0,
            output_phase: 0,
            previous: [0.0; 2],
            current: [0.0; 2],
            samples: Vec::new(),
            interrupt: false,
        }
    }

    pub fn read(&self, index: usize) -> u32 {
        match index {
            3 => {
                (u32::from(!self.queue.is_empty()) << 30)
                    | (u32::from(self.queue.len() == 2) << 31)
            }
            _ => self.queue.front().map_or(0, |entry| (entry.end - entry.position) as u32),
        }
    }

    pub fn write(&mut self, index: usize, word: u32, ram_size: usize) -> Result<(), String> {
        match index {
            0 => self.address = word & 0x00ff_fff8,
            1 => {
                let length = (word & 0x0003_fff8) as usize;
                let position = self.address as usize;
                let end = position + length;
                if length != 0 && self.queue.len() < 2 {
                    if end > ram_size {
                        return Err(format!("DMA da AI fora da RDRAM: {position:#08x}"));
                    }
                    self.queue.push_back(Transfer { position, end });
                }
            }
            2 => self.enabled = word & 1 != 0,
            3 => self.interrupt = false,
            4 => self.sample_period = CPU_TICKS_PER_SECOND as u64 * (u64::from(word & 0x3fff) + 1),
            5 => self.bit_rate = word & 0xf,
            _ => unreachable!(),
        }
        Ok(())
    }

    pub fn tick(&mut self, ram: &[u8]) {
        if !self.enabled || self.queue.is_empty() {
            self.previous = [0.0; 2];
            self.current = [0.0; 2];
            self.sample_phase = 0;
        } else {
            self.sample_phase += self.dac_clock;
            while self.sample_phase >= self.sample_period {
                self.sample_phase -= self.sample_period;
                let Some(transfer) = self.queue.front_mut() else { break };
                let position = transfer.position;
                let pcm = &ram[position..position + 4];
                self.previous = self.current;
                self.current = [
                    f32::from(i16::from_be_bytes([pcm[0], pcm[1]])) / 32_768.0,
                    f32::from(i16::from_be_bytes([pcm[2], pcm[3]])) / 32_768.0,
                ];
                transfer.position += 4;
                if transfer.position == transfer.end {
                    self.queue.pop_front();
                    self.interrupt = true;
                }
            }
        }
        self.output_phase += OUTPUT_RATE;
        if self.output_phase >= CPU_TICKS_PER_SECOND as u64 {
            self.output_phase -= CPU_TICKS_PER_SECOND as u64;
            // Interpolate between the last two DAC samples without reading
            // ahead of the emulated DMA position.
            let fraction = (self.sample_phase as f32 / self.sample_period as f32).min(1.0);
            for (previous, current) in self.previous.into_iter().zip(self.current) {
                self.samples.push(previous + (current - previous) * fraction);
            }
        }
    }

    pub fn take_samples(&mut self) -> Vec<f32> {
        let capacity = self.samples.len();
        std::mem::replace(&mut self.samples, Vec::with_capacity(capacity))
    }
}
