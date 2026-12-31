use openh264::{
    encoder::{
        BitRate, Complexity, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, UsageType,
    },
    formats::{BgraSliceU8, YUVBuffer, YUVSource},
    OpenH264API, Timestamp,
};
use std::time::Instant;

pub const CODEC: &str = "h264-annexb-v1";

pub struct Encoder {
    hardware: Option<crate::hardware::Hardware>,
    codec: openh264::encoder::Encoder,
    yuv: YUVBuffer,
    start: Instant,
    started: bool,
}

impl Encoder {
    pub fn new(w: usize, h: usize, mbps: u32) -> Result<Self, String> {
        if !(16..=1280).contains(&w) || !(16..=2160).contains(&h) || (w | h) & 1 != 0 {
            return Err("H.264 画面尺寸不受支持".into());
        }
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(mbps.clamp(1, 20) * 1_000_000))
            .max_frame_rate(FrameRate::from_hz(60.))
            .skip_frames(true)
            .adaptive_quantization(false)
            .background_detection(false)
            .complexity(Complexity::Low)
            .intra_frame_period(IntraFramePeriod::from_num_frames(180));
        let codec = openh264::encoder::Encoder::with_api_config(OpenH264API::from_source(), config)
            .map_err(|e| format!("无法创建 H.264 编码器：{e}"))?;
        Ok(Self {
            codec,
            hardware: crate::hardware::Hardware::new(w, h, mbps.clamp(1, 20) * 1_000_000).ok(),
            yuv: YUVBuffer::new(w, h),
            start: Instant::now(),
            started: false,
        })
    }

    pub fn force_idr(&mut self) {
        if let Some(gpu) = &self.hardware {
            if gpu.force_idr().is_err() {
                self.hardware = None;
            }
        } else if self.started {
            self.codec.force_intra_frame();
        }
    }
    pub fn hardware(&self) -> bool {
        self.hardware.is_some()
    }
    pub fn encode(&mut self, bgra: &[u8]) -> Result<Vec<u8>, String> {
        self.yuv
            .read_bgra8(BgraSliceU8::new(bgra, self.yuv.dimensions()));
        if let Some(gpu) = &mut self.hardware {
            match gpu.encode(&self.yuv, (self.start.elapsed().as_nanos() / 100) as i64) {
                Ok(unit) => return Ok(unit),
                Err(_) => self.hardware = None, // Fresh software encoder starts with an IDR.
            }
        }
        self.started = true;
        let pts = Timestamp::from_millis(self.start.elapsed().as_millis() as u64);
        self.codec
            .encode_at(&self.yuv, pts)
            .map(|stream| stream.to_vec())
            .map_err(|e| format!("H.264 编码失败：{e}"))
    }
}

pub const CHUNK: usize = 60_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;

// TCP preserves order. A gap or a change of frame mid-message is a protocol error.
pub struct Decoder {
    codec: openh264::decoder::Decoder,
    current: Option<(u32, u16, u16)>,
    access_unit: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            current: None,
            access_unit: Vec::new(),
            codec: openh264::decoder::Decoder::new()
                .map_err(|e| format!("创建 H.264 解码器失败：{e}"))?,
        })
    }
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
            || self.access_unit.len() + packet.len() - 9 > MAX_BYTES
        {
            return Err("视频分块顺序或大小无效".into());
        }
        self.access_unit.extend_from_slice(&packet[9..]);
        if index + 1 < total {
            self.current = Some((id, index + 1, total));
            return Ok(None);
        }
        self.current = None;
        let mut unit = std::mem::take(&mut self.access_unit);
        let result = self.decode(&unit);
        unit.clear();
        self.access_unit = unit;
        result
    }
    pub fn decode(&mut self, unit: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let decoded = self
            .codec
            .decode(unit)
            .map_err(|e| format!("H.264 解码失败：{e}"))?;

        let Some(image) = decoded else {
            return Ok(None);
        };
        let (w, h) = image.dimensions();
        if !(16..=1280).contains(&w) || !(16..=2160).contains(&h) {
            return Err("解码尺寸越界".into());
        }
        let mut out = vec![0u8; 8 + w * h * 4];
        out[..4].copy_from_slice(&(w as u32).to_le_bytes());
        out[4..8].copy_from_slice(&(h as u32).to_le_bytes());
        image.write_rgba8(&mut out[8..]);
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inter_frame_roundtrip() {
        let mut encoder = Encoder::new(320, 180, 5).unwrap();
        let mut decoder = Decoder::new().unwrap();
        let mut bgra = vec![0; 320 * 180 * 4];
        for (i, p) in bgra.chunks_exact_mut(4).enumerate() {
            p[2] = (i % 247) as u8;
        }
        let mut sizes = vec![];
        for i in 0..2 {
            let bytes = encoder.encode(&bgra).unwrap();
            assert!(bytes.starts_with(&[0, 0, 0, 1]));
            sizes.push(bytes.len());
            let mut packet = vec![1, 0, 0, 0, i, 0, 0, 0, 1];
            packet.extend(bytes);
            let frame = decoder.push(&packet).unwrap().unwrap();
            assert_eq!(frame.len(), 8 + 320 * 180 * 4);
            assert!(frame[8 + 4 * 180] > 100);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(sizes[1] < sizes[0], "{sizes:?}");
    }

    #[test]
    fn rejects_bad_chunks() {
        for packet in [
            &[1][..],
            &[1, 0, 0, 0, 0, 0, 1, 0, 2, 0],
            &[1, 0, 0, 0, 0, 0, 0, 255, 255, 0],
            &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ] {
            assert!(Decoder::new().unwrap().push(packet).is_err());
        }
        let mut d = Decoder::new().unwrap();
        assert!(d.push(&[1, 0, 0, 0, 0, 0, 0, 0, 2, 0]).unwrap().is_none());
        assert!(d.push(&[1, 0, 0, 0, 1, 0, 1, 0, 2, 0]).is_err());
    }
}
