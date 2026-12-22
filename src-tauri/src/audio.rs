use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    SpeechStarted,
    SpeechEnded,
}

/// Real-time 24 kHz mono PCM player for Gemini Live audio output.
/// Supports instant flush/clear for barge-in or emergency stop.
pub struct AudioPlayer {
    queue: Arc<Mutex<VecDeque<f32>>>,
    _stream: Option<cpal::Stream>,
    output_rate: u32,
    pub device_name: String,
}

unsafe impl Send for AudioPlayer {}
unsafe impl Sync for AudioPlayer {}

/// Lists all available audio output devices (speakers / Bluetooth headsets).
pub fn list_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    devices.filter_map(|d| d.name().ok()).collect()
}

/// Lists all available audio input devices (so the user can pick their headset mic).
pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    devices.filter_map(|d| d.name().ok()).collect()
}

impl AudioPlayer {
    pub fn new(preferred_name: Option<String>) -> Result<Self, String> {
        let host = cpal::default_host();
        let chosen = preferred_name.as_deref().and_then(|target| {
            if target.trim().is_empty() {
                return None;
            }
            host.output_devices().ok().and_then(|mut devs| {
                devs.find(|d| {
                    d.name()
                        .map(|n| n == target || n.to_lowercase().contains(&target.to_lowercase()))
                        .unwrap_or(false)
                })
            })
        });
        let device = chosen
            .or_else(|| host.default_output_device())
            .ok_or_else(|| "No default audio output device found.".to_string())?;
        let device_name = device.name().unwrap_or_else(|_| "Unknown Speaker".to_string());
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Audio output config failed for '{device_name}': {e}"))?;

        let output_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let queue = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(
            output_rate as usize * 2,
        )));
        let q_cb = Arc::clone(&queue);

        let err_fn = |_| {};
        let config: StreamConfig = supported.clone().into();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => device
                .build_output_stream(
                    &config,
                    move |data: &mut [f32], _| {
                        let mut q = q_cb.lock().unwrap();
                        for frame in data.chunks_mut(channels) {
                            let sample = q.pop_front().unwrap_or(0.0);
                            for ch in frame.iter_mut() {
                                *ch = sample;
                            }
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_output_stream(f32) failed for '{device_name}': {e}"))?,
            SampleFormat::I16 => device
                .build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        let mut q = q_cb.lock().unwrap();
                        for frame in data.chunks_mut(channels) {
                            let sample =
                                (q.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0) * 32767.0) as i16;
                            for ch in frame.iter_mut() {
                                *ch = sample;
                            }
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_output_stream(i16) failed for '{device_name}': {e}"))?,
            other => return Err(format!("Unsupported output format on '{device_name}': {other:?}")),
        };

        stream
            .play()
            .map_err(|e| format!("Audio stream play failed for '{device_name}': {e}"))?;

        Ok(Self {
            queue,
            _stream: Some(stream),
            output_rate,
            device_name,
        })
    }

    /// Decodes base64 16-bit little-endian PCM at 24 kHz from Gemini Live and queues it for playback.
    pub fn push_pcm24k_base64(&self, b64: &str) {
        let Ok(bytes) = BASE64.decode(b64) else {
            return;
        };
        if bytes.len() < 2 {
            return;
        }
        let samples_24k: Vec<f32> = bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect();

        let mut q = self.queue.lock().unwrap();
        if self.output_rate == 24000 {
            q.extend(samples_24k);
        } else {
            let ratio = self.output_rate as f64 / 24000.0;
            let out_len = (samples_24k.len() as f64 * ratio).round() as usize;
            for i in 0..out_len {
                let src_pos = i as f64 / ratio;
                let idx = src_pos.floor() as usize;
                let frac = (src_pos - idx as f64) as f32;
                let s0 = samples_24k.get(idx).copied().unwrap_or(0.0);
                let s1 = samples_24k.get(idx + 1).copied().unwrap_or(s0);
                q.push_back(s0 + (s1 - s0) * frac);
            }
        }
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
    }

    pub fn has_pending(&self) -> bool {
        self.queue.lock().map(|q| !q.is_empty()).unwrap_or(false)
    }
}

/// Lightweight local RMS Voice Activity Detector used to arm a 1-shot screen snapshot
/// when the user begins/finishes speaking without running continuous idle video.
struct LocalVad {
    speaking: bool,
    speech_started_at: Option<Instant>,
    last_voiced_at: Option<Instant>,
}

impl LocalVad {
    const THRESHOLD: f32 = 0.025;
    const MIN_SPEECH: Duration = Duration::from_millis(120);
    const END_SILENCE: Duration = Duration::from_millis(380);

    fn new() -> Self {
        Self {
            speaking: false,
            speech_started_at: None,
            last_voiced_at: None,
        }
    }

    fn process(&mut self, mono: &[f32]) -> Option<VadEvent> {
        if mono.is_empty() {
            return None;
        }
        let sum_sq: f32 = mono.iter().map(|s| s * s).sum();
        let rms = (sum_sq / mono.len() as f32).sqrt();
        let now = Instant::now();

        if rms >= Self::THRESHOLD {
            self.last_voiced_at = Some(now);
            let started = *self.speech_started_at.get_or_insert(now);
            if !self.speaking && now.duration_since(started) >= Self::MIN_SPEECH {
                self.speaking = true;
                return Some(VadEvent::SpeechStarted);
            }
        } else if let Some(last) = self.last_voiced_at {
            if now.duration_since(last) >= Self::END_SILENCE {
                let was_speaking = self.speaking;
                self.speaking = false;
                self.speech_started_at = None;
                self.last_voiced_at = None;
                if was_speaking {
                    return Some(VadEvent::SpeechEnded);
                }
            }
        } else {
            self.speech_started_at = None;
        }
        None
    }
}

/// Captures microphone audio (matching `preferred_name` if provided, otherwise default),
/// resamples to 16 kHz mono 16-bit PCM, honors `mic_muted`, runs local RMS VAD,
/// and sends base64 audio chunks + VAD events.
pub fn start_mic_stream_16k(
    tx: tokio::sync::mpsc::UnboundedSender<String>,
    vad_tx: tokio::sync::mpsc::UnboundedSender<VadEvent>,
    preferred_name: Option<String>,
    mic_muted: Arc<AtomicBool>,
) -> Result<(cpal::Stream, String), String> {
    let host = cpal::default_host();
    let chosen = preferred_name.as_deref().and_then(|target| {
        if target.trim().is_empty() {
            return None;
        }
        host.input_devices().ok().and_then(|mut devs| {
            devs.find(|d| {
                d.name()
                    .map(|n| n == target || n.to_lowercase().contains(&target.to_lowercase()))
                    .unwrap_or(false)
            })
        })
    });
    let device = chosen
        .or_else(|| host.default_input_device())
        .ok_or_else(|| "No microphone found.".to_string())?;
    let name = device.name().unwrap_or_else(|_| "Unknown Mic".to_string());
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Mic config failed for '{name}': {e}"))?;

    let in_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let summary = format!(
        "{name} ({in_rate} Hz, {channels} ch, {:?})",
        supported.sample_format()
    );
    let config: StreamConfig = supported.clone().into();
    let ratio = in_rate as f64 / 16000.0;
    let err_fn = |_| {};
    let vad = Arc::new(Mutex::new(LocalVad::new()));

    let handle_mono = move |mono: Vec<f32>| {
        if mono.is_empty() || mic_muted.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut v) = vad.lock() {
            if let Some(ev) = v.process(&mono) {
                let _ = vad_tx.send(ev);
            }
        }
        let out_len = ((mono.len() as f64) / ratio).floor() as usize;
        if out_len == 0 {
            return;
        }
        let mut bytes = Vec::with_capacity(out_len * 2);
        for i in 0..out_len {
            let src_idx = ((i as f64) * ratio).floor() as usize;
            let sample = mono.get(src_idx).copied().unwrap_or(0.0).clamp(-1.0, 1.0);
            let s16 = (sample * 32767.0) as i16;
            bytes.extend_from_slice(&s16.to_le_bytes());
        }
        let _ = tx.send(BASE64.encode(bytes));
    };

    let stream = match supported.sample_format() {
        SampleFormat::F32 => {
            let cb = handle_mono;
            device
                .build_input_stream(
                    &config,
                    move |data: &[f32], _| {
                        let mono: Vec<f32> = data
                            .chunks(channels)
                            .map(|f| f.iter().copied().sum::<f32>() / channels as f32)
                            .collect();
                        cb(mono);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_input_stream(f32) failed for '{name}': {e}"))?
        }
        SampleFormat::I16 => {
            let cb = handle_mono;
            device
                .build_input_stream(
                    &config,
                    move |data: &[i16], _| {
                        let mono: Vec<f32> = data
                            .chunks(channels)
                            .map(|f| {
                                f.iter().map(|&s| s as f32 / 32768.0).sum::<f32>() / channels as f32
                            })
                            .collect();
                        cb(mono);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_input_stream(i16) failed for '{name}': {e}"))?
        }
        other => {
            return Err(format!(
                "Unsupported mic sample format on '{name}': {other:?}"
            ))
        }
    };

    stream
        .play()
        .map_err(|e| format!("Mic stream play failed for '{name}': {e}"))?;
    Ok((stream, summary))
}
