use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

const SOURCE_SAMPLE_RATE: f64 = 44_100.0;
const MAX_BUFFER_FRAMES: usize = 8192;
const START_BUFFER_FRAMES: usize = 1323; // 30 ms at 44.1 kHz

/// Real-time stereo audio output stream backed by `cpal`.
pub struct AudioOutput {
    _stream: Option<cpal::Stream>,
    sink: AudioSink,
    volume_bits: Arc<AtomicU32>,
}

#[derive(Clone)]
pub(crate) struct AudioSink {
    queue: Arc<Mutex<VecDeque<(f32, f32)>>>,
    enabled: bool,
}

impl AudioSink {
    pub(crate) fn push_samples(&self, interleaved_stereo: &[f32]) {
        if !self.enabled || interleaved_stereo.is_empty() {
            return;
        }
        if let Ok(mut queue) = self.queue.lock() {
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
        Self::with_start_buffer(initial_volume, START_BUFFER_FRAMES)
    }

    pub(crate) fn ps1(initial_volume: f32) -> Self {
        Self::with_start_buffer(initial_volume, 2646) // 60 ms at 44.1 kHz.
    }

    fn with_start_buffer(initial_volume: f32, start_buffer_frames: usize) -> Self {
        let queue = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_BUFFER_FRAMES)));
        let volume_bits = Arc::new(AtomicU32::new(initial_volume.clamp(0.0, 1.0).to_bits()));

        let stream = Self::init_stream(Arc::clone(&queue), Arc::clone(&volume_bits), start_buffer_frames)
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
        if let Ok(mut q) = self.sink.queue.lock() {
            q.clear();
        }
    }

    fn init_stream(
        queue: Arc<Mutex<VecDeque<(f32, f32)>>>,
        volume_bits: Arc<AtomicU32>,
        start_buffer_frames: usize,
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

        let stream = device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    let vol = f32::from_bits(volume_bits.load(Ordering::Relaxed));
                    let mut q = match queue.lock() {
                        Ok(guard) => guard,
                        Err(_) => {
                            data.fill(0.0);
                            return;
                        }
                    };

                    for frame in data.chunks_mut(channels) {
                        if !playing && q.len() >= start_buffer_frames {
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
                        phase += step_ratio;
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
