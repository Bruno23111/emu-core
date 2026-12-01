const CPU_CLOCK_HZ: f64 = 4_194_304.0;
const SAMPLE_RATE_HZ: f64 = 44_100.0;
const CYCLES_PER_SAMPLE: f64 = CPU_CLOCK_HZ / SAMPLE_RATE_HZ;
const FRAME_SEQUENCER_PERIOD: u32 = 8_192; // 512 Hz

const DUTY_TABLE: [[u8; 8]; 4] = [
    [0, 0, 0, 0, 0, 0, 0, 1], // 12.5%
    [1, 0, 0, 0, 0, 0, 0, 1], // 25%
    [1, 0, 0, 0, 0, 1, 1, 1], // 50%
    [0, 1, 1, 1, 1, 1, 1, 0], // 75%
];

const NOISE_DIVISORS: [u32; 8] = [8, 16, 32, 48, 64, 80, 96, 112];

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct Envelope {
    initial_volume: u8,
    add_mode: bool,
    period: u8,
    volume: u8,
    timer: u8,
}

impl Envelope {
    fn write_nrx2(&mut self, val: u8) {
        self.initial_volume = (val >> 4) & 0x0F;
        self.add_mode = (val & 0x08) != 0;
        self.period = val & 0x07;
    }

    fn dac_enabled(&self) -> bool {
        self.initial_volume != 0 || self.add_mode
    }

    fn trigger(&mut self) {
        self.volume = self.initial_volume;
        self.timer = if self.period == 0 { 8 } else { self.period };
    }

    fn step(&mut self) {
        if self.period == 0 {
            return;
        }
        if self.timer > 0 {
            self.timer -= 1;
        }
        if self.timer == 0 {
            self.timer = self.period;
            if self.add_mode && self.volume < 15 {
                self.volume += 1;
            } else if !self.add_mode && self.volume > 0 {
                self.volume -= 1;
            }
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct PulseChannel {
    enabled: bool,
    has_sweep: bool,
    // Sweep (Channel 1)
    sweep_period: u8,
    sweep_negate: bool,
    sweep_shift: u8,
    sweep_timer: u8,
    sweep_enabled: bool,
    sweep_shadow: u16,
    // Sound
    duty: u8,
    duty_pos: u8,
    length_counter: u8,
    length_enabled: bool,
    freq: u16,
    freq_timer: u16,
    envelope: Envelope,
}

impl PulseChannel {
    fn new(has_sweep: bool) -> Self {
        Self {
            has_sweep,
            ..Default::default()
        }
    }

    fn step_cycles(&mut self, t_cycles: u32) {
        if !self.enabled {
            return;
        }
        let mut remaining = t_cycles;
        while remaining > 0 {
            if self.freq_timer == 0 {
                self.freq_timer = (2048 - self.freq) * 4;
                self.duty_pos = (self.duty_pos + 1) & 0x07;
            }
            let step = remaining.min(self.freq_timer as u32);
            self.freq_timer -= step as u16;
            remaining -= step;
        }
    }

    fn step_length(&mut self) {
        if self.length_enabled && self.length_counter > 0 {
            self.length_counter -= 1;
            if self.length_counter == 0 {
                self.enabled = false;
            }
        }
    }

    fn step_sweep(&mut self) {
        if !self.has_sweep {
            return;
        }
        if self.sweep_timer > 0 {
            self.sweep_timer -= 1;
        }
        if self.sweep_timer == 0 {
            self.sweep_timer = if self.sweep_period == 0 {
                8
            } else {
                self.sweep_period
            };
            if self.sweep_enabled && self.sweep_period > 0 {
                let new_freq = self.calc_sweep_freq();
                if new_freq <= 2047 && self.sweep_shift > 0 {
                    self.freq = new_freq;
                    self.sweep_shadow = new_freq;
                    let _ = self.calc_sweep_freq();
                }
            }
        }
    }

    fn calc_sweep_freq(&mut self) -> u16 {
        let delta = self.sweep_shadow >> self.sweep_shift;
        let new_freq = if self.sweep_negate {
            self.sweep_shadow.wrapping_sub(delta)
        } else {
            self.sweep_shadow.wrapping_add(delta)
        };
        if new_freq > 2047 {
            self.enabled = false;
        }
        new_freq
    }

    fn trigger(&mut self) {
        self.enabled = self.envelope.dac_enabled();
        if self.length_counter == 0 {
            self.length_counter = 64;
        }
        self.freq_timer = (2048 - self.freq) * 4;
        self.envelope.trigger();

        if self.has_sweep {
            self.sweep_shadow = self.freq;
            self.sweep_timer = if self.sweep_period == 0 {
                8
            } else {
                self.sweep_period
            };
            self.sweep_enabled = self.sweep_period > 0 || self.sweep_shift > 0;
            if self.sweep_shift > 0 {
                let _ = self.calc_sweep_freq();
            }
        }
    }

    fn sample(&self) -> f32 {
        if !self.enabled || !self.envelope.dac_enabled() {
            return 0.0;
        }
        let bit = DUTY_TABLE[self.duty as usize & 0x03][self.duty_pos as usize & 0x07];
        let amp = (self.envelope.volume as f32) / 15.0;
        if bit != 0 { amp } else { -amp }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WaveChannel {
    enabled: bool,
    dac_enabled: bool,
    length_counter: u16,
    length_enabled: bool,
    output_level: u8,
    freq: u16,
    freq_timer: u16,
    sample_pos: u8,
    wave_ram: [u8; 16],
}

impl Default for WaveChannel {
    fn default() -> Self {
        Self {
            enabled: false,
            dac_enabled: false,
            length_counter: 0,
            length_enabled: false,
            output_level: 0,
            freq: 0,
            freq_timer: 0,
            sample_pos: 0,
            wave_ram: [0; 16],
        }
    }
}

impl WaveChannel {
    fn step_cycles(&mut self, t_cycles: u32) {
        if !self.enabled {
            return;
        }
        let mut remaining = t_cycles;
        while remaining > 0 {
            if self.freq_timer == 0 {
                self.freq_timer = (2048 - self.freq) * 2;
                self.sample_pos = (self.sample_pos + 1) & 0x1F;
            }
            let step = remaining.min(self.freq_timer as u32);
            self.freq_timer -= step as u16;
            remaining -= step;
        }
    }

    fn step_length(&mut self) {
        if self.length_enabled && self.length_counter > 0 {
            self.length_counter -= 1;
            if self.length_counter == 0 {
                self.enabled = false;
            }
        }
    }

    fn trigger(&mut self) {
        self.enabled = self.dac_enabled;
        if self.length_counter == 0 {
            self.length_counter = 256;
        }
        self.freq_timer = (2048 - self.freq) * 2;
        self.sample_pos = 0;
    }

    fn sample(&self) -> f32 {
        if !self.enabled || !self.dac_enabled || self.output_level == 0 {
            return 0.0;
        }
        let byte = self.wave_ram[(self.sample_pos >> 1) as usize];
        let nibble = if (self.sample_pos & 1) == 0 {
            byte >> 4
        } else {
            byte & 0x0F
        };
        let shifted = match self.output_level {
            1 => nibble,
            2 => nibble >> 1,
            3 => nibble >> 2,
            _ => 0,
        };
        (shifted as f32 / 7.5) - 1.0
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct NoiseChannel {
    enabled: bool,
    length_counter: u8,
    length_enabled: bool,
    clock_shift: u8,
    width_mode_7bit: bool,
    divisor_code: u8,
    timer: u32,
    lfsr: u16,
    envelope: Envelope,
}

impl Default for NoiseChannel {
    fn default() -> Self {
        Self {
            enabled: false,
            length_counter: 0,
            length_enabled: false,
            clock_shift: 0,
            width_mode_7bit: false,
            divisor_code: 0,
            timer: 0,
            lfsr: 0x7FFF,
            envelope: Envelope::default(),
        }
    }
}

impl NoiseChannel {
    fn period_cycles(&self) -> u32 {
        NOISE_DIVISORS[self.divisor_code as usize & 0x07] << (self.clock_shift & 0x0F)
    }

    fn step_cycles(&mut self, t_cycles: u32) {
        if !self.enabled {
            return;
        }
        let mut remaining = t_cycles;
        while remaining > 0 {
            if self.timer == 0 {
                self.timer = self.period_cycles().max(8);
                let xor_bit = (self.lfsr & 0x01) ^ ((self.lfsr >> 1) & 0x01);
                self.lfsr = (self.lfsr >> 1) | (xor_bit << 14);
                if self.width_mode_7bit {
                    self.lfsr = (self.lfsr & !(1 << 6)) | (xor_bit << 6);
                }
            }
            let step = remaining.min(self.timer);
            self.timer -= step;
            remaining -= step;
        }
    }

    fn step_length(&mut self) {
        if self.length_enabled && self.length_counter > 0 {
            self.length_counter -= 1;
            if self.length_counter == 0 {
                self.enabled = false;
            }
        }
    }

    fn trigger(&mut self) {
        self.enabled = self.envelope.dac_enabled();
        if self.length_counter == 0 {
            self.length_counter = 64;
        }
        self.timer = self.period_cycles().max(8);
        self.lfsr = 0x7FFF;
        self.envelope.trigger();
    }

    fn sample(&self) -> f32 {
        if !self.enabled || !self.envelope.dac_enabled() {
            return 0.0;
        }
        let amp = (self.envelope.volume as f32) / 15.0;
        if (self.lfsr & 0x01) == 0 { amp } else { -amp }
    }
}

/// Game Boy (DMG) Audio Processing Unit (APU) with 4 sound channels.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Apu {
    power_on: bool,
    nr50: u8,
    nr51: u8,
    regs: [u8; 0x17], // 0xFF10..=0xFF26 raw register shadow
    ch1: PulseChannel,
    ch2: PulseChannel,
    ch3: WaveChannel,
    ch4: NoiseChannel,
    frame_seq_cycles: u32,
    frame_seq_step: u8,
    sample_cycles: f64,
    #[serde(skip, default)]
    sample_buffer: Vec<f32>,
}

impl Default for Apu {
    fn default() -> Self {
        Self::new()
    }
}

impl Apu {
    pub fn new() -> Self {
        let mut apu = Self {
            power_on: true,
            nr50: 0x77,
            nr51: 0xF3,
            regs: [0; 0x17],
            ch1: PulseChannel::new(true),
            ch2: PulseChannel::new(false),
            ch3: WaveChannel::default(),
            ch4: NoiseChannel::default(),
            frame_seq_cycles: 0,
            frame_seq_step: 0,
            sample_cycles: 0.0,
            sample_buffer: Vec::new(),
        };
        apu.regs[0x14] = 0x77;
        apu.regs[0x15] = 0xF3;
        apu
    }

    pub fn take_samples(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.sample_buffer)
    }

    pub fn step(&mut self, t_cycles: u32) {
        if self.power_on {
            self.ch1.step_cycles(t_cycles);
            self.ch2.step_cycles(t_cycles);
            self.ch3.step_cycles(t_cycles);
            self.ch4.step_cycles(t_cycles);

            self.frame_seq_cycles += t_cycles;
            while self.frame_seq_cycles >= FRAME_SEQUENCER_PERIOD {
                self.frame_seq_cycles -= FRAME_SEQUENCER_PERIOD;
                self.step_frame_sequencer();
            }
        }

        self.sample_cycles += t_cycles as f64;
        while self.sample_cycles >= CYCLES_PER_SAMPLE {
            self.sample_cycles -= CYCLES_PER_SAMPLE;
            let (left, right) = self.mix_stereo();
            self.sample_buffer.push(left);
            self.sample_buffer.push(right);
        }
    }

    fn step_frame_sequencer(&mut self) {
        match self.frame_seq_step {
            0 | 4 => {
                self.ch1.step_length();
                self.ch2.step_length();
                self.ch3.step_length();
                self.ch4.step_length();
            }
            2 | 6 => {
                self.ch1.step_length();
                self.ch2.step_length();
                self.ch3.step_length();
                self.ch4.step_length();
                self.ch1.step_sweep();
            }
            7 => {
                self.ch1.envelope.step();
                self.ch2.envelope.step();
                self.ch4.envelope.step();
            }
            _ => {}
        }
        self.frame_seq_step = (self.frame_seq_step + 1) & 0x07;
    }

    fn mix_stereo(&self) -> (f32, f32) {
        if !self.power_on {
            return (0.0, 0.0);
        }

        let s1 = self.ch1.sample();
        let s2 = self.ch2.sample();
        let s3 = self.ch3.sample();
        let s4 = self.ch4.sample();

        let mut left = 0.0f32;
        let mut right = 0.0f32;

        if self.nr51 & 0x10 != 0 { left += s1; }
        if self.nr51 & 0x20 != 0 { left += s2; }
        if self.nr51 & 0x40 != 0 { left += s3; }
        if self.nr51 & 0x80 != 0 { left += s4; }

        if self.nr51 & 0x01 != 0 { right += s1; }
        if self.nr51 & 0x02 != 0 { right += s2; }
        if self.nr51 & 0x04 != 0 { right += s3; }
        if self.nr51 & 0x08 != 0 { right += s4; }

        let vol_l = (((self.nr50 >> 4) & 0x07) as f32 + 1.0) / 8.0;
        let vol_r = ((self.nr50 & 0x07) as f32 + 1.0) / 8.0;

        ((left / 4.0) * vol_l * 0.5, (right / 4.0) * vol_r * 0.5)
    }

    pub fn read(&self, addr: u16) -> u8 {
        match addr {
            0xFF10..=0xFF25 => self.regs[(addr - 0xFF10) as usize],
            0xFF26 => {
                let mut status = if self.power_on { 0xF0 } else { 0x70 };
                if self.ch1.enabled { status |= 0x01; }
                if self.ch2.enabled { status |= 0x02; }
                if self.ch3.enabled { status |= 0x04; }
                if self.ch4.enabled { status |= 0x08; }
                status
            }
            0xFF30..=0xFF3F => self.ch3.wave_ram[(addr - 0xFF30) as usize],
            _ => 0xFF,
        }
    }

    pub fn write(&mut self, addr: u16, val: u8) {
        if addr == 0xFF26 {
            let was_on = self.power_on;
            self.power_on = (val & 0x80) != 0;
            if was_on && !self.power_on {
                self.regs.fill(0);
                self.ch1 = PulseChannel::new(true);
                self.ch2 = PulseChannel::new(false);
                self.ch3.enabled = false;
                self.ch3.dac_enabled = false;
                self.ch4 = NoiseChannel::default();
                self.nr50 = 0;
                self.nr51 = 0;
            } else if !was_on && self.power_on {
                self.frame_seq_step = 0;
            }
            return;
        }

        if let 0xFF30..=0xFF3F = addr {
            self.ch3.wave_ram[(addr - 0xFF30) as usize] = val;
            return;
        }

        if !self.power_on {
            return;
        }

        if let 0xFF10..=0xFF25 = addr {
            self.regs[(addr - 0xFF10) as usize] = val;
        }

        match addr {
            // Channel 1
            0xFF10 => {
                self.ch1.sweep_period = (val >> 4) & 0x07;
                self.ch1.sweep_negate = (val & 0x08) != 0;
                self.ch1.sweep_shift = val & 0x07;
            }
            0xFF11 => {
                self.ch1.duty = (val >> 6) & 0x03;
                self.ch1.length_counter = 64 - (val & 0x3F);
            }
            0xFF12 => {
                self.ch1.envelope.write_nrx2(val);
                if !self.ch1.envelope.dac_enabled() {
                    self.ch1.enabled = false;
                }
            }
            0xFF13 => {
                self.ch1.freq = (self.ch1.freq & 0x0700) | (val as u16);
            }
            0xFF14 => {
                self.ch1.freq = (self.ch1.freq & 0x00FF) | (((val as u16) & 0x07) << 8);
                self.ch1.length_enabled = (val & 0x40) != 0;
                if (val & 0x80) != 0 {
                    self.ch1.trigger();
                }
            }

            // Channel 2
            0xFF16 => {
                self.ch2.duty = (val >> 6) & 0x03;
                self.ch2.length_counter = 64 - (val & 0x3F);
            }
            0xFF17 => {
                self.ch2.envelope.write_nrx2(val);
                if !self.ch2.envelope.dac_enabled() {
                    self.ch2.enabled = false;
                }
            }
            0xFF18 => {
                self.ch2.freq = (self.ch2.freq & 0x0700) | (val as u16);
            }
            0xFF19 => {
                self.ch2.freq = (self.ch2.freq & 0x00FF) | (((val as u16) & 0x07) << 8);
                self.ch2.length_enabled = (val & 0x40) != 0;
                if (val & 0x80) != 0 {
                    self.ch2.trigger();
                }
            }

            // Channel 3
            0xFF1A => {
                self.ch3.dac_enabled = (val & 0x80) != 0;
                if !self.ch3.dac_enabled {
                    self.ch3.enabled = false;
                }
            }
            0xFF1B => {
                self.ch3.length_counter = 256 - (val as u16);
            }
            0xFF1C => {
                self.ch3.output_level = (val >> 5) & 0x03;
            }
            0xFF1D => {
                self.ch3.freq = (self.ch3.freq & 0x0700) | (val as u16);
            }
            0xFF1E => {
                self.ch3.freq = (self.ch3.freq & 0x00FF) | (((val as u16) & 0x07) << 8);
                self.ch3.length_enabled = (val & 0x40) != 0;
                if (val & 0x80) != 0 {
                    self.ch3.trigger();
                }
            }

            // Channel 4
            0xFF20 => {
                self.ch4.length_counter = 64 - (val & 0x3F);
            }
            0xFF21 => {
                self.ch4.envelope.write_nrx2(val);
                if !self.ch4.envelope.dac_enabled() {
                    self.ch4.enabled = false;
                }
            }
            0xFF22 => {
                self.ch4.clock_shift = (val >> 4) & 0x0F;
                self.ch4.width_mode_7bit = (val & 0x08) != 0;
                self.ch4.divisor_code = val & 0x07;
            }
            0xFF23 => {
                self.ch4.length_enabled = (val & 0x40) != 0;
                if (val & 0x80) != 0 {
                    self.ch4.trigger();
                }
            }

            // Master control
            0xFF24 => self.nr50 = val,
            0xFF25 => self.nr51 = val,
            _ => {}
        }
    }
}
