use crate::vision_policy::{THUMB_H, THUMB_LEN, THUMB_W};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, ImageFormat, RgbaImage};
use serde::Serialize;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureResult {
    pub width: u32,
    pub height: u32,
    pub capture_ms: f64,
    pub encode_ms: f64,
    pub method: String,
    pub image_data_url: String,
}

struct CaptureRequest {
    hwnd: Option<isize>,
    reply: mpsc::Sender<Result<CaptureResult, String>>,
}

static WORKER_TX: OnceLock<Mutex<mpsc::Sender<CaptureRequest>>> = OnceLock::new();

fn ensure_worker() -> &'static Mutex<mpsc::Sender<CaptureRequest>> {
    WORKER_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<CaptureRequest>();
        thread::spawn(move || {
            unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }
            // Reuse a single D3D11 + WinRT device across captures to avoid cold-init overhead.
            let mut cached_device = create_d3d_device().ok();

            while let Ok(req) = rx.recv() {
                if cached_device.is_none() {
                    cached_device = create_d3d_device().ok();
                }
                let result = match cached_device.as_ref() {
                    Some((d3d_device, winrt_device)) => {
                        capture_with_device(d3d_device, winrt_device, req.hwnd)
                    }
                    None => Err("Failed to initialize Direct3D11 device for WGC.".to_string()),
                };
                if result.is_err() {
                    // Reset cached device in case of GPU reset / driver change.
                    if let Err(ref msg) = result {
                        if msg.contains("Device") || msg.contains("DXGI") {
                            cached_device = None;
                        }
                    }
                }
                let _ = req.reply.send(result);
            }
        });
        Mutex::new(tx)
    })
}

fn create_d3d_device() -> Result<(ID3D11Device, IDirect3DDevice), String> {
    unsafe {
        let mut device: Option<ID3D11Device> = None;
        let feature_levels = [D3D_FEATURE_LEVEL_11_0];
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;

        let device = device.ok_or("D3D11CreateDevice returned null device")?;
        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| format!("Cast to IDXGIDevice failed: {e}"))?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
            .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice failed: {e}"))?;
        let winrt_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| format!("Cast to IDirect3DDevice failed: {e}"))?;
        Ok((device, winrt_device))
    }
}

fn create_capture_item(hwnd: Option<isize>) -> Result<GraphicsCaptureItem, String> {
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| format!("IGraphicsCaptureItemInterop unavailable: {e}"))?;
    unsafe {
        match hwnd {
            Some(h) if h != 0 => interop
                .CreateForWindow(HWND(h as *mut _))
                .map_err(|e| format!("CreateForWindow failed (target may be minimized/protected): {e}")),
            _ => {
                let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
                interop
                    .CreateForMonitor(monitor)
                    .map_err(|e| format!("CreateForMonitor failed: {e}"))
            }
        }
    }
}

/// Captures a single frame using Windows Graphics Capture (WGC) on a persistent MTA thread
/// with a cached D3D11 device for fast repeat captures.
pub fn capture_single_frame(hwnd: Option<isize>) -> Result<CaptureResult, String> {
    let (reply_tx, reply_rx) = mpsc::channel();
    {
        let tx = ensure_worker()
            .lock()
            .map_err(|_| "Capture worker mutex poisoned".to_string())?;
        tx.send(CaptureRequest { hwnd, reply: reply_tx })
            .map_err(|_| "Capture worker stopped".to_string())?;
    }
    reply_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "Capture worker timed out".to_string())?
}

fn capture_with_device(
    d3d_device: &ID3D11Device,
    winrt_device: &IDirect3DDevice,
    hwnd: Option<isize>,
) -> Result<CaptureResult, String> {
    let t_start = Instant::now();
    let item = create_capture_item(hwnd)?;
    let size = item
        .Size()
        .map_err(|e| format!("item.Size() failed: {e}"))?;

    if size.Width <= 0 || size.Height <= 0 {
        return Err("Target window has zero size (is it minimized?).".to_string());
    }

    let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|e| format!("CreateFreeThreaded failed: {e}"))?;

    let session = frame_pool
        .CreateCaptureSession(&item)
        .map_err(|e| format!("CreateCaptureSession failed: {e}"))?;

    let (tx, rx) = mpsc::channel();
    let token = frame_pool
        .FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
            move |pool, _| {
                if let Some(pool) = pool {
                    if let Ok(frame) = pool.TryGetNextFrame() {
                        let _ = tx.send(frame);
                    }
                }
                Ok(())
            },
        ))
        .map_err(|e| format!("FrameArrived registration failed: {e}"))?;

    session
        .StartCapture()
        .map_err(|e| format!("StartCapture failed: {e}"))?;

    let frame = rx
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "Timed out waiting for WGC frame (window may be minimized or blocked).".to_string())?;

    let surface = frame
        .Surface()
        .map_err(|e| format!("frame.Surface() failed: {e}"))?;
    let access: IDirect3DDxgiInterfaceAccess = surface
        .cast()
        .map_err(|e| format!("IDirect3DDxgiInterfaceAccess cast failed: {e}"))?;
    let src_texture: ID3D11Texture2D = unsafe {
        access
            .GetInterface()
            .map_err(|e| format!("GetInterface ID3D11Texture2D failed: {e}"))?
    };

    let (width, height, rgba_bytes) = read_texture_rgba(d3d_device, &src_texture)?;
    let capture_ms = t_start.elapsed().as_secs_f64() * 1000.0;

    let _ = frame_pool.RemoveFrameArrived(token);
    drop(frame);
    let _ = session.Close();
    let _ = frame_pool.Close();

    let t_encode = Instant::now();
    let img = RgbaImage::from_raw(width, height, rgba_bytes)
        .ok_or("Failed to construct RGBA image buffer")?;

    let preview = if width > 960 {
        let new_h = ((height as f64) * (960.0 / width as f64)).round() as u32;
        image::imageops::resize(&img, 960, new_h, FilterType::Triangle)
    } else {
        img
    };

    let mut png_bytes = Vec::new();
    preview
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    let encoded = BASE64.encode(png_bytes);
    let encode_ms = t_encode.elapsed().as_secs_f64() * 1000.0;

    Ok(CaptureResult {
        width,
        height,
        capture_ms,
        encode_ms,
        method: "Windows Graphics Capture (WGC)".to_string(),
        image_data_url: format!("data:image/png;base64,{encoded}"),
    })
}

/// Encoded live JPEG frame + tiny 16×10 grayscale thumbnail for perceptual diffing.
#[derive(Clone)]
pub struct LiveFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub jpeg_bytes: usize,
    pub jpeg_b64: String,
    pub thumb: [u8; THUMB_LEN],
    pub encode_ms: f64,
}

fn compute_thumbnail(img: &RgbaImage) -> [u8; THUMB_LEN] {
    let tiny = image::imageops::resize(img, THUMB_W as u32, THUMB_H as u32, FilterType::Nearest);
    let mut out = [0u8; THUMB_LEN];
    for (i, px) in tiny.pixels().enumerate() {
        if i >= THUMB_LEN {
            break;
        }
        // Standard luma weighting (BT.601)
        let luma = (0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32).round();
        out[i] = luma.clamp(0.0, 255.0) as u8;
    }
    out
}

fn encode_jpeg_q72(img: &RgbaImage) -> Result<(Vec<u8>, f64), String> {
    let t0 = Instant::now();
    // Triangle filter downscale to 1024px gives smooth, legible small text without Nearest-neighbor jaggedness.
    let preview = if img.width() > 1024 {
        let new_h = ((img.height() as f64) * (1024.0 / img.width() as f64)).round() as u32;
        image::imageops::resize(img, 1024, new_h, FilterType::Triangle)
    } else {
        img.clone()
    };
    let rgb = image::DynamicImage::ImageRgba8(preview).to_rgb8();
    let mut out = Vec::with_capacity(64 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut out, 72);
    enc.encode_image(&rgb)
        .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok((out, t0.elapsed().as_secs_f64() * 1000.0))
}

/// Persistent zero-flicker WGC monitor stream for Adaptive Vision.
/// Keeps ONE `GraphicsCaptureSession` open so Windows never flickers its border,
/// and only encodes JPEG frames when `armed` or `capture_requested` is set (0% idle CPU).
pub struct LiveScreenStream {
    armed: Arc<AtomicBool>,
    capture_requested: Arc<AtomicBool>,
    latest_frame: Arc<Mutex<Option<LiveFrame>>>,
    stop_tx: mpsc::Sender<()>,
}

impl LiveScreenStream {
    pub fn start_primary_monitor() -> Result<Self, String> {
        let armed = Arc::new(AtomicBool::new(false));
        let capture_requested = Arc::new(AtomicBool::new(false));
        let latest_frame: Arc<Mutex<Option<LiveFrame>>> = Arc::new(Mutex::new(None));

        let armed_bg = Arc::clone(&armed);
        let req_bg = Arc::clone(&capture_requested);
        let latest_bg = Arc::clone(&latest_frame);
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        thread::spawn(move || {
            unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            }
            let init = (|| -> Result<_, String> {
                let (d3d_device, winrt_device) = create_d3d_device()?;
                let item = create_capture_item(None)?;
                let size = item.Size().map_err(|e| format!("item.Size() failed: {e}"))?;
                let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                    &winrt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    size,
                )
                .map_err(|e| format!("CreateFreeThreaded failed: {e}"))?;
                let session = frame_pool
                    .CreateCaptureSession(&item)
                    .map_err(|e| format!("CreateCaptureSession failed: {e}"))?;
                // Suppress yellow capture border on Windows 11 when permitted
                let _ = session.SetIsBorderRequired(false);
                let _ = session.SetIsCursorCaptureEnabled(true);
                session
                    .StartCapture()
                    .map_err(|e| format!("StartCapture failed: {e}"))?;
                Ok((d3d_device, frame_pool, session))
            })();

            let (d3d_device, frame_pool, session) = match init {
                Ok(v) => {
                    let _ = ready_tx.send(Ok(()));
                    v
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };

            let mut last_encoded = Instant::now() - Duration::from_secs(2);
            let mut seq_counter: u64 = 0;
            loop {
                if stop_rx.try_recv().is_ok() {
                    break;
                }
                let force = req_bg.load(Ordering::SeqCst);
                let should_poll = force
                    || (armed_bg.load(Ordering::SeqCst)
                        && last_encoded.elapsed() >= Duration::from_millis(320));

                if should_poll {
                    // Drain the WGC FIFO ring buffer completely so we ALWAYS encode the
                    // genuinely newest frame on screen — never a stale buffered frame!
                    let mut latest_wgc = None;
                    while let Ok(f) = frame_pool.TryGetNextFrame() {
                        latest_wgc = Some(f);
                    }
                    if let Some(frame) = latest_wgc {
                        if let Ok(surface) = frame.Surface() {
                            if let Ok(access) = surface.cast::<IDirect3DDxgiInterfaceAccess>() {
                                if let Ok(tex) = unsafe { access.GetInterface::<ID3D11Texture2D>() } {
                                    if let Ok((w, h, rgba)) = read_texture_rgba(&d3d_device, &tex) {
                                        if let Some(img) = RgbaImage::from_raw(w, h, rgba) {
                                            let thumb = compute_thumbnail(&img);
                                            if let Ok((jpeg_bytes, encode_ms)) = encode_jpeg_q72(&img)
                                            {
                                                let jpeg_len = jpeg_bytes.len();
                                                let jpeg_b64 = BASE64.encode(jpeg_bytes);
                                                seq_counter += 1;
                                                if let Ok(mut g) = latest_bg.lock() {
                                                    *g = Some(LiveFrame {
                                                        seq: seq_counter,
                                                        width: w,
                                                        height: h,
                                                        jpeg_bytes: jpeg_len,
                                                        jpeg_b64,
                                                        thumb,
                                                        encode_ms,
                                                    });
                                                }
                                                last_encoded = Instant::now();
                                                req_bg.store(false, Ordering::SeqCst);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else if force {
                        // Screen is static so WGC had no new frame; clear request so caller can reuse cached frame.
                        req_bg.store(false, Ordering::SeqCst);
                    }
                }
                thread::sleep(Duration::from_millis(60));
            }

            let _ = session.Close();
            let _ = frame_pool.Close();
        });

        ready_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "Live screen stream timed out during init".to_string())??;

        Ok(Self {
            armed,
            capture_requested,
            latest_frame,
            stop_tx,
        })
    }

    pub fn set_armed(&self, value: bool) {
        self.armed.store(value, Ordering::SeqCst);
    }

    pub fn request_immediate(&self) {
        self.capture_requested.store(true, Ordering::SeqCst);
    }

    /// Returns a clone of the most recent valid JPEG frame (so static screens still work for turn-0 snapshots).
    pub fn latest(&self) -> Option<LiveFrame> {
        self.latest_frame.lock().ok()?.clone()
    }

    pub fn current_seq(&self) -> u64 {
        self.latest_frame
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|f| f.seq))
            .unwrap_or(0)
    }

    /// Requests a genuinely NEW frame captured *after right now* (`current_seq()`),
    /// ignoring any frame encoded earlier during a sleep/animation window.
    pub fn capture_fresh(&self, timeout: Duration) -> Option<LiveFrame> {
        let min_seq = self.current_seq();
        self.wait_for_newer(min_seq, timeout)
    }

    /// Requests a genuinely NEW frame captured after `prev_seq` and waits up to `timeout`.
    /// Prevents returning stale pre-action screenshots after minimize/click/navigation!
    pub fn wait_for_newer(&self, prev_seq: u64, timeout: Duration) -> Option<LiveFrame> {
        self.set_armed(true);
        self.request_immediate();
        let start = Instant::now();
        while start.elapsed() < timeout {
            if let Some(frame) = self.latest() {
                if frame.seq > prev_seq {
                    return Some(frame);
                }
            }
            thread::sleep(Duration::from_millis(30));
        }
        // Only fall back to cached frame if we never had one or screen was truly static.
        self.latest()
    }
}

impl Drop for LiveScreenStream {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(());
    }
}

fn read_texture_rgba(
    device: &ID3D11Device,
    src_texture: &ID3D11Texture2D,
) -> Result<(u32, u32, Vec<u8>), String> {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        src_texture.GetDesc(&mut desc);

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: desc.SampleDesc,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };

        let mut staging: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .map_err(|e| format!("CreateTexture2D staging failed: {e}"))?;
        let staging = staging.ok_or("Staging texture was null")?;

        let ctx = device
            .GetImmediateContext()
            .map_err(|e| format!("GetImmediateContext failed: {e}"))?;
        ctx.CopyResource(&staging, src_texture);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("Map staging texture failed: {e}"))?;

        let width = desc.Width as usize;
        let height = desc.Height as usize;
        let row_pitch = mapped.RowPitch as usize;
        let src_ptr = mapped.pData as *const u8;

        let mut rgba = vec![0u8; width * height * 4];
        for y in 0..height {
            let row = std::slice::from_raw_parts(src_ptr.add(y * row_pitch), width * 4);
            let dst_row = &mut rgba[y * width * 4..(y + 1) * width * 4];
            for x in 0..width {
                let i = x * 4;
                dst_row[i] = row[i + 2];
                dst_row[i + 1] = row[i + 1];
                dst_row[i + 2] = row[i];
                dst_row[i + 3] = 255;
            }
        }

        ctx.Unmap(&staging, 0);
        Ok((desc.Width, desc.Height, rgba))
    }
}
