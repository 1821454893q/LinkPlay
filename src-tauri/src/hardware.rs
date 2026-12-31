//! Low-latency asynchronous Windows Media Foundation hardware H.264 encoder.
use openh264::formats::{YUVBuffer, YUVSource};
use std::{
    mem::ManuallyDrop,
    ptr,
    time::{Duration, Instant},
};
use windows::{
    core::{Error, Interface, Result, GUID},
    Win32::{Foundation::E_FAIL, Media::MediaFoundation::*, System::Com::*},
};

struct Runtime;
impl Runtime {
    fn start() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                CoUninitialize();
                return Err(e);
            }
        }
        Ok(Self)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

struct Device {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    activation: IMFActivate,
    credits: u32,
    header: Vec<u8>,
}
impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.activation.ShutdownObject();
        }
    }
}

pub struct Hardware {
    device: Device,
    nv12: Vec<u8>,
    initial: bool,
    _runtime: Runtime,
}

fn enumerate() -> Result<Vec<IMFActivate>> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut list = ptr::null_mut();
    let mut count = 0;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut list,
            &mut count,
        )?;
        let mut devices = Vec::new();
        if !list.is_null() {
            for item in std::slice::from_raw_parts_mut(list, count as usize) {
                devices.extend(item.take());
            }
            CoTaskMemFree(Some(list.cast()));
        }
        Ok(devices)
    }
}

fn media(w: u32, h: u32, format: &GUID) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, format)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, 60 << 32 | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        Ok(t)
    }
}

fn sample(size: u32, src: Option<&[u8]>) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(size)?;
        if let Some(bytes) = src {
            assert_eq!(bytes.len(), size as usize);
            let mut dst = ptr::null_mut();
            buffer.Lock(&mut dst, None, None)?;
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(size)?;
        }
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        Ok(sample)
    }
}

impl Device {
    fn open(activation: &IMFActivate, w: u32, h: u32, bps: u32) -> Result<Self> {
        unsafe {
            let transform: IMFTransform = activation.ActivateObject()?;
            let attrs = transform.GetAttributes()?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            if let Ok(api) = transform.cast::<ICodecAPI>() {
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &true.into());
                let _ = api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &0u32.into());
                let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &0u32.into());
                let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &crate::video::GOP.into());
            }
            let out = media(w, h, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bps)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
            transform.SetOutputType(0, &out, 0)?;
            let input = media(w, h, &MFVideoFormat_NV12)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w)?;
            transform.SetInputType(0, &input, 0)?;
            let events = transform.cast()?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let mut header = vec![];
            if let Ok(out) = transform.GetOutputCurrentType(0) {
                if let Ok(size) = out.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                    header.resize(size as usize, 0);
                    if out
                        .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)
                        .is_err()
                    {
                        header.clear();
                    }
                }
            }
            Ok(Self {
                transform,
                events,
                activation: activation.clone(),
                credits: 0,
                header,
            })
        }
    }

    fn output(&self) -> Result<Vec<u8>> {
        unsafe {
            let info = self.transform.GetOutputStreamInfo(0)?;
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
                out.pSample = ManuallyDrop::new(Some(sample(info.cbSize.max(1 << 20), None)?));
            }
            let result = self
                .transform
                .ProcessOutput(0, std::slice::from_mut(&mut out), &mut 0);
            let data = ManuallyDrop::take(&mut out.pSample);
            ManuallyDrop::drop(&mut out.pEvents);
            result?;
            let buffer = data
                .ok_or(Error::from(E_FAIL))?
                .ConvertToContiguousBuffer()?;
            let len = buffer.GetCurrentLength()? as usize;
            if len == 0 || len > 8 * 1024 * 1024 {
                return Err(E_FAIL.into());
            }
            let mut data = vec![0; len];
            let mut src = ptr::null_mut();
            buffer.Lock(&mut src, None, None)?;
            ptr::copy_nonoverlapping(src, data.as_mut_ptr(), len);
            buffer.Unlock()?;
            Ok(data)
        }
    }
}

pub fn has_nal(bytes: &[u8], kind: u8) -> bool {
    bytes
        .windows(4)
        .any(|p| p[..3] == [0, 0, 1] && p[3] & 31 == kind)
}

impl Hardware {
    pub fn new(w: usize, h: usize, bps: u32) -> Result<Self> {
        let runtime = Runtime::start()?;
        for activation in enumerate()? {
            if let Ok(device) = Device::open(&activation, w as u32, h as u32, bps) {
                return Ok(Self {
                    device,
                    nv12: vec![0; w * h * 3 / 2],
                    initial: true,
                    _runtime: runtime,
                });
            }
            unsafe {
                let _ = activation.ShutdownObject();
            }
        }
        Err(E_FAIL.into())
    }

    pub fn bitrate(&self, bps: u32) -> Result<()> {
        unsafe {
            self.device
                .transform
                .cast::<ICodecAPI>()?
                .SetValue(&CODECAPI_AVEncCommonMeanBitRate, &bps.into())
        }
    }

    pub fn force_idr(&self) -> Result<()> {
        unsafe {
            self.device
                .transform
                .cast::<ICodecAPI>()?
                .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &1u32.into())
        }
    }
    pub fn encode(&mut self, yuv: &YUVBuffer, pts: i64) -> Result<Vec<u8>> {
        let (y, uv) = self.nv12.split_at_mut(yuv.y().len());
        y.copy_from_slice(yuv.y());
        for ((dst, u), v) in uv.chunks_exact_mut(2).zip(yuv.u()).zip(yuv.v()) {
            dst.copy_from_slice(&[*u, *v]);
        }
        let d = &mut self.device;
        let mut submitted = false;
        let start = Instant::now();
        // Never let a stalled driver block the session indefinitely.
        let deadline = Duration::from_millis(if self.initial { 350 } else { 100 });
        unsafe {
            loop {
                if start.elapsed() > deadline {
                    return Err(E_FAIL.into());
                }
                if d.credits > 0 && !submitted {
                    let frame = sample(self.nv12.len() as u32, Some(&self.nv12))?;
                    frame.SetSampleTime(pts)?;
                    frame.SetSampleDuration(10_000_000 / 60)?;
                    d.transform.ProcessInput(0, &frame, 0)?;
                    submitted = true;
                    d.credits -= 1;
                }
                let event = match d.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(e) => e,
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                event.GetStatus()?.ok()?;
                let kind = event.GetType()?;
                if kind == METransformNeedInput.0 as u32 {
                    d.credits += 1;
                }
                if kind != METransformHaveOutput.0 as u32 {
                    continue;
                }
                let mut bytes = d.output()?;
                if !has_nal(&bytes, 1) && !has_nal(&bytes, 5) {
                    return Err(E_FAIL.into());
                }
                if has_nal(&bytes, 5) && !has_nal(&bytes, 7) {
                    if !has_nal(&d.header, 7) {
                        return Err(E_FAIL.into());
                    }
                    bytes.splice(..0, d.header.iter().copied());
                }
                if self.initial && (!has_nal(&bytes, 5) || !has_nal(&bytes, 8)) {
                    return Err(E_FAIL.into());
                }
                self.initial = false;
                return Ok(bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_annex_b() {
        assert!(has_nal(&[0, 0, 0, 1, 0x65], 5));
        assert!(has_nal(&[0, 0, 1, 0x67], 7));
        assert!(!has_nal(&[0, 0, 3, 1, 0x65], 5));
    }
    #[test]
    #[ignore]
    fn hardware_probe() {
        let _rt = Runtime::start().unwrap();
        println!("hardware H.264 MFTs: {}", enumerate().unwrap().len());
        let Ok(mut hw) = Hardware::new(1280, 720, 5_000_000) else {
            println!("using OpenH264 fallback");
            return;
        };
        let mut decoder = openh264::decoder::Decoder::new().unwrap();
        let unit = hw.encode(&YUVBuffer::new(1280, 720), 0).unwrap();
        assert!(decoder.decode(&unit).unwrap().is_some());
        println!("hardware IDR decoded: {} bytes", unit.len());
    }
}
