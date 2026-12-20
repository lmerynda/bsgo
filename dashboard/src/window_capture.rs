//! Exact-HWND read-only capture with Windows Graphics Capture (`window_capture.py`).
//!
//! WGC copies the application's surface rather than desktop overlays. Input and
//! foreground capture continue to use their original guards.
//!
//! Deviation: Python ran the `windows-capture` package in a child process so a hung
//! native capture could always be killed. Here WGC runs in-process on a free-threaded
//! frame pool: frames arrive on a system thread pool, a request waits at most
//! `timeout` for the next one, and `close()` closes the session and pool. The
//! package-presence check ("requires windows-capture==2.0.1") becomes a
//! `GraphicsCaptureSession::IsSupported` check.

use crate::clock::monotonic;
use crate::native_capture::{NativeCaptureError, WindowGeometry, Win32, bgrx_to_rgb};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
                                 GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::Interface;

fn error(message: impl Into<String>) -> NativeCaptureError {
    NativeCaptureError(message.into())
}

fn window_bounds(hwnd: isize) -> Result<(i32, i32, i32, i32), NativeCaptureError> {
    let mut rectangle = RECT::default();
    // SAFETY: DWM writes one RECT into `rectangle`.
    let read = unsafe {
        DwmGetWindowAttribute(crate::native_capture::hwnd_handle(hwnd), DWMWA_EXTENDED_FRAME_BOUNDS,
                              (&mut rectangle as *mut RECT).cast(), std::mem::size_of::<RECT>() as u32)
    };
    if read.is_err() {
        return Err(error("Cannot inspect captured window frame bounds"));
    }
    Ok((rectangle.left, rectangle.top, rectangle.right, rectangle.bottom))
}

/// Holds the process's multithreaded apartment, which every thread without one of its own is in,
/// for as long as the process runs. The windows crate keeps the capture factories it looked up;
/// an apartment that ended with the capture thread unloaded the library under them, and the next
/// connection's capture thread crashed the dashboard (live 2026-12-13 to 2026-12-20).
fn keep_winrt_loaded() -> windows::core::Result<()> {
    static HELD: OnceLock<windows::core::Result<()>> = OnceLock::new();
    // SAFETY: takes one reference on the apartment; its cookie is dropped, so it is never released.
    HELD.get_or_init(|| unsafe { CoIncrementMTAUsage() }.map(|_cookie| ())).clone()
}

/// Map WGC's QPC-based 100 ns source clock onto monotonic time.
pub fn produced_at(timespan: i64, now: f64, performance_now: f64) -> Result<f64, NativeCaptureError> {
    let age = performance_now - timespan as f64 / 10_000_000.;
    if !age.is_finite() || !(-0.1..=1.).contains(&age) {
        return Err(error("Window capture returned an invalid or stale source timestamp"));
    }
    Ok(now - age.max(0.))
}

/// One mapped BGRA frame of the whole window surface.
pub struct SurfaceFrame<'a> {
    pub width: i32,
    pub height: i32,
    pub row_pitch: usize,
    pub bgra: &'a [u8],
}

/// The game's client rectangle out of the window surface, as RGB bytes.
pub fn client_pixels(frame: &SurfaceFrame, geometry: &WindowGeometry, bounds: (i32, i32, i32, i32))
    -> Result<Vec<u8>, NativeCaptureError> {
    let (left, top, right, bottom) = bounds;
    if (frame.width, frame.height) != (right - left, bottom - top) {
        return Err(error("Captured window frame dimensions changed or are unsupported"));
    }
    let (width, height) = geometry.client_size;
    let (x, y) = (geometry.screen_origin.0 - left, geometry.screen_origin.1 - top);
    if x < 0 || y < 0 || x + width > frame.width || y + height > frame.height {
        return Err(error("Game client rectangle is outside captured window surface"));
    }
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for row in y..y + height {
        let start = row as usize * frame.row_pitch + x as usize * 4;
        rgb.extend(bgrx_to_rgb(&frame.bgra[start..start + width as usize * 4]));
    }
    Ok(rgb)
}

type FrameResult = Result<(Vec<u8>, f64, i64), String>;

/// Device objects used from the frame-pool thread under one lock.
struct Device {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
}

// SAFETY: the D3D11 device is free-threaded; the immediate context is only used while
// holding the Mutex that owns this value.
unsafe impl Send for Device {}

struct Shared {
    geometry: WindowGeometry,
    requests: AtomicU32,
    stopped: AtomicBool,
    results: Mutex<Sender<FrameResult>>,
    device: Mutex<Device>,
}

impl Shared {
    fn frame_arrived(&self, pool: &Direct3D11CaptureFramePool) {
        let Ok(frame) = pool.TryGetNextFrame() else { return };
        if self.stopped.load(Ordering::SeqCst) {
            let _ = frame.Close();
            return;
        }
        // Only a request waiting before this frame arrived takes it: every capture is fresh.
        if self.requests.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_err() {
            let _ = frame.Close();
            return;
        }
        let result = self.read(&frame).map_err(|e| e.0);
        let _ = frame.Close();
        if result.is_err() {
            self.stopped.store(true, Ordering::SeqCst);
        }
        let _ = self.results.lock().unwrap_or_else(|e| e.into_inner()).send(result);
    }

    fn read(&self, frame: &Direct3D11CaptureFrame) -> Result<(Vec<u8>, f64, i64), NativeCaptureError> {
        let native = |e: windows::core::Error| error(e.message());
        let timespan = frame.SystemRelativeTime().map_err(native)?.Duration;
        let (received_at, performance_now) = (monotonic(), monotonic());
        let produced = produced_at(timespan, received_at, performance_now)?;
        let api = Win32;
        let pixels = api.dpi_context(|| {
            let current = api.inspect_window(self.geometry.hwnd, Some(self.geometry.pid))?;
            if current.coordinate_signature() != self.geometry.coordinate_signature() {
                return Err(error("Target client geometry changed during window capture"));
            }
            let bounds = window_bounds(self.geometry.hwnd)?;
            // The copy happens before the frame is released back to the pool.
            self.copy_client(frame, bounds)
        })?;
        Ok((pixels, produced, timespan))
    }

    fn copy_client(&self, frame: &Direct3D11CaptureFrame, bounds: (i32, i32, i32, i32))
        -> Result<Vec<u8>, NativeCaptureError> {
        let native = |e: windows::core::Error| error(e.message());
        let size = frame.ContentSize().map_err(native)?;
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface().map_err(native)?.cast().map_err(native)?;
        // SAFETY: the frame surface is a D3D11 texture on our device.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(native)?;
        let mut description = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: fills `description`.
        unsafe { texture.GetDesc(&mut description) };
        if size.Width <= 0 || size.Height <= 0 || size.Width as u32 > description.Width
            || size.Height as u32 > description.Height {
            return Err(error("Captured window frame dimensions changed or are unsupported"));
        }
        let staging_description = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0,
            ..description
        };
        let device = self.device.lock().unwrap_or_else(|e| e.into_inner());
        let mut staging: Option<ID3D11Texture2D> = None;
        // SAFETY: D3D11 calls on our device and context, serialized by the lock; the
        // mapped memory is read only between Map and Unmap.
        unsafe {
            device.device.CreateTexture2D(&staging_description, None, Some(&mut staging)).map_err(native)?;
            let staging = staging.ok_or_else(|| error("Cannot create a staging texture"))?;
            device.context.CopyResource(&staging, &texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            device.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(native)?;
            let row_pitch = mapped.RowPitch as usize;
            let bytes = std::slice::from_raw_parts(mapped.pData as *const u8, row_pitch * description.Height as usize);
            let surface = SurfaceFrame { width: size.Width, height: size.Height, row_pitch, bgra: bytes };
            let result = client_pixels(&surface, &self.geometry, bounds);
            device.context.Unmap(&staging, 0);
            result
        }
    }
}

/// An owned WGC session on one window; a fresh source frame per request, no
/// title-based selection.
pub struct WindowCapture {
    pub timeout: f64,
    closed: bool,
    previous_timespan: Option<i64>,
    shared: Arc<Shared>,
    results: Receiver<FrameResult>,
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
}

impl WindowCapture {
    pub fn new(geometry: &WindowGeometry, timeout: f64) -> Result<Self, NativeCaptureError> {
        if !timeout.is_finite() || timeout <= 0. {
            return Err(error("Window capture timeout must be finite and positive"));
        }
        let native = |e: windows::core::Error| error(e.message());
        keep_winrt_loaded().map_err(native)?;
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(error("Read-only window capture requires Windows Graphics Capture"));
        }
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: creates a hardware D3D11 device and its immediate context.
        unsafe {
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                              None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)).map_err(native)?;
        }
        let (device, context) = (device.ok_or_else(|| error("D3D11CreateDevice failed"))?,
                                 context.ok_or_else(|| error("D3D11CreateDevice failed"))?);
        let dxgi: IDXGIDevice = device.cast().map_err(native)?;
        // SAFETY: wraps our DXGI device for WinRT.
        let direct3d: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.map_err(native)?
            .cast().map_err(native)?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(native)?;
        // SAFETY: creates a capture item for exactly this window handle.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(crate::native_capture::hwnd_handle(geometry.hwnd)) }
            .map_err(native)?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&direct3d, DirectXPixelFormat::B8G8R8A8UIntNormalized,
                                                                  2, item.Size().map_err(native)?).map_err(native)?;
        let session = pool.CreateCaptureSession(&item).map_err(native)?;
        session.SetIsCursorCaptureEnabled(false).map_err(native)?;
        session.SetIsBorderRequired(false).map_err(native)?;
        session.SetMinUpdateInterval(TimeSpan { Duration: 100 * 10_000 }).map_err(native)?;
        let (sender, results) = channel();
        let shared = Arc::new(Shared {
            geometry: geometry.clone(), requests: AtomicU32::new(0), stopped: AtomicBool::new(false),
            results: Mutex::new(sender), device: Mutex::new(Device { device, context }),
        });
        let on_frame = Arc::clone(&shared);
        pool.FrameArrived(&TypedEventHandler::new(move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
            if let Some(pool) = pool.as_ref() {
                on_frame.frame_arrived(pool);
            }
            Ok(())
        })).map_err(native)?;
        let on_closed = Arc::clone(&shared);
        item.Closed(&TypedEventHandler::new(move |_, _| {
            on_closed.stopped.store(true, Ordering::SeqCst);
            let _ = on_closed.results.lock().unwrap_or_else(|e| e.into_inner())
                .send(Err("Target window capture closed".into()));
            Ok(())
        })).map_err(native)?;
        session.StartCapture().map_err(native)?;
        Ok(WindowCapture { timeout, closed: false, previous_timespan: None, shared, results, session, pool })
    }

    /// The client pixels of the next frame the window produces, and when it was produced.
    pub fn capture(&mut self) -> Result<(Vec<u8>, f64), NativeCaptureError> {
        if self.closed {
            return Err(error("Window capture is closed"));
        }
        let attempt = (|| {
            self.shared.requests.fetch_add(1, Ordering::SeqCst);
            let result = match self.results.recv_timeout(Duration::from_secs_f64(self.timeout)) {
                Ok(result) => result,
                Err(_) => return Err(error("Window capture timed out waiting for a fresh game frame")),
            };
            let (pixels, produced, timespan) = result.map_err(|e| error(format!("Window capture failed: {e}")))?;
            if self.previous_timespan.is_some_and(|previous| timespan <= previous) {
                return Err(error("Window capture source timestamp did not advance"));
            }
            if !produced.is_finite() || monotonic() - produced > 1. {
                return Err(error("Window capture source frame is stale"));
            }
            self.previous_timespan = Some(timespan);
            Ok((pixels, produced))
        })();
        if attempt.is_err() {
            self.close();
        }
        attempt
    }

    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.shared.stopped.store(true, Ordering::SeqCst);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

impl Drop for WindowCapture {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_timestamps_older_than_a_second_or_in_the_future_are_refused() {
        assert_eq!(produced_at(100_000_000, 50., 10.5), Ok(49.5));
        assert_eq!(produced_at(100_500_000, 50., 10.), Ok(50.));
        for performance_now in [11.01, 9.89] {
            assert_eq!(produced_at(100_000_000, 50., performance_now).unwrap_err().0,
                       "Window capture returned an invalid or stale source timestamp");
        }
    }

    #[test]
    fn client_crop_is_checked_against_the_window_bounds() {
        // 3x2 window surface, row pitch 16; client is the right 2x1 at screen (11, 21).
        let mut bgra = vec![0u8; 32];
        for (index, pixel) in [(1usize, [10u8, 20, 30, 255]), (2, [40, 50, 60, 255])] {
            bgra[16 + index * 4..16 + index * 4 + 4].copy_from_slice(&pixel);
        }
        let frame = SurfaceFrame { width: 3, height: 2, row_pitch: 16, bgra: &bgra };
        let geometry = WindowGeometry::new(1, 2, "t", (2, 1), (11, 21));
        assert_eq!(client_pixels(&frame, &geometry, (10, 20, 13, 22)), Ok(vec![30, 20, 10, 60, 50, 40]));
        assert_eq!(client_pixels(&frame, &geometry, (10, 20, 14, 22)).unwrap_err().0,
                   "Captured window frame dimensions changed or are unsupported");
        assert_eq!(client_pixels(&frame, &geometry, (12, 20, 15, 22)).unwrap_err().0,
                   "Game client rectangle is outside captured window surface");
    }
}
