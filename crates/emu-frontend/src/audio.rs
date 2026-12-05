use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

const SOURCE_SAMPLE_RATE: f64 = 44_100.0;
const MAX_BUFFER_FRAMES: usize = 8192;
const START_BUFFER_FRAMES: usize = 1323; // 30 ms at 44.1 kHz
const N64_BUFFER_FRAMES: usize = 2646; // 60 ms at 44.1 kHz

struct AudioQueue {
    frames: VecDeque<(f32, f32)>,
    generation: u64,
    start_buffer_frames: usize,
    follow_source_clock: bool,
}

/// Real-time stereo audio output stream backed by `cpal`.
pub struct AudioOutput {
    _stream: Option<cpal::Stream>,
    sink: AudioSink,
    volume_bits: Arc<AtomicU32>,
}

#[derive(Clone)]
pub(crate) struct AudioSink {
    queue: Arc<Mutex<AudioQueue>>,
    enabled: bool,
}

impl AudioSink {
    pub(crate) fn push_samples(&self, interleaved_stereo: &[f32]) {
        if !self.enabled || interleaved_stereo.is_empty() {
            return;
        }
        if let Ok(mut state) = self.queue.lock() {
            let queue = &mut state.frames;
            for pair in interleaved_stereo.chunks_exact(2) {
                if queue.len() >= MAX_BUFFER_FRAMES {
                    queue.pop_front();
                }
                queue.push_back((pair[0], pair[1]));
            }
        }
    }
}

impl AudioOutput {
    pub fn new(initial_volume: f32) -> Self {
        Self::with_start_buffer(initial_volume, START_BUFFER_FRAMES, false)
    }

    pub(crate) fn ps1(initial_volume: f32) -> Self {
        Self::with_start_buffer(initial_volume, 2646, true) // 60 ms at 44.1 kHz.
    }

    fn with_start_buffer(initial_volume: f32, start_buffer_frames: usize, follow_source_clock: bool) -> Self {
        let queue = Arc::new(Mutex::new(AudioQueue {
            frames: VecDeque::with_capacity(MAX_BUFFER_FRAMES),
            generation: 0,
            start_buffer_frames,
            follow_source_clock,
        }));
        let volume_bits = Arc::new(AtomicU32::new(initial_volume.clamp(0.0, 1.0).to_bits()));

        let stream = Self::init_stream(Arc::clone(&queue), Arc::clone(&volume_bits))
            .map_err(|err| eprintln!("Aviso de áudio (seguindo sem som): {}", err))
            .ok();

        Self {
            sink: AudioSink { queue, enabled: stream.is_some() },
            _stream: stream,
            volume_bits,
        }
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume_bits
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn sink(&self) -> AudioSink {
        self.sink.clone()
    }

    pub fn push_samples(&self, interleaved_stereo: &[f32]) {
        self.sink.push_samples(interleaved_stereo);
    }

    pub fn clear(&self) {
        if let Ok(mut state) = self.sink.queue.lock() {
            state.frames.clear();
            state.generation = state.generation.wrapping_add(1);
        }
    }

    pub(crate) fn configure_main_console(&self, n64: bool) {
        if let Ok(mut state) = self.sink.queue.lock() {
            state.frames.clear();
            state.generation = state.generation.wrapping_add(1);
            state.start_buffer_frames = if n64 { N64_BUFFER_FRAMES } else { START_BUFFER_FRAMES };
            state.follow_source_clock = n64;
        }
    }

    fn init_stream(
        queue: Arc<Mutex<AudioQueue>>,
        volume_bits: Arc<AtomicU32>,
    ) -> Result<cpal::Stream, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "Nenhum dispositivo de saída de áudio encontrado".to_string())?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Falha ao obter configuração de áudio: {}", e))?;

        let device_rate = supported.sample_rate().0 as f64;
        let channels = supported.channels() as usize;
        let config: cpal::StreamConfig = supported.into();

        let step_ratio = SOURCE_SAMPLE_RATE / device_rate.max(1.0);
        let mut phase = 0.0f64;
        let mut playing = false;
        let mut generation = 0;
        let mut correction = 0.0_f64;

        let stream = device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    let vol = f32::from_bits(volume_bits.load(Ordering::Relaxed));
                    let mut state = match queue.lock() {
                        Ok(guard) => guard,
                        Err(_) => {
                            data.fill(0.0);
                            return;
                        }
                    };

                    if state.generation != generation {
                        generation = state.generation;
                        playing = false;
                        phase = 0.0;
                        correction = 0.0;
                    }
                    let start_buffer_frames = state.start_buffer_frames;
                    let follow_source_clock = state.follow_source_clock;
                    let q = &mut state.frames;
                    let mut resume_at = start_buffer_frames;
                    if follow_source_clock {
                        let block_frames = data.len() / channels;
                        let block_source_frames = (block_frames as f64 * step_ratio).ceil() as usize;
                        resume_at = resume_at.max(block_source_frames + 2).min(MAX_BUFFER_FRAMES);
                        let target = resume_at.max(block_source_frames + start_buffer_frames / 2);
                        // Emulation and the audio device have separate clocks.
                        // Follow slow drift without dropping or repeating blocks.
                        let error = (q.len() as f64 - target as f64) / target as f64;
                        let desired = (error * 0.01).clamp(-0.005, 0.005);
                        correction += (desired - correction) * 0.04;
                    }
                    let step = step_ratio * (1.0 + correction);

                    for frame in data.chunks_mut(channels) {
                        if !playing && q.len() >= resume_at {
                            playing = true;
                        }
                        if !playing || q.len() < 2 {
                            playing = false;
                            phase = 0.0;
                            frame.fill(0.0);
                            continue;
                        }

                        let (current, next) = (q[0], q[1]);
                        let fraction = phase as f32;
                        let left = current.0 + (next.0 - current.0) * fraction;
                        let right = current.1 + (next.1 - current.1) * fraction;
                        phase += step;
                        while phase >= 1.0 {
                            phase -= 1.0;
                            q.pop_front();
                        }

                        let l = (left * vol).clamp(-1.0, 1.0);
                        let r = (right * vol).clamp(-1.0, 1.0);
                        if channels == 1 {
                            frame[0] = (l + r) * 0.5;
                        } else {
                            frame[0] = l;
                            frame[1] = r;
                            for ch in frame.iter_mut().skip(2) {
                                *ch = 0.0;
                            }
                        }
                    }
                },
                |err| eprintln!("Erro na stream de áudio: {}", err),
                None,
            )
            .map_err(|e| format!("Falha ao criar stream de áudio: {}", e))?;

        stream
            .play()
            .map_err(|e| format!("Falha ao iniciar reprodução de áudio: {}", e))?;

        Ok(stream)
    }
}
