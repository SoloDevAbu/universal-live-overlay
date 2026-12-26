//! Reading pixels back from the GPU. For tests and diagnostics only: the live
//! frame path never does this.

use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use crate::error::{Context, PlatformError, Result};
use crate::frame::PixelSize;
use crate::gpu::{GpuDevice, created};

/// Pixels copied out of a texture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    size: PixelSize,
    /// Rows from top to bottom, four bytes per pixel: blue, green, red, alpha.
    bgra: Vec<u8>,
}

impl Image {
    /// Size of the image.
    pub fn size(&self) -> PixelSize {
        self.size
    }

    /// The pixel at `x`, `y` as `[red, green, blue, alpha]`. `None` outside the image.
    pub fn rgba(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.size.width || y >= self.size.height {
            return None;
        }
        let offset = (y as usize * self.size.width as usize + x as usize) * 4;
        let pixel = self.bgra.get(offset..offset + 4)?;
        Some([pixel[2], pixel[1], pixel[0], pixel[3]])
    }
}

/// Copies a BGRA texture to system memory.
pub fn read_texture(gpu: &GpuDevice, texture: &ID3D11Texture2D) -> Result<Image> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `desc` is valid for the call.
    unsafe { texture.GetDesc(&mut desc) };
    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
        return Err(PlatformError::InvalidArgument(
            "only BGRA textures can be read back",
        ));
    }
    let size = PixelSize::new(desc.Width, desc.Height);
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: desc.Width,
        Height: desc.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut staging = None;
    // SAFETY: the descriptor outlives the call and the out pointer refers to a local.
    unsafe {
        gpu.device()
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
    }
    .context("create staging texture")?;
    let staging = created(staging, "create staging texture")?;

    let context = gpu.context();
    let row_bytes = size.width as usize * 4;
    let mut bgra = Vec::with_capacity(row_bytes * size.height as usize);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: both textures belong to this device and have the same size and
    // format. While mapped, `pData` points at `RowPitch * Height` readable
    // bytes, and `RowPitch` is at least one row of pixels.
    unsafe {
        context.CopyResource(&staging, texture);
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .context("map staging texture")?;
        for row in 0..size.height as usize {
            let start = mapped
                .pData
                .cast::<u8>()
                .add(row * mapped.RowPitch as usize);
            bgra.extend_from_slice(std::slice::from_raw_parts(start, row_bytes));
        }
        context.Unmap(&staging, 0);
    }
    Ok(Image { size, bgra })
}
