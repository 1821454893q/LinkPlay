//! Desktop Duplication on the adapter that owns the Windows primary output.
use windows::{
    core::{Error, Interface, Result},
    Win32::{
        Foundation::E_FAIL,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
};

pub struct Desktop {
    output: IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    height: usize,
}

impl Desktop {
    pub fn primary(width: u32, height: u32) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            for i in 0.. {
                let adapter = factory.EnumAdapters1(i)?;
                for j in 0.. {
                    let Ok(output) = adapter.EnumOutputs(j) else {
                        break;
                    };
                    let Ok(desc) = output.GetDesc() else { continue };
                    let r = desc.DesktopCoordinates;
                    if !desc.AttachedToDesktop.as_bool()
                        || r.left != 0
                        || r.top != 0
                        || r.right != width as i32
                        || r.bottom != height as i32
                        || desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                    {
                        continue;
                    }
                    let mut device = None;
                    let mut context = None;
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        Default::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )?;
                    let device = device.ok_or(Error::from(E_FAIL))?;
                    let output = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
                    let mut staging = None;
                    device.CreateTexture2D(
                        &D3D11_TEXTURE2D_DESC {
                            Width: width,
                            Height: height,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_STAGING,
                            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                            ..Default::default()
                        },
                        None,
                        Some(&mut staging),
                    )?;
                    return Ok(Self {
                        output,
                        context: context.ok_or(Error::from(E_FAIL))?,
                        staging: staging.ok_or(Error::from(E_FAIL))?,
                        height: height as usize,
                    });
                }
            }
            unreachable!()
        }
    }

    // The callback must finish copying pixels before Unmap. Only hold the
    // duplication frame long enough to queue the GPU copy, never while encoding.
    pub fn read(&self, consume: impl FnOnce(&[u8], usize)) -> Result<bool> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            if let Err(e) = self.output.AcquireNextFrame(16, &mut info, &mut resource) {
                if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(false);
                }
                return Err(e);
            }
            // A pointer-only notification can precede the first desktop image.
            if info.LastPresentTime == 0 {
                self.output.ReleaseFrame()?;
                return Ok(false);
            }
            let texture = resource
                .ok_or(Error::from(E_FAIL))
                .and_then(|r| r.cast::<ID3D11Texture2D>());
            if let Ok(ref texture) = texture {
                self.context.CopyResource(&self.staging, texture);
            }
            self.output.ReleaseFrame()?;
            texture?;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let bytes = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * self.height);
            consume(bytes, pitch);
            self.context.Unmap(&self.staging, 0);
            Ok(true)
        }
    }
}
