//! The swap chain an overlay window shows, and the draw call that fills it.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_VIEWPORT, ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGISwapChain1,
};
use windows::core::Interface;

use crate::error::{Context, PlatformError, Result};
use crate::frame::{Frame, PixelSize};
use crate::gpu::{GpuDevice, created};

/// Which part of a frame's content to show, in source pixels from the
/// content's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceCrop {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// How many texture views are remembered. A capture frame pool cycles through
/// two or three textures, so this covers them without creating a view per frame.
const VIEW_CACHE_SIZE: usize = 4;

/// A flip-model swap chain shown in a window through DirectComposition.
///
/// The swap chain is not bound to the window the classic way. A composition
/// visual holds it, which keeps the window free of a redirection bitmap and
/// lets the compositor blend it with per-pixel alpha.
#[derive(Debug)]
pub struct OverlaySurface {
    swap_chain: IDXGISwapChain1,
    composition: IDCompositionDevice,
    target: IDCompositionTarget,
    // Only held to keep the composition tree alive.
    _visual: IDCompositionVisual,
    render_target: Option<ID3D11RenderTargetView>,
    size: PixelSize,
    views: Vec<(usize, ID3D11ShaderResourceView)>,
}

impl OverlaySurface {
    /// Creates a surface of `size` physical pixels and attaches it to `hwnd`.
    pub fn new(gpu: &GpuDevice, hwnd: HWND, size: PixelSize) -> Result<Self> {
        if size.is_empty() {
            return Err(PlatformError::InvalidArgument(
                "surface size must not be zero",
            ));
        }
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.width,
            Height: size.height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            // Composition swap chains must stretch and must use the flip model.
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let factory = gpu.dxgi_factory()?;
        // SAFETY: `desc` outlives the call and the device is live.
        let swap_chain =
            unsafe { factory.CreateSwapChainForComposition(gpu.device(), &desc, None) }
                .context("create swap chain")?;

        let composition = gpu.composition();
        // SAFETY: plain COM calls on live interfaces; `hwnd` is a live window
        // owned by the calling thread.
        let (target, visual) = unsafe {
            let target = composition
                .CreateTargetForHwnd(hwnd, true)
                .context("create composition target")?;
            let visual = composition.CreateVisual().context("create visual")?;
            visual
                .SetContent(&swap_chain)
                .context("set visual content")?;
            target.SetRoot(&visual).context("set composition root")?;
            composition.Commit().context("commit composition")?;
            (target, visual)
        };

        Ok(Self {
            swap_chain,
            composition: composition.clone(),
            target,
            _visual: visual,
            render_target: None,
            size,
            views: Vec::with_capacity(VIEW_CACHE_SIZE),
        })
    }

    /// Size of the surface in physical pixels.
    pub fn size(&self) -> PixelSize {
        self.size
    }

    /// Resizes the swap chain. Does nothing when the size is unchanged or empty.
    pub fn resize(&mut self, gpu: &GpuDevice, size: PixelSize) -> Result<()> {
        if size == self.size || size.is_empty() {
            return Ok(());
        }
        // Every reference to a back buffer must be gone before the resize.
        self.render_target = None;
        // SAFETY: plain COM calls; no back buffer reference is outstanding.
        unsafe {
            gpu.context().OMSetRenderTargets(None, None);
            self.swap_chain.ResizeBuffers(
                0,
                size.width,
                size.height,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )
        }
        .map_err(|error| gpu.classify("resize swap chain", error))?;
        self.size = size;
        Ok(())
    }

    /// Draws `frame`, scaled to fill the surface. `crop` picks a part of the
    /// frame's content; `None` shows all of it. Nothing is on screen until
    /// [`OverlaySurface::present`] is called.
    pub fn draw(&mut self, gpu: &GpuDevice, frame: &Frame, crop: Option<SourceCrop>) -> Result<()> {
        let uv_rect = uv_rect(frame.texture_size, frame.content_size, crop)?;
        let view = self.view_for(gpu, &frame.texture)?;
        let render_target = self.render_target(gpu)?;
        let context = gpu.context();
        let viewport = D3D11_VIEWPORT {
            Width: self.size.width as f32,
            Height: self.size.height as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        // SAFETY: every pointer refers to a value that lives until the end of
        // this block, and all interfaces belong to `gpu`'s device.
        unsafe {
            context.UpdateSubresource(
                gpu.crop_buffer(),
                0,
                None,
                uv_rect.as_ptr().cast::<c_void>(),
                0,
                0,
            );
            context.OMSetRenderTargets(Some(&[Some(render_target)]), None);
            context.RSSetViewports(Some(&[viewport]));
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(gpu.vertex_shader(), None);
            context.VSSetConstantBuffers(0, Some(&[Some(gpu.crop_buffer().clone())]));
            context.PSSetShader(gpu.pixel_shader(), None);
            context.PSSetSamplers(0, Some(&[Some(gpu.sampler().clone())]));
            context.PSSetShaderResources(0, Some(&[Some(view)]));
            context.Draw(3, 0);
            // Unbind the source so its buffer can go back to the capture pool,
            // and the target so the flip model can rotate the back buffers.
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    /// Shows what was drawn. `sync_interval` 1 waits for the next screen
    /// refresh, 0 does not wait.
    pub fn present(&mut self, gpu: &GpuDevice, sync_interval: u32) -> Result<()> {
        // SAFETY: plain COM call on a live swap chain.
        unsafe { self.swap_chain.Present(sync_interval, DXGI_PRESENT(0)) }
            .ok()
            .map_err(|error| gpu.classify("present", error))
    }

    /// The buffer the next [`OverlaySurface::draw`] renders into. For tests
    /// that read back what was drawn.
    pub fn back_buffer(&self) -> Result<ID3D11Texture2D> {
        // SAFETY: plain COM call on a live swap chain.
        unsafe { self.swap_chain.GetBuffer(0) }.context("get back buffer")
    }

    /// Forgets cached texture views. Call when the source was replaced or
    /// recreated, so its old textures are released.
    pub fn forget_source_textures(&mut self) {
        self.views.clear();
    }

    fn render_target(&mut self, gpu: &GpuDevice) -> Result<ID3D11RenderTargetView> {
        if let Some(view) = &self.render_target {
            return Ok(view.clone());
        }
        let buffer = self.back_buffer()?;
        let mut view = None;
        // SAFETY: the out pointer refers to a local `Option`.
        unsafe {
            gpu.device()
                .CreateRenderTargetView(&buffer, None, Some(&mut view))
        }
        .map_err(|error| gpu.classify("create render target", error))?;
        let view = created(view, "create render target")?;
        self.render_target = Some(view.clone());
        Ok(view)
    }

    fn view_for(
        &mut self,
        gpu: &GpuDevice,
        texture: &ID3D11Texture2D,
    ) -> Result<ID3D11ShaderResourceView> {
        // A cached view keeps its texture alive, so an address cannot be
        // reused by another texture while it is in the cache.
        let key = texture.as_raw() as usize;
        if let Some((_, view)) = self.views.iter().find(|(cached, _)| *cached == key) {
            return Ok(view.clone());
        }
        let mut view = None;
        // SAFETY: the out pointer refers to a local `Option`.
        unsafe {
            gpu.device()
                .CreateShaderResourceView(texture, None, Some(&mut view))
        }
        .map_err(|error| gpu.classify("create texture view", error))?;
        let view = created(view, "create texture view")?;
        if self.views.len() == VIEW_CACHE_SIZE {
            self.views.remove(0);
        }
        self.views.push((key, view.clone()));
        Ok(view)
    }
}

impl Drop for OverlaySurface {
    fn drop(&mut self) {
        // Detaches the swap chain from the window now. Without the commit the
        // compositor would keep the buffers until some later commit.
        // SAFETY: plain COM calls on live interfaces.
        unsafe {
            let _ = self.target.SetRoot(None);
            let _ = self.composition.Commit();
        }
    }
}

/// Texture coordinates of the crop: offset `xy` and extent `zw`, as fractions
/// of the texture. A crop that reaches outside the content is clamped to it.
fn uv_rect(texture: PixelSize, content: PixelSize, crop: Option<SourceCrop>) -> Result<[f32; 4]> {
    if texture.is_empty() {
        return Err(PlatformError::InvalidArgument("frame texture is empty"));
    }
    let content_width = content.width.min(texture.width);
    let content_height = content.height.min(texture.height);
    let (x, y, width, height) = match crop {
        None => (0, 0, content_width, content_height),
        Some(crop) => {
            let x = crop.x.min(content_width);
            let y = crop.y.min(content_height);
            (
                x,
                y,
                crop.width.min(content_width - x),
                crop.height.min(content_height - y),
            )
        }
    };
    if width == 0 || height == 0 {
        return Err(PlatformError::InvalidArgument("crop is empty"));
    }
    // The fullscreen triangle spans twice the window in each direction, so
    // the extent is the size of the crop itself.
    Ok([
        x as f32 / texture.width as f32,
        y as f32 / texture.height as f32,
        width as f32 / texture.width as f32,
        height as f32 / texture.height as f32,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXTURE: PixelSize = PixelSize::new(200, 100);

    #[test]
    fn no_crop_covers_the_content() {
        let uv = uv_rect(TEXTURE, PixelSize::new(100, 50), None).expect("valid");
        assert_eq!(uv, [0.0, 0.0, 0.5, 0.5]);
    }

    #[test]
    fn crop_is_expressed_as_fractions_of_the_texture() {
        let crop = SourceCrop {
            x: 50,
            y: 25,
            width: 100,
            height: 50,
        };
        let uv = uv_rect(TEXTURE, TEXTURE, Some(crop)).expect("valid");
        assert_eq!(uv, [0.25, 0.25, 0.5, 0.5]);
    }

    #[test]
    fn crop_is_clamped_to_the_content() {
        let crop = SourceCrop {
            x: 150,
            y: 0,
            width: 500,
            height: 500,
        };
        let uv = uv_rect(TEXTURE, TEXTURE, Some(crop)).expect("valid");
        assert_eq!(uv, [0.75, 0.0, 0.25, 1.0]);
    }

    #[test]
    fn empty_crop_is_rejected() {
        let crop = SourceCrop {
            x: 200,
            y: 0,
            width: 10,
            height: 10,
        };
        assert!(uv_rect(TEXTURE, TEXTURE, Some(crop)).is_err());
        assert!(uv_rect(PixelSize::new(0, 0), TEXTURE, None).is_err());
    }
}
