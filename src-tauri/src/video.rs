use image::{ImageFormat, ImageReader, Limits};
use std::io::Cursor;

pub const CHUNK: usize = 60_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;

// TCP preserves order. A gap or a change of frame mid-message is a protocol error.
#[derive(Default)]
pub struct Decoder {
    current: Option<(u32, u16, u16)>,
    jpeg: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, packet: &[u8]) -> Result<Option<Vec<u8>>, String> {
        if !(10..=9 + CHUNK).contains(&packet.len()) || packet[0] != 1 {
            return Err("视频分块长度无效".into());
        }
        let id = u32::from_be_bytes(packet[1..5].try_into().unwrap());
        let index = u16::from_be_bytes(packet[5..7].try_into().unwrap());
        let total = u16::from_be_bytes(packet[7..9].try_into().unwrap());
        let expected = self.current.unwrap_or((id, 0, total));
        if expected != (id, index, total)
            || index >= total
            || total as usize > MAX_BYTES.div_ceil(CHUNK)
            || self.jpeg.len() + packet.len() - 9 > MAX_BYTES
        {
            return Err("视频分块顺序或大小无效".into());
        }
        self.jpeg.extend_from_slice(&packet[9..]);
        if index + 1 < total {
            self.current = Some((id, index + 1, total));
            return Ok(None);
        }
        self.current = None;
        let pixels = decode(&self.jpeg)?;
        self.jpeg.clear();
        Ok(Some(pixels))
    }
}

// IPC layout: little-endian width and height, then tightly packed RGBA8.
fn decode(jpeg: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(1280);
    limits.max_image_height = Some(4320);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|e| format!("桌面解码失败：{e}"))?
        .into_rgba8();
    let mut out = Vec::with_capacity(8 + image.len());
    out.extend_from_slice(&image.width().to_le_bytes());
    out.extend_from_slice(&image.height().to_le_bytes());
    out.extend_from_slice(image.as_raw());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_bad_chunks_and_invalid_images() {
        for packet in [
            &[1][..],
            &[1, 0, 0, 0, 0, 0, 1, 0, 2, 0],
            &[1, 0, 0, 0, 0, 0, 0, 255, 255, 0],
            &[1, 0, 0, 0, 0, 0, 0, 0, 1, 0],
        ] {
            assert!(Decoder::default().push(packet).is_err());
        }
        let mut d = Decoder::default();
        assert!(d.push(&[1, 0, 0, 0, 0, 0, 0, 0, 2, 0]).unwrap().is_none());
        assert!(d.push(&[1, 0, 0, 0, 1, 0, 1, 0, 2, 0]).is_err());
    }
}
