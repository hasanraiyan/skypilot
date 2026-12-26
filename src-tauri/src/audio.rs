use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TARGET_RATE: usize = 16000;
/// 100 ms per WebSocket audio packet (1600 samples * 2 bytes = 3200 bytes PCM).
/// Cuts JSON frame overhead ~10x compared to forwarding raw cpal callbacks.
const BATCH_SAMPLES: usize = 1600;
/// Keep 2x 100 ms pre-roll chunks so the first syllable is never clipped when VAD opens.
const PREROLL_CHUNKS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    SpeechStarted,
    SpeechEnded,
}

/// Real-time 24 kHz mono PCM player for Gemini Live audio output.
/// Supports instant flush/clear for barge-in or emergency stop.
pub struct AudioPlayer {
    queue: Arc<Mutex<VecDeque<f32>>>,
    current_rms: Arc<AtomicU32>,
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
        let device_name = device
            .name()
            .unwrap_or_else(|_| "Unknown Speaker".to_string());
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Audio output config failed for '{device_name}': {e}"))?;

        let output_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let queue = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(
            output_rate as usize * 2,
        )));
        let current_rms = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let q_cb = Arc::clone(&queue);
        let rms_cb = Arc::clone(&current_rms);

        let err_fn = |_| {};
        let config: StreamConfig = supported.clone().into();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => device
                .build_output_stream(
                    &config,
                    move |data: &mut [f32], _| {
                        let mut q = q_cb.lock().unwrap();
                        let mut sum_sq = 0.0f32;
                        let mut n = 0usize;
                        for frame in data.chunks_mut(channels) {
                            let sample = q.pop_front().unwrap_or(0.0);
                            sum_sq += sample * sample;
                            n += 1;
                            for ch in frame.iter_mut() {
                                *ch = sample;
                            }
                        }
                        let rms = if n > 0 { (sum_sq / n as f32).sqrt() } else { 0.0 };
                        rms_cb.store(rms.to_bits(), Ordering::Relaxed);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| {
                    format!("build_output_stream(f32) failed for '{device_name}': {e}")
                })?,
            SampleFormat::I16 => device
                .build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        let mut q = q_cb.lock().unwrap();
                        let mut sum_sq = 0.0f32;
                        let mut n = 0usize;
                        for frame in data.chunks_mut(channels) {
                            let f = q.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0);
                            sum_sq += f * f;
                            n += 1;
                            let sample = (f * 32767.0) as i16;
                            for ch in frame.iter_mut() {
                                *ch = sample;
                            }
                        }
                        let rms = if n > 0 { (sum_sq / n as f32).sqrt() } else { 0.0 };
                        rms_cb.store(rms.to_bits(), Ordering::Relaxed);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| {
                    format!("build_output_stream(i16) failed for '{device_name}': {e}")
                })?,
            other => {
                return Err(format!(
                    "Unsupported output format on '{device_name}': {other:?}"
                ))
            }
        };

        stream
            .play()
            .map_err(|e| format!("Audio stream play failed for '{device_name}': {e}"))?;

        Ok(Self {
            queue,
            current_rms,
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
        self.current_rms.store(0.0f32.to_bits(), Ordering::Relaxed);
    }

    /// Returns a cloned handle to the live playback RMS (0.0..=1.0) for lip-sync UI polling.
    pub fn playback_rms_handle(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.current_rms)
    }

    pub fn has_pending(&self) -> bool {
        self.queue.lock().map(|q| !q.is_empty()).unwrap_or(false)
    }
}

/// Computes RMS loudness of a mono PCM chunk (0.0..=1.0).
pub fn rms_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

/// Normalizes quiet Bluetooth headset mics (e.g. peak ~0.011) up toward clear speech level
/// with a capped gain and soft `tanh` limiter so loud voices never clip.
fn normalize_voice_gain(samples: &[f32]) -> Vec<f32> {
    let peak = samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    if peak < 0.001 || peak >= 0.25 {
        return samples.to_vec();
    }
    let gain = (0.35 / peak).clamp(1.0, 22.0);
    samples.iter().map(|&s| (s * gain).tanh()).collect()
}

/// Silence-gated, 100 ms-batched mic pipeline:
/// - Never transmits pure silence/HFP hiss (0 audio tokens when quiet).
/// - Buffers 200 ms pre-roll so the opening syllable isn't cut off.
/// - Normalizes quiet Bluetooth HFP mics cleanly before sending to Gemini Live.
/// - Emits `SpeechStarted` / `SpeechEnded` so `agent.rs` sends `audioStreamEnd: true`.
struct GatedMicPipeline {
    batch: Vec<f32>,
    preroll: VecDeque<String>,
    speaking: bool,
    voiced_since: Option<Instant>,
    last_voiced_at: Option<Instant>,
}

impl GatedMicPipeline {
    /// Tuned for quiet Windows Bluetooth HFP mics (Rockerz 412 measured at ~0.011 peak).
    const THRESHOLD_RMS: f32 = 0.0022;
    const THRESHOLD_PEAK: f32 = 0.0065;
    const MIN_SPEECH: Duration = Duration::from_millis(80);
    const END_SILENCE: Duration = Duration::from_millis(600);

    fn new() -> Self {
        Self {
            batch: Vec::with_capacity(BATCH_SAMPLES * 2),
            preroll: VecDeque::with_capacity(PREROLL_CHUNKS),
            speaking: false,
            voiced_since: None,
            last_voiced_at: None,
        }
    }

    fn reset(&mut self) -> Option<VadEvent> {
        self.batch.clear();
        self.preroll.clear();
        self.voiced_since = None;
        self.last_voiced_at = None;
        if self.speaking {
            self.speaking = false;
            Some(VadEvent::SpeechEnded)
        } else {
            None
        }
    }

    fn push_resampled(&mut self, samples_16k: &[f32], now: Instant) -> (Vec<String>, Option<VadEvent>) {
        let mut to_send = Vec::new();
        let mut event = None;
        self.batch.extend_from_slice(samples_16k);

        while self.batch.len() >= BATCH_SAMPLES {
            let chunk: Vec<f32> = self.batch.drain(..BATCH_SAMPLES).collect();
            let rms = rms_level(&chunk);
            let peak = chunk.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            let is_voice = rms >= Self::THRESHOLD_RMS || peak >= Self::THRESHOLD_PEAK;
            let boosted = if is_voice {
                normalize_voice_gain(&chunk)
            } else {
                chunk
            };
            let b64 = encode_pcm16_b64(&boosted);

            if is_voice {
                self.last_voiced_at = Some(now);
                let started = *self.voiced_since.get_or_insert(now);
                if !self.speaking && now.duration_since(started) >= Self::MIN_SPEECH {
                    self.speaking = true;
                    event = Some(VadEvent::SpeechStarted);
                    // Flush pre-roll so the beginning of the word is preserved
                    while let Some(pre) = self.preroll.pop_front() {
                        to_send.push(pre);
                    }
                    to_send.push(b64);
                } else if self.speaking {
                    to_send.push(b64);
                } else {
                    self.push_preroll(b64);
                }
            } else if self.speaking {
                // Keep sending brief tail hangover until END_SILENCE elapses
                to_send.push(b64);
                if let Some(last) = self.last_voiced_at {
                    if now.duration_since(last) >= Self::END_SILENCE {
                        self.speaking = false;
                        self.voiced_since = None;
                        self.last_voiced_at = None;
                        self.preroll.clear();
                        event = Some(VadEvent::SpeechEnded);
                    }
                }
            } else {
                // Quiet: hold only pre-roll locally, transmit 0 bytes!
                self.voiced_since = None;
                self.push_preroll(b64);
            }
        }

        (to_send, event)
    }

    fn push_preroll(&mut self, b64: String) {
        if self.preroll.len() >= PREROLL_CHUNKS {
            self.preroll.pop_front();
        }
        self.preroll.push_back(b64);
    }
}

fn encode_pcm16_b64(samples: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let s16 = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        bytes.extend_from_slice(&s16.to_le_bytes());
    }
    BASE64.encode(bytes)
}

fn resample_to_16k(mono: &[f32], in_rate: u32) -> Vec<f32> {
    if mono.is_empty() || in_rate == TARGET_RATE as u32 {
        return mono.to_vec();
    }
    let ratio = in_rate as f64 / TARGET_RATE as f64;
    let out_len = (mono.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - idx as f64) as f32;
        let s0 = mono.get(idx).copied().unwrap_or(0.0);
        let s1 = mono.get(idx + 1).copied().unwrap_or(s0);
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicTestResult {
    pub device_name: String,
    pub sample_rate: u32,
    pub callbacks: usize,
    pub peak: f32,
    pub avg_rms: f32,
    pub verdict: String,
}

/// Records ~3 seconds from the chosen (or default) microphone, emitting live RMS levels
/// so the UI can show a real-time green meter bar and diagnose quiet/muted headsets.
pub fn test_microphone(
    preferred_name: Option<String>,
    mut on_level: impl FnMut(f32),
) -> Result<MicTestResult, String> {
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
    let device_name = device.name().unwrap_or_else(|_| "Unknown Mic".to_string());
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Mic config failed for '{device_name}': {e}"))?;

    let sample_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let config: StreamConfig = supported.clone().into();
    let stats = Arc::new(Mutex::new((0usize, 0.0f32, 0.0f64, 0.0f32))); // (cb, peak, sum_sq, latest_rms)
    let stats_cb = Arc::clone(&stats);
    let err_fn = |_| {};

    let record_mono = move |mono: Vec<f32>| {
        if mono.is_empty() {
            return;
        }
        let rms = rms_level(&mono);
        let peak = mono.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        let mut st = stats_cb.lock().unwrap();
        st.0 += 1;
        if peak > st.1 {
            st.1 = peak;
        }
        st.2 += (rms as f64) * (rms as f64);
        st.3 = rms;
    };

    let stream = match supported.sample_format() {
        SampleFormat::F32 => {
            let cb = record_mono;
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
                .map_err(|e| format!("build_input_stream(f32) failed: {e}"))?
        }
        SampleFormat::I16 => {
            let cb = record_mono;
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
                .map_err(|e| format!("build_input_stream(i16) failed: {e}"))?
        }
        other => return Err(format!("Unsupported mic sample format: {other:?}")),
    };

    stream.play().map_err(|e| format!("Mic play failed: {e}"))?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(3000) {
        std::thread::sleep(Duration::from_millis(50));
        let cur = stats.lock().map(|s| s.3).unwrap_or(0.0);
        on_level(cur);
    }
    drop(stream);
    on_level(0.0);

    let st = stats.lock().unwrap();
    let avg_rms = if st.0 > 0 {
        (st.2 / st.0 as f64).sqrt() as f32
    } else {
        0.0
    };
    let verdict = if st.1 >= 0.05 {
        "ok".to_string()
    } else if st.1 >= 0.008 {
        "quiet".to_string()
    } else {
        "silent".to_string()
    };

    Ok(MicTestResult {
        device_name,
        sample_rate,
        callbacks: st.0,
        peak: st.1,
        avg_rms,
        verdict,
    })
}

/// Captures microphone audio (matching `preferred_name` if provided, otherwise default),
/// resamples to 16 kHz mono, batches into 100 ms silence-gated chunks, shields against
/// AI playback echo (`ai_speaking`), honors `mic_muted`, and emits `VadEvent` transitions.
pub fn start_mic_stream_16k(
    tx: tokio::sync::mpsc::UnboundedSender<String>,
    vad_tx: tokio::sync::mpsc::UnboundedSender<VadEvent>,
    preferred_name: Option<String>,
    mic_muted: Arc<AtomicBool>,
    ai_speaking: Arc<AtomicBool>,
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
        "{name} ({in_rate} Hz, {channels} ch, {:?}, 100ms silence-gated)",
        supported.sample_format()
    );
    let config: StreamConfig = supported.clone().into();
    let err_fn = |_| {};
    let pipe = Arc::new(Mutex::new(GatedMicPipeline::new()));
    let peak_tracker = Arc::new(Mutex::new((0.0f32, Instant::now())));

    let handle_mono = move |mono: Vec<f32>| {
        if mono.is_empty() {
            return;
        }
        // Half-duplex echo shield + mute: flush cleanly without streaming silence/echo!
        if mic_muted.load(Ordering::SeqCst) || ai_speaking.load(Ordering::SeqCst) {
            if let Ok(mut p) = pipe.lock() {
                if let Some(ev) = p.reset() {
                    let _ = vad_tx.send(ev);
                }
            }
            return;
        }
        let samples_16k = resample_to_16k(&mono, in_rate);
        let chunk_rms = rms_level(&samples_16k);
        if let Ok(mut pt) = peak_tracker.lock() {
            if chunk_rms > pt.0 {
                pt.0 = chunk_rms;
            }
            if pt.1.elapsed() >= Duration::from_secs(4) {
                if pt.0 > 0.0005 {
                    eprintln!("[skypilot-mic] peak_rms={:.4}", pt.0);
                }
                pt.0 = 0.0;
                pt.1 = Instant::now();
            }
        }
        if let Ok(mut p) = pipe.lock() {
            let (chunks, ev) = p.push_resampled(&samples_16k, Instant::now());
            for b64 in chunks {
                let _ = tx.send(b64);
            }
            if let Some(e) = ev {
                let _ = vad_tx.send(e);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_never_transmits_and_speech_triggers_preroll_and_end() {
        let mut pipe = GatedMicPipeline::new();
        let t0 = Instant::now();
        let silent = vec![0.0005f32; BATCH_SAMPLES];
        let loud = vec![0.011f32; BATCH_SAMPLES]; // matches Rockerz 412 real peak!

        // 300 ms of silence -> 0 packets sent
        let (out1, ev1) = pipe.push_resampled(&silent, t0);
        assert!(out1.is_empty());
        assert_eq!(ev1, None);
        let (out2, ev2) = pipe.push_resampled(&silent, t0 + Duration::from_millis(100));
        assert!(out2.is_empty());
        assert_eq!(ev2, None);

        // First voiced chunk arms voiced_since, second (>80 ms) opens gate + flushes pre-roll
        let (out3, ev3) = pipe.push_resampled(&loud, t0 + Duration::from_millis(200));
        assert!(out3.is_empty());
        assert_eq!(ev3, None);
        let (out4, ev4) = pipe.push_resampled(&loud, t0 + Duration::from_millis(320));
        assert_eq!(ev4, Some(VadEvent::SpeechStarted));
        assert!(out4.len() >= 2, "expected pre-roll + current chunk");

        // Silence past END_SILENCE emits SpeechEnded
        let (_, ev5) = pipe.push_resampled(&silent, t0 + Duration::from_millis(1000));
        assert_eq!(ev5, Some(VadEvent::SpeechEnded));

        // Back to silence -> 0 packets sent again
        let (out6, ev6) = pipe.push_resampled(&silent, t0 + Duration::from_millis(1200));
        assert!(out6.is_empty());
        assert_eq!(ev6, None);
    }

    #[test]
    fn quiet_voice_boost_normalizes_without_clipping() {
        let quiet = vec![0.011f32; 160];
        let boosted = normalize_voice_gain(&quiet);
        assert!(boosted[0] > 0.2 && boosted[0] <= 1.0);
    }

    #[test]
    fn resample_48k_to_16k_exact_length() {
        let input = vec![0.5f32; 4800];
        let out = resample_to_16k(&input, 48000);
        assert_eq!(out.len(), 1600);
    }
}
