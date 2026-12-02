mod voice;

use voice::{Voice, Volume};

const RAM_WORDS: usize = 256 * 1024;
const VOICES: usize = 24;
const REGISTERS: usize = 0x200 / 2;
const VOICE_VOLUME_CURRENT: usize = 0x200;
const MAIN_VOLUME: usize = 0x180 / 2;
const KEY_ON: usize = 0x188 / 2;
const KEY_OFF: usize = 0x18c / 2;
const PITCH_MODULATION: usize = 0x190 / 2;
const END_FLAGS: usize = 0x19c / 2;
const IRQ_ADDRESS: usize = 0x1a4 / 2;
const TRANSFER_ADDRESS: usize = 0x1a6 / 2;
const TRANSFER_FIFO: usize = 0x1a8 / 2;
const CONTROL: usize = 0x1aa / 2;
const STATUS: usize = 0x1ae / 2;
const MAIN_VOLUME_CURRENT: usize = 0x1b8 / 2;
const SAMPLE_CLOCKS: u16 = 768;
const MAX_BUFFER_SAMPLES: usize = 2 * 8192;

pub(crate) struct Spu {
    registers: [u16; REGISTERS],
    ram: Vec<u16>,
    transfer_word: usize,
    voices: [Voice; VOICES],
    voice_volumes: [[Volume; 2]; VOICES],
    main_volume: [Volume; 2],
    sample_clock: u16,
    samples: Vec<f32>,
    pending_on: u32,
    pending_off: u32,
    ended: u32,
    irq: bool,
    irq_edge: bool,
}

impl Spu {
    pub fn new() -> Self {
        Self {
            registers: [0; REGISTERS],
            ram: vec![0; RAM_WORDS],
            transfer_word: 0,
            voices: std::array::from_fn(|_| Voice::new()),
            voice_volumes: std::array::from_fn(|_| Default::default()),
            main_volume: Default::default(),
            sample_clock: 0,
            samples: Vec::with_capacity(4096),
            pending_on: 0,
            pending_off: 0,
            ended: 0xff_ffff,
            irq: false,
            irq_edge: false,
        }
    }

    pub fn read(&self, offset: usize) -> u16 {
        if let Some(word) = offset.checked_sub(VOICE_VOLUME_CURRENT).filter(|&offset| offset < VOICES * 4) {
            let voice = word / 4;
            let side = (word % 4) / 2;
            return self.voice_volumes[voice][side].current();
        }
        let index = offset / 2;
        if index < VOICES * 8 {
            let voice = &self.voices[index / 8];
            return match index % 8 {
                6 => voice.level(),
                7 => voice.repeat(),
                _ => self.registers[index],
            };
        }
        match index {
            STATUS => {
                let mode = self.registers[CONTROL] & 0x3f;
                let request = match mode & 0x30 {
                    0x20 => 0x180,
                    0x30 => 0x280,
                    _ => 0,
                };
                mode | request | (u16::from(self.irq) << 6)
            }
            END_FLAGS => self.ended as u16,
            n if n == END_FLAGS + 1 => (self.ended >> 16) as u16,
            n if (MAIN_VOLUME_CURRENT..MAIN_VOLUME_CURRENT + 2).contains(&n) => {
                self.main_volume[n - MAIN_VOLUME_CURRENT].current()
            }
            _ => self.registers[index],
        }
    }

    pub fn dma_write(&mut self, word: u32) {
        self.write(TRANSFER_FIFO * 2, word as u16);
        self.write(TRANSFER_FIFO * 2, (word >> 16) as u16);
    }

    pub fn dma_read(&mut self) -> u32 {
        let low = self.read_transfer_word();
        let high = self.read_transfer_word();
        u32::from(low) | u32::from(high) << 16
    }

    fn read_transfer_word(&mut self) -> u16 {
        let value = self.ram[self.transfer_word];
        self.check_irq(self.transfer_word);
        self.transfer_word = (self.transfer_word + 1) % RAM_WORDS;
        value
    }

    pub fn write(&mut self, offset: usize, value: u16) {
        let index = offset / 2;
        match index {
            STATUS | END_FLAGS => return,
            n if n == END_FLAGS + 1 => return,
            n if (KEY_ON..KEY_ON + 2).contains(&n) => self.pending_on |= u32::from(value) << ((n - KEY_ON) * 16),
            n if (KEY_OFF..KEY_OFF + 2).contains(&n) => self.pending_off |= u32::from(value) << ((n - KEY_OFF) * 16),
            n if (MAIN_VOLUME..MAIN_VOLUME + 2).contains(&n) => self.main_volume[n - MAIN_VOLUME].reset_counter(),
            TRANSFER_ADDRESS => self.transfer_word = usize::from(value) * 4,
            TRANSFER_FIFO => {
                self.ram[self.transfer_word] = value;
                self.check_irq(self.transfer_word);
                self.transfer_word = (self.transfer_word + 1) % RAM_WORDS;
            }
            CONTROL if value & 0x40 == 0 => self.irq = false,
            _ => {}
        }
        if index < VOICES * 8 {
            match index % 8 {
                0 | 1 => self.voice_volumes[index / 8][index % 8].reset_counter(),
                6 => self.voices[index / 8].set_level(value),
                7 => self.voices[index / 8].set_repeat(value),
                _ => {}
            }
        }
        self.registers[index] = value;
    }

    #[inline]
    pub fn tick(&mut self) -> bool {
        self.sample_clock += 1;
        if self.sample_clock == SAMPLE_CLOCKS {
            self.sample_clock = 0;
            self.mix_sample();
        }
        std::mem::take(&mut self.irq_edge)
    }

    pub fn take_samples(&mut self, output: &mut Vec<f32>) {
        output.clear();
        std::mem::swap(output, &mut self.samples);
    }

    fn mix_sample(&mut self) {
        let mut mix = [0_i32; 2];
        let mut previous = 0_i32;
        let modulated = u32::from(self.registers[PITCH_MODULATION])
            | (u32::from(self.registers[PITCH_MODULATION + 1]) << 16);
        for i in 0..VOICES {
            let base = i * 8;
            let bit = 1 << i;
            let voice = &mut self.voices[i];
            if self.pending_off & bit != 0 {
                voice.key_off();
            }
            if self.pending_on & bit != 0 {
                voice.key_on(self.registers[base + 3], self.registers[base + 7]);
                self.ended &= !bit;
            }
            let mut pitch = i32::from(self.registers[base + 2] & 0x3fff);
            if i > 0 && modulated & bit != 0 {
                pitch = (pitch * (previous + 0x8000)) >> 15;
            }
            let adsr = [self.registers[base + 4], self.registers[base + 5]];
            let (sample, ended, block) = voice.sample(&self.ram, adsr, pitch.clamp(0, 0x3fff) as u32);
            if ended {
                self.ended |= bit;
            }
            if let Some(address) = block {
                self.check_irq(address);
                self.check_irq((address + 4) % RAM_WORDS);
            }
            previous = sample;
            for (side, mixed) in mix.iter_mut().enumerate() {
                let volume = self.voice_volumes[i][side].tick(self.registers[base + side]);
                *mixed += (sample * volume) >> 15;
            }
        }
        self.pending_on = 0;
        self.pending_off = 0;
        let audible = self.registers[CONTROL] & 0xc000 == 0xc000;
        for (side, value) in mix.into_iter().enumerate() {
            let volume = self.main_volume[side].tick(self.registers[MAIN_VOLUME + side]);
            let output = if audible { (value.clamp(-32768, 32767) * volume) >> 15 } else { 0 };
            if self.samples.len() < MAX_BUFFER_SAMPLES {
                self.samples.push(output.clamp(-32768, 32767) as f32 / 32768.0);
            }
        }
    }

    fn check_irq(&mut self, address: usize) {
        if self.registers[CONTROL] & 0x40 != 0
            && !self.irq
            && address == usize::from(self.registers[IRQ_ADDRESS]) * 4
        {
            self.irq = true;
            self.irq_edge = true;
        }
    }
}
