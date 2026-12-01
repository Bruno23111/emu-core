use snes_apu::apu::Apu;

const MASTER_CLOCKS_PER_SMP_CYCLE: u32 = 21;
const SMP_BATCH: u32 = 32 * MASTER_CLOCKS_PER_SMP_CYCLE;

pub struct SnesAudio {
    apu: Box<Apu>,
    pending_clocks: i64,
    resample_phase: u32,
    previous_sample: Option<(f32, f32)>,
    samples: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn produces_about_735_stereo_samples_per_video_frame() {
        let mut audio = SnesAudio::new();
        for _ in 0..3 {
            audio.step_master_cycles(crate::MASTER_CYCLES_PER_FRAME);
            let frames = audio.take_samples().len() / 2;
            assert!((730..=740).contains(&frames), "got {frames} stereo frames");
        }
    }
}

impl SnesAudio {
    pub fn new() -> Self {
        Self {
            apu: Apu::new(),
            pending_clocks: 0,
            resample_phase: 0,
            previous_sample: None,
            samples: Vec::new(),
        }
    }

    pub fn step_master_cycles(&mut self, cycles: u32) {
        for clocks in (0..cycles).step_by(SMP_BATCH as usize) {
            self.pending_clocks += i64::from((cycles - clocks).min(SMP_BATCH));
            if self.pending_clocks >= i64::from(SMP_BATCH) {
                self.sync();
            }
        }
    }

    fn sync(&mut self) {
        let cycles = self.pending_clocks / i64::from(MASTER_CLOCKS_PER_SMP_CYCLE);
        if cycles <= 0 {
            return;
        }
        let executed = self.apu.smp.as_mut().unwrap().run(cycles as i32);
        self.pending_clocks -= i64::from(executed) * i64::from(MASTER_CLOCKS_PER_SMP_CYCLE);
        let dsp = self.apu.dsp.as_mut().unwrap();
        dsp.flush();
        while dsp.output_buffer.get_sample_count() > 0 {
            let (mut left, mut right) = ([0], [0]);
            dsp.output_buffer.read(&mut left, &mut right, 1);
            let current = (f32::from(left[0]) / 32768.0, f32::from(right[0]) / 32768.0);
            if let Some(previous) = self.previous_sample {
                while self.resample_phase < 44_100 {
                    let fraction = self.resample_phase as f32 / 44_100.0;
                    self.samples.push(previous.0 + (current.0 - previous.0) * fraction);
                    self.samples.push(previous.1 + (current.1 - previous.1) * fraction);
                    self.resample_phase += 32_000;
                }
                self.resample_phase -= 44_100;
            }
            self.previous_sample = Some(current);
        }
    }

    pub fn read_port(&mut self, port: usize) -> u8 {
        self.sync();
        self.apu.read_cpu_port(port)
    }

    pub fn write_port(&mut self, port: usize, value: u8) {
        self.sync();
        self.apu.write_cpu_port(port, value);
    }

    pub fn take_samples(&mut self) -> Vec<f32> {
        self.sync();
        std::mem::take(&mut self.samples)
    }
}
