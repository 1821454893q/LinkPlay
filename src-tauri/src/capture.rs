use crate::duplication::Desktop;
use crate::video::Encoder;
use std::ffi::c_void;
use std::time::Instant;
use windows_sys::Win32::{
    Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush,
        SelectObject, BITMAPINFO, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HDC,
    },
    UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
};

pub struct Capturer {
    encoder: Encoder,
    desktop: Option<Desktop>,
    scaled: Scaled,
    first: Instant,
    received: bool,
    screen: HDC,
    memory: HDC,
    bitmap: *mut c_void,
    old: *mut c_void,
    bits: *mut u8,
    width: i32,
    height: i32,
    origin_x: i32,
    origin_y: i32,
}

impl Capturer {
    pub fn new(mbps: u32) -> Result<Self, String> {
        unsafe {
            let origin_x = 0;
            let origin_y = 0;
            let width = GetSystemMetrics(SM_CXSCREEN);
            let height = GetSystemMetrics(SM_CYSCREEN);
            if width <= 0 || height <= 0 {
                return Err("无法获取桌面尺寸，请确认已登录桌面会话".into());
            }
            let scaled = Scaled::new(width as usize, height as usize);
            let encoder = Encoder::new(scaled.width, scaled.height, mbps)?;
            let screen = windows_sys::Win32::Graphics::Gdi::GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return Err("无法访问桌面图形上下文".into());
            }
            let memory = CreateCompatibleDC(screen);
            if memory.is_null() {
                windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), screen);
                return Err("无法创建采集上下文".into());
            }
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                memory,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(memory);
                windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), screen);
                return Err("无法分配桌面采集缓冲区".into());
            }
            let old = SelectObject(memory, bitmap);
            if old.is_null() {
                DeleteObject(bitmap);
                DeleteDC(memory);
                windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), screen);
                return Err("无法绑定桌面采集缓冲区".into());
            }
            Ok(Self {
                desktop: Desktop::primary(width as u32, height as u32).ok(),
                scaled,
                encoder,
                first: Instant::now(),
                received: false,
                screen,
                memory,
                bitmap,
                old,
                bits: bits.cast(),
                width,
                height,
                origin_x,
                origin_y,
            })
        }
    }

    pub fn encoded_size(&self) -> (u32, u32) {
        (self.scaled.width as u32, self.scaled.height as u32)
    }
    pub fn dimensions(&self) -> (i32, i32, i32, i32) {
        (self.origin_x, self.origin_y, self.width, self.height)
    }

    pub fn grab(&mut self) -> Result<bool, String> {
        if let Some(desktop) = &self.desktop {
            match desktop.read(|pixels, stride| self.scaled.copy(pixels, stride)) {
                Ok(true) => {
                    self.received = true;
                    return Ok(true);
                }
                Ok(false) if self.received || self.first.elapsed().as_millis() < 500 => {
                    return Ok(false)
                }
                Ok(false) => self.received = true, // Seed a static desktop once through GDI.
                Err(_) => self.desktop = None,
            }
        }
        unsafe {
            if BitBlt(
                self.memory,
                0,
                0,
                self.width,
                self.height,
                self.screen,
                self.origin_x,
                self.origin_y,
                CAPTUREBLT | windows_sys::Win32::Graphics::Gdi::SRCCOPY,
            ) == 0
            {
                return Err("桌面采集失败；锁屏或切换桌面时连接会中止".into());
            }
            if GdiFlush() == 0 {
                return Err("读取桌面失败".into());
            }
            let stride = self.width as usize * 4;
            let bgra = std::slice::from_raw_parts(self.bits, stride * self.height as usize);
            self.scaled.copy(bgra, stride);
            Ok(true)
        }
    }

    pub fn bitrate(&mut self, kbps: u32) -> Result<(), String> {
        self.encoder.bitrate(kbps)
    }
    pub fn force_idr(&mut self) {
        self.encoder.force_idr()
    }
    pub fn hardware(&self) -> bool {
        self.encoder.hardware()
    }
    pub fn encode(&mut self) -> Result<Vec<u8>, String> {
        self.encoder.encode(&self.scaled.pixels)
    }
}

struct Scaled {
    width: usize,
    height: usize,
    rows: Vec<(usize, usize)>,
    cols: Vec<(usize, usize)>,
    pixels: Vec<u8>,
}

impl Scaled {
    fn new(w: usize, h: usize) -> Self {
        let width = w.min(1280) & !1;
        let height = (h * width / w).max(2) & !1;
        let samples = |input: usize, output: usize| {
            (0..output)
                .map(|i| {
                    // Sample the two quarter points of each destination pixel.
                    (
                        (4 * i + 1) * input / (4 * output),
                        (4 * i + 3) * input / (4 * output),
                    )
                })
                .collect()
        };
        Self {
            width,
            height,
            rows: samples(h, height),
            cols: samples(w, width),
            pixels: vec![0; width * height * 4],
        }
    }

    fn copy(&mut self, src: &[u8], stride: usize) {
        let read =
            |row: &[u8], x: usize| u32::from_le_bytes(row[4 * x..4 * x + 4].try_into().unwrap());
        for (dst, &(y0, y1)) in self.pixels.chunks_exact_mut(self.width * 4).zip(&self.rows) {
            let top = &src[y0 * stride..][..stride];
            if y0 == y1 && self.cols.last().unwrap().1 == self.width - 1 {
                dst.copy_from_slice(&top[..self.width * 4]);
                continue;
            }
            let bottom = &src[y1 * stride..][..stride];
            for (out, &(x0, x1)) in dst.chunks_exact_mut(4).zip(&self.cols) {
                let p = [
                    read(top, x0),
                    read(top, x1),
                    read(bottom, x0),
                    read(bottom, x1),
                ];
                // Sum blue/red in independent 16-bit lanes. Alpha is unused.
                let br = p.iter().map(|c| c & 0xff00ff).sum::<u32>();
                let g = p.iter().map(|c| c & 0xff00).sum::<u32>();
                out.copy_from_slice(&(((br >> 2) & 0xff00ff) | ((g >> 2) & 0xff00)).to_le_bytes());
            }
        }
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.memory, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.memory);
            windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), self.screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_respects_pitch_and_pixel_channels() {
        let mut scaled = Scaled::new(2560, 4);
        let mut src = vec![0; 10256 * 4];
        src[..4].copy_from_slice(&[255, 4, 8, 255]);
        src[10256..10260].copy_from_slice(&[1, 8, 252, 255]);
        scaled.copy(&src, 10256);
        assert_eq!(&scaled.pixels[..4], &[64, 3, 65, 0]);
    }

    #[test]
    #[ignore]
    fn captures_primary_desktop_as_h264() {
        let mut capture = Capturer::new(5).unwrap();
        println!("desktop {:?}", capture.dimensions());
        let started = std::time::Instant::now();
        while !capture.grab().unwrap() {
            assert!(started.elapsed().as_secs() < 3);
        }
        let scaled = started.elapsed();
        let nonblank = capture
            .scaled
            .pixels
            .chunks_exact(4)
            .any(|p| p[..3] != [0, 0, 0]);
        println!("nonblank {nonblank}");
        let encoding = Instant::now();
        let h264 = capture.encode().unwrap();
        println!(
            "DXGI {} grab+scale {:?}, encode {:?}",
            capture.desktop.is_some(),
            scaled,
            encoding.elapsed()
        );
        println!("h264 {} bytes in {:?}", h264.len(), started.elapsed());
        assert!(h264.starts_with(&[0, 0, 0, 1]));
        assert!(h264.len() > 100);
    }
}
