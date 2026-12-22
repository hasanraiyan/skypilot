use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

fn main() {
    let host = cpal::default_host();
    let devices: Vec<_> = host.input_devices().expect("input_devices").collect();
    println!("Found {} input devices:\n", devices.len());

    for dev in devices {
        let name = dev.name().unwrap_or_else(|_| "?".into());
        let cfg = match dev.default_input_config() {
            Ok(c) => c,
            Err(e) => {
                println!("  [ERR] {name}: {e}");
                continue;
            }
        };
        let rate = cfg.sample_rate().0;
        let ch = cfg.channels() as usize;
        let fmt = cfg.sample_format();
        let stats = Arc::new(Mutex::new((0usize, 0.0f32, 0.0f64))); // (callbacks, peak, sum_sq_frames)
        let stats_cb = Arc::clone(&stats);
        let sc: cpal::StreamConfig = cfg.clone().into();

        let stream_res = match fmt {
            SampleFormat::F32 => dev.build_input_stream(
                &sc,
                move |data: &[f32], _| {
                    let mut st = stats_cb.lock().unwrap();
                    st.0 += 1;
                    for &s in data {
                        let a = s.abs();
                        if a > st.1 {
                            st.1 = a;
                        }
                        st.2 += (s as f64) * (s as f64);
                    }
                },
                |e| eprintln!("    stream err: {e}"),
                None,
            ),
            SampleFormat::I16 => dev.build_input_stream(
                &sc,
                move |data: &[i16], _| {
                    let mut st = stats_cb.lock().unwrap();
                    st.0 += 1;
                    for &s in data {
                        let f = s as f32 / 32768.0;
                        let a = f.abs();
                        if a > st.1 {
                            st.1 = a;
                        }
                        st.2 += (f as f64) * (f as f64);
                    }
                },
                |e| eprintln!("    stream err: {e}"),
                None,
            ),
            _ => {
                println!("  [SKIP] {name}: unsupported format {fmt:?}");
                continue;
            }
        };

        let Ok(stream) = stream_res else {
            println!("  [ERR] {name}: failed to build stream");
            continue;
        };
        if let Err(e) = stream.play() {
            println!("  [ERR] {name}: play failed: {e}");
            continue;
        }
        println!("  [TESTING 2.5s — SPEAK NOW!] {name} ({rate} Hz, {ch} ch, {fmt:?})");
        thread::sleep(Duration::from_millis(2500));
        drop(stream);

        let st = stats.lock().unwrap();
        let approx_rms = if st.0 > 0 { (st.2 / (st.0 * 480).max(1) as f64).sqrt() } else { 0.0 };
        println!("    -> callbacks={}, peak={:.5}, approx_rms={:.5}\n", st.0, st.1, approx_rms);
    }
}
