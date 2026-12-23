//! Native Windows Media Foundation H.264 MP4 screen recorder.
//! Zero external binaries (no ffmpeg), zero console flash, hardware-accelerated when available.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSinkWriter, MFCreateAttributes,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
    MFShutdown, MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MFMediaType_Video, MFSTARTUP_FULL, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetSystemMetrics, CURSORINFO, CURSOR_SHOWING, DI_NORMAL,
    SM_CXSCREEN, SM_CYSCREEN,
};

const TARGET_FPS: u32 = 15;
const BITRATE_BPS: u32 = 3_000_000;
const FRAME_DURATION_100NS: i64 = 10_000_000 / TARGET_FPS as i64;

pub struct MfRecorder {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl MfRecorder {
    pub fn start(output_path: PathBuf) -> Result<Self, String> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

        let handle = thread::spawn(move || {
            let res = run_recorder(output_path, stop_bg, ready_tx);
            if let Err(_e) = res {
                // Error already reported over ready_tx if it occurred during init.
            }
        });

        match ready_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(Ok(())) => Ok(Self {
                stop_flag,
                join: Some(handle),
            }),
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                stop_flag.store(true, Ordering::SeqCst);
                Err("Media Foundation recorder init timed out.".to_string())
            }
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MfRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}

#[inline]
fn pack_u32_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

fn run_recorder(
    output_path: PathBuf,
    stop_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
            let msg = format!("MFStartup failed: {e}");
            let _ = ready_tx.send(Err(msg.clone()));
            CoUninitialize();
            return Err(msg);
        }

        let init_res = (|| -> Result<(IMFSinkWriter, u32, u32, u32), String> {
            let raw_w = GetSystemMetrics(SM_CXSCREEN).max(2) as u32;
            let raw_h = GetSystemMetrics(SM_CYSCREEN).max(2) as u32;
            // H.264 requires even width and height.
            let width = raw_w & !1;
            let height = raw_h & !1;

            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)
                .map_err(|e| format!("MFCreateAttributes failed: {e}"))?;
            let attrs = attrs.ok_or("MFCreateAttributes returned null")?;
            let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);

            let url = HSTRING::from(output_path.to_string_lossy().as_ref());
            let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(&url, None, &attrs)
                .map_err(|e| format!("MFCreateSinkWriterFromURL failed: {e}"))?;

            // Output stream: H.264 MP4
            let out_type: IMFMediaType =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(out) failed: {e}"))?;
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, BITRATE_BPS)
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(TARGET_FPS, 1))
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(|e| e.to_string())?;

            let stream_idx = writer
                .AddStream(&out_type)
                .map_err(|e| format!("AddStream failed: {e}"))?;

            // Input stream: RGB32 (bottom-up DIB — matches GDI GetDIBits natively with zero flip copy!)
            let in_type: IMFMediaType =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(in) failed: {e}"))?;
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(TARGET_FPS, 1))
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(|e| e.to_string())?;

            writer
                .SetInputMediaType(stream_idx, &in_type, None)
                .map_err(|e| format!("SetInputMediaType failed: {e}"))?;
            writer
                .BeginWriting()
                .map_err(|e| format!("BeginWriting failed: {e}"))?;

            Ok((writer, stream_idx, width, height))
        })();

        let (writer, stream_idx, width, height) = match init_res {
            Ok(v) => {
                let _ = ready_tx.send(Ok(()));
                v
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e.clone()));
                let _ = MFShutdown();
                CoUninitialize();
                return Err(e);
            }
        };

        let screen_dc = GetDC(HWND::default());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, width as i32, height as i32);
        let old_obj = SelectObject(mem_dc, bmp);

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: height as i32, // positive = bottom-up RGB32
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let frame_bytes = (width * height * 4) as usize;
        let frame_interval = Duration::from_millis(1000 / TARGET_FPS as u64);
        let mut frame_index: i64 = 0;

        while !stop_flag.load(Ordering::SeqCst) {
            let tick_start = Instant::now();

            let _ = BitBlt(
                mem_dc,
                0,
                0,
                width as i32,
                height as i32,
                screen_dc,
                0,
                0,
                SRCCOPY,
            );

            // Draw real Windows cursor so clicks/glides appear in the video.
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_ok() && (ci.flags.0 & CURSOR_SHOWING.0) != 0 {
                let _ = DrawIconEx(
                    mem_dc,
                    ci.ptScreenPos.x,
                    ci.ptScreenPos.y,
                    ci.hCursor,
                    0,
                    0,
                    0,
                    None,
                    DI_NORMAL,
                );
            }

            if let Ok(buffer) = MFCreateMemoryBuffer(frame_bytes as u32) {
                let buffer: IMFMediaBuffer = buffer;
                let mut ptr: *mut u8 = std::ptr::null_mut();
                if buffer.Lock(&mut ptr, None, None).is_ok() && !ptr.is_null() {
                    let copied = GetDIBits(
                        mem_dc,
                        bmp,
                        0,
                        height,
                        Some(ptr as *mut _),
                        &mut bmi,
                        DIB_RGB_COLORS,
                    );
                    let _ = buffer.Unlock();
                    if copied > 0 {
                        let _ = buffer.SetCurrentLength(frame_bytes as u32);
                        if let Ok(sample) = MFCreateSample() {
                            let sample: IMFSample = sample;
                            let _ = sample.AddBuffer(&buffer);
                            let _ = sample.SetSampleTime(frame_index * FRAME_DURATION_100NS);
                            let _ = sample.SetSampleDuration(FRAME_DURATION_100NS);
                            let _ = writer.WriteSample(stream_idx, &sample);
                            frame_index += 1;
                        }
                    }
                }
            }

            let elapsed = tick_start.elapsed();
            if elapsed < frame_interval {
                thread::sleep(frame_interval - elapsed);
            }
        }

        let _ = writer.Finalize();

        SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);

        let _ = MFShutdown();
        CoUninitialize();
    }
    Ok(())
}
