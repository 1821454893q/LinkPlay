use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, RgbImage};
use std::ffi::c_void;
use windows_sys::Win32::{
    Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
        BITMAPINFO, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HDC,
    },
    UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
};

pub struct Capturer {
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
    pub fn new() -> Result<Self, String> {
        unsafe {
            let origin_x = 0;
            let origin_y = 0;
            let width = GetSystemMetrics(SM_CXSCREEN);
            let height = GetSystemMetrics(SM_CYSCREEN);
            if width <= 0 || height <= 0 {
                return Err("无法获取桌面尺寸，请确认已登录桌面会话".into());
            }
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
            Ok(Self {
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

    pub fn dimensions(&self) -> (i32, i32, i32, i32) {
        (self.origin_x, self.origin_y, self.width, self.height)
    }

    pub fn capture(&mut self, quality: u8, max_width: u32) -> Result<Vec<u8>, String> {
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
            let len = self.width as usize * self.height as usize * 4;
            let bgra = std::slice::from_raw_parts(self.bits, len);
            let mut rgb = Vec::with_capacity(self.width as usize * self.height as usize * 3);
            for pixel in bgra.chunks_exact(4) {
                rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
            }
            let mut image = RgbImage::from_raw(self.width as u32, self.height as u32, rgb)
                .ok_or("采集图像尺寸无效")?;
            if image.width() > max_width {
                let height =
                    (image.height() as u64 * max_width as u64 / image.width() as u64).max(1) as u32;
                image = image::imageops::resize(&image, max_width, height, FilterType::Triangle);
            }
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&image)
                .map_err(|e| format!("桌面图像编码失败：{e}"))?;
            Ok(jpeg)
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
    #[ignore]
    fn captures_primary_desktop_as_jpeg() {
        let mut capture = Capturer::new().unwrap();
        println!("desktop {:?}", capture.dimensions());
        let started = std::time::Instant::now();
        let jpeg = capture.capture(58, 1280).unwrap();
        println!("jpeg {} bytes in {:?}", jpeg.len(), started.elapsed());
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert!(jpeg.len() > 100);
    }
}
