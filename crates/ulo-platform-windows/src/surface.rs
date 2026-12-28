//! The swap chain an overlay window shows, and the draw call that fills it.

use std::ffi::c_void;

use ulo_core::controls::ControlImage;
use ulo_core::engine::OverlayStyle;
use ulo_core::view::{ContentFit, ViewSpec};
use ulo_core::{Rect, Size};
use windows::Win32::Foundation::{HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_VIEWPORT, ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDevice, IDCompositionEffectGroup, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_PRESENT_DO_NOT_WAIT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGISwapChain1, IDXGISwapChain2,
};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::Interface;
use windows_numerics::Matrix3x2;

use crate::error::{Context, PlatformError, Result, classify};
use crate::event::OwnedHandle;
use crate::frame::{Frame, PixelSize};
use crate::gpu::{DRAW_CONSTANTS, GpuDevice, created};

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

/// How a frame is laid out and dressed on the surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawLook {
    /// Fit, magnification and pan.
    pub view: ViewSpec,
    /// Corners, border and background. Lengths are logical units.
    pub style: OverlayStyle,
    /// Scale of the monitor the surface is on: pixels per 100 logical units.
    pub scale_percent: u32,
}

impl DrawLook {
    /// The bare picture, stretched over the whole surface.
    pub fn stretched() -> Self {
        Self {
            view: ViewSpec {
                fit: ContentFit::Stretch,
                ..ViewSpec::default()
            },
            style: OverlayStyle::default(),
            scale_percent: 100,
        }
    }
}

/// The floating controls: a small picture above the overlay's own.
#[derive(Debug)]
struct ControlsVisual {
    visual: IDCompositionVisual,
    // Held for the visual, which shows it.
    _swap_chain: IDXGISwapChain1,
}

/// How many texture views are remembered. A capture frame pool cycles through
/// two or three textures, so this covers them without creating a view per frame.
const VIEW_CACHE_SIZE: usize = 4;

/// A flip-model swap chain shown in a window through DirectComposition.
///
/// The swap chain is not bound to the window the classic way. A composition
/// visual holds it, which keeps the window free of a redirection bitmap and
/// lets the compositor blend it with per-pixel alpha.
///
/// At most one frame is ever queued for the compositor. The swap chain
/// signals [`OverlaySurface::ready_handle`] when it can take the next one, so
/// the overlay thread waits for that instead of blocking inside `present`,
/// and never draws a frame that would only be queued behind another.
#[derive(Debug)]
pub struct OverlaySurface {
    swap_chain: IDXGISwapChain2,
    ready: OwnedHandle,
    composition: IDCompositionDevice,
    target: IDCompositionTarget,
    /// Holds everything the window shows. Has no picture of its own.
    root: IDCompositionVisual,
    /// The overlay's picture.
    visual: IDCompositionVisual,
    /// Above the picture, while the pointer is on the overlay.
    controls: Option<ControlsVisual>,
    /// Created the first time the overlay is made translucent.
    effect: Option<IDCompositionEffectGroup>,
    opacity: f32,
    render_target: Option<ID3D11RenderTargetView>,
    size: PixelSize,
    /// The scale the visual currently shows the buffers with.
    applied_scale: [f32; 2],
    /// Texture size of the frames the cached views belong to.
    source_size: Option<PixelSize>,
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
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            ..Default::default()
        };
        let factory = gpu.dxgi_factory()?;
        // SAFETY: `desc` outlives the call and the device is live.
        let swap_chain: IDXGISwapChain2 =
            unsafe { factory.CreateSwapChainForComposition(gpu.device(), &desc, None) }
                .and_then(|swap_chain| swap_chain.cast())
                .context("create swap chain")?;
        // SAFETY: plain COM calls. The handle belongs to the caller, who must
        // close it; `OwnedHandle` does.
        let ready = unsafe {
            swap_chain
                .SetMaximumFrameLatency(1)
                .context("set frame latency")?;
            OwnedHandle::new(swap_chain.GetFrameLatencyWaitableObject())
        };

        let composition = gpu.composition();
        // SAFETY: plain COM calls on live interfaces; `hwnd` is a live window
        // owned by the calling thread.
        let (target, root, visual) = unsafe {
            let target = composition
                .CreateTargetForHwnd(hwnd, true)
                .context("create composition target")?;
            let root = composition.CreateVisual().context("create visual")?;
            let visual = composition.CreateVisual().context("create visual")?;
            visual
                .SetContent(&swap_chain)
                .context("set visual content")?;
            root.AddVisual(&visual, false, None)
                .context("add picture visual")?;
            target.SetRoot(&root).context("set composition root")?;
            composition.Commit().context("commit composition")?;
            (target, root, visual)
        };

        Ok(Self {
            swap_chain,
            ready,
            composition: composition.clone(),
            target,
            root,
            visual,
            controls: None,
            effect: None,
            opacity: 1.0,
            render_target: None,
            size,
            applied_scale: [1.0, 1.0],
            source_size: None,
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
                // Must repeat the flag the swap chain was created with.
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
            )
        }
        .map_err(|error| classify("resize swap chain", error))?;
        self.size = size;
        self.stretch_to(size)
    }

    /// Stretches the picture that is already on screen to `size` without
    /// touching the buffers. Used when the window changed size and the source
    /// has no new frame to draw at the new size yet: a capture only delivers
    /// frames when its source changes. The next [`OverlaySurface::resize`]
    /// replaces the stretch with real pixels.
    pub fn stretch_to(&mut self, size: PixelSize) -> Result<()> {
        if size.is_empty() {
            return Ok(());
        }
        // Compared with the scale that is applied, not with a remembered
        // size: after the buffers were resized the same window size needs a
        // different scale, namely none.
        let scale = [
            size.width as f32 / self.size.width as f32,
            size.height as f32 / self.size.height as f32,
        ];
        if scale == self.applied_scale {
            return Ok(());
        }
        let matrix = Matrix3x2 {
            m11: scale[0],
            m12: 0.0,
            m21: 0.0,
            m22: scale[1],
            m31: 0.0,
            m32: 0.0,
        };
        // SAFETY: plain COM calls; the matrix outlives the call.
        unsafe {
            self.visual.SetTransform2(&matrix).context("scale visual")?;
            self.composition.Commit().context("commit composition")?;
        }
        self.applied_scale = scale;
        Ok(())
    }

    /// How much the picture on screen is stretched, horizontally and
    /// vertically. `[1.0, 1.0]` when the buffers have the size they are shown at.
    pub fn stretch(&self) -> [f32; 2] {
        self.applied_scale
    }

    /// How opaque the compositor shows the overlay, from 0 (invisible) to 1.
    /// Applied by the compositor, so it takes effect without a new frame and
    /// costs no extra draw.
    pub fn set_opacity(&mut self, opacity: f32) -> Result<()> {
        let opacity = opacity.clamp(0.0, 1.0);
        if opacity == self.opacity {
            return Ok(());
        }
        // SAFETY: plain COM calls on live interfaces.
        unsafe {
            let effect = match &self.effect {
                Some(effect) => effect.clone(),
                None => {
                    let effect = self
                        .composition
                        .CreateEffectGroup()
                        .context("create opacity effect")?;
                    self.visual
                        .SetEffect(&effect)
                        .context("attach opacity effect")?;
                    self.effect = Some(effect.clone());
                    effect
                }
            };
            effect.SetOpacity2(opacity).context("set opacity")?;
            self.composition.Commit().context("commit composition")?;
        }
        self.opacity = opacity;
        Ok(())
    }

    /// The opacity last set with [`OverlaySurface::set_opacity`].
    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    /// Replaces the picture on screen with nothing: fully transparent. Used
    /// before a window is handed to another overlay, so it never shows what
    /// the previous one did.
    pub fn clear(&mut self, gpu: &GpuDevice) -> Result<()> {
        let render_target = self.render_target(gpu)?;
        // SAFETY: plain COM calls; the view belongs to `gpu`'s device.
        unsafe {
            gpu.context()
                .ClearRenderTargetView(&render_target, &[0.0, 0.0, 0.0, 0.0]);
            // Never waits: the caller has not waited for the swap chain, and
            // a window that is not on screen may never free it. A swap chain
            // that is busy fails here, and the caller takes another window.
            self.swap_chain.Present(1, DXGI_PRESENT_DO_NOT_WAIT)
        }
        .ok()
        .map_err(|error| classify("present", error))
    }

    /// Whether the swap chain can take a frame now. A `true` answer uses up
    /// the signal, so it must be followed by one [`OverlaySurface::present`].
    pub fn take_ready(&self) -> bool {
        self.wait_until_ready(std::time::Duration::ZERO)
    }

    /// Draws `frame` as `look` lays it out. `crop` picks a part of the
    /// frame's content; `None` shows all of it. Nothing is on screen until
    /// [`OverlaySurface::present`] is called.
    ///
    /// Returns `false`, having drawn nothing, when the frame has no content.
    pub fn draw(
        &mut self,
        gpu: &GpuDevice,
        frame: &Frame,
        crop: Option<SourceCrop>,
        look: &DrawLook,
    ) -> Result<bool> {
        let Some(constants) = draw_constants(
            frame.texture_size,
            frame.content_size,
            crop,
            self.size,
            look,
        ) else {
            return Ok(false);
        };
        // The source's buffers were replaced, for example because the captured
        // window was resized. Views of the old ones would keep them alive.
        if self.source_size != Some(frame.texture_size) {
            self.views.clear();
            self.source_size = Some(frame.texture_size);
        }
        let view = self.view_for(gpu, &frame.texture)?;
        let render_target = self.render_target(gpu)?;
        let context = gpu.context();
        // Round corners and a border are the pixel shader's work, over the
        // whole target. Anything else is the bare picture drawn where it
        // goes, on the background where it does not cover the target.
        let dressed = constants[10] > 0.0 || constants[11] > 0.0;
        let (dest_x, dest_y) = (constants[4], constants[5]);
        let (dest_width, dest_height) = (constants[6], constants[7]);
        let (width, height) = (self.size.width as f32, self.size.height as f32);
        let covers = dest_x <= 0.0 && dest_y <= 0.0 && dest_width >= width && dest_height >= height;
        let viewport = if dressed {
            D3D11_VIEWPORT {
                Width: width,
                Height: height,
                MaxDepth: 1.0,
                ..Default::default()
            }
        } else {
            D3D11_VIEWPORT {
                TopLeftX: dest_x,
                TopLeftY: dest_y,
                Width: dest_width,
                Height: dest_height,
                MaxDepth: 1.0,
                ..Default::default()
            }
        };
        let background = [constants[16], constants[17], constants[18], constants[19]];
        let shader = if dressed {
            gpu.dressed_shader()
        } else {
            gpu.pixel_shader()
        };
        // SAFETY: every pointer refers to a value that lives until the end of
        // this block, and all interfaces belong to `gpu`'s device.
        unsafe {
            context.UpdateSubresource(
                gpu.draw_buffer(),
                0,
                None,
                constants.as_ptr().cast::<c_void>(),
                0,
                0,
            );
            if !dressed && !covers {
                context.ClearRenderTargetView(&render_target, &background);
            }
            context.OMSetRenderTargets(Some(&[Some(render_target)]), None);
            context.RSSetViewports(Some(&[viewport]));
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(gpu.vertex_shader(), None);
            context.VSSetConstantBuffers(0, Some(&[Some(gpu.draw_buffer().clone())]));
            context.PSSetShader(shader, None);
            context.PSSetConstantBuffers(0, Some(&[Some(gpu.draw_buffer().clone())]));
            context.PSSetSamplers(0, Some(&[Some(gpu.sampler().clone())]));
            context.PSSetShaderResources(0, Some(&[Some(view)]));
            context.Draw(3, 0);
            // Unbind the source so its buffer can go back to the capture pool,
            // and the target so the flip model can rotate the back buffers.
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(None, None);
        }
        Ok(true)
    }

    /// Shows `image`, the floating controls, above the picture with its
    /// top-left corner `at` pixels from the surface's. Replaces what was
    /// shown before. The compositor shows it at its next refresh, without
    /// a new frame of the overlay.
    pub fn show_controls(
        &mut self,
        gpu: &GpuDevice,
        image: &ControlImage,
        at: (i32, i32),
    ) -> Result<()> {
        let (width, height) = (image.size.width, image.size.height);
        if width == 0 || height == 0 || image.rgba.len() != (width * height * 4) as usize {
            return Err(PlatformError::InvalidArgument(
                "the controls picture has no pixels",
            ));
        }
        // The swap chain wants blue first.
        let mut bgra = image.rgba.clone();
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let factory = gpu.dxgi_factory()?;
        // A new, tiny swap chain for every picture: its first present never
        // waits for the compositor, which a second one on the same chain
        // would.
        // SAFETY: `desc` and the pixels outlive the calls, the pixels are
        // `width * height * 4` bytes as checked above, and the device is live.
        let (swap_chain, visual) = unsafe {
            let swap_chain = factory
                .CreateSwapChainForComposition(gpu.device(), &desc, None)
                .map_err(|error| classify("create controls swap chain", error))?;
            let buffer: ID3D11Texture2D = swap_chain
                .GetBuffer(0)
                .map_err(|error| classify("get controls buffer", error))?;
            gpu.context().UpdateSubresource(
                &buffer,
                0,
                None,
                bgra.as_ptr().cast::<c_void>(),
                width * 4,
                0,
            );
            drop(buffer);
            swap_chain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|error| classify("present controls", error))?;
            let visual = self
                .composition
                .CreateVisual()
                .context("create controls visual")?;
            visual
                .SetContent(&swap_chain)
                .context("set controls content")?;
            visual.SetOffsetX2(at.0 as f32).context("place controls")?;
            visual.SetOffsetY2(at.1 as f32).context("place controls")?;
            if let Some(old) = self.controls.take() {
                let _ = self.root.RemoveVisual(&old.visual);
            }
            // Above the picture.
            self.root
                .AddVisual(&visual, true, &self.visual)
                .context("add controls visual")?;
            self.composition.Commit().context("commit composition")?;
            (swap_chain, visual)
        };
        self.controls = Some(ControlsVisual {
            visual,
            _swap_chain: swap_chain,
        });
        Ok(())
    }

    /// Takes the floating controls away.
    pub fn hide_controls(&mut self) {
        if let Some(old) = self.controls.take() {
            // SAFETY: plain COM calls on live interfaces.
            unsafe {
                let _ = self.root.RemoveVisual(&old.visual);
                let _ = self.composition.Commit();
            }
        }
    }

    /// Whether the floating controls are shown.
    pub fn shows_controls(&self) -> bool {
        self.controls.is_some()
    }

    /// Signalled when the swap chain can take a frame without queueing it
    /// behind another. Each signal allows one [`OverlaySurface::present`].
    pub fn ready_handle(&self) -> HANDLE {
        self.ready.raw()
    }

    /// Waits up to `timeout` for the swap chain to be ready for a frame.
    /// Returns `false` when it is still busy. For callers without their own
    /// wait on [`OverlaySurface::ready_handle`].
    pub fn wait_until_ready(&self, timeout: std::time::Duration) -> bool {
        let milliseconds = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: the handle is owned by this surface.
        unsafe { WaitForSingleObject(self.ready.raw(), milliseconds) == WAIT_OBJECT_0 }
    }

    /// Hands what was drawn to the compositor, which shows it at its next
    /// refresh. Returns at once when the ready handle was waited for first;
    /// otherwise it may block until the frame before it has been shown.
    pub fn present(&mut self) -> Result<()> {
        // SAFETY: plain COM call on a live swap chain.
        unsafe { self.swap_chain.Present(1, DXGI_PRESENT(0)) }
            .ok()
            .map_err(|error| classify("present", error))
    }

    /// The buffer the next [`OverlaySurface::draw`] renders into. For tests
    /// that read back what was drawn.
    pub fn back_buffer(&self) -> Result<ID3D11Texture2D> {
        // SAFETY: plain COM call on a live swap chain.
        unsafe { self.swap_chain.GetBuffer(0) }.context("get back buffer")
    }

    /// The buffer that was presented last, read-only. For tests that check
    /// what an overlay shows. With the flip model, buffers other than the
    /// first can be read but not drawn into.
    pub fn front_buffer(&self) -> Result<ID3D11Texture2D> {
        // SAFETY: plain COM call on a live swap chain.
        unsafe { self.swap_chain.GetBuffer(1) }.context("get front buffer")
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
        .map_err(|error| classify("create render target", error))?;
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
        .map_err(|error| classify("create texture view", error))?;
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

/// The part of a frame to show, in pixels of its texture. A crop that
/// reaches outside the content is clamped to it, and one that lies outside
/// it altogether shows the whole content instead: the source may shrink
/// under a crop at any time, and that must not stop the overlay. `None`
/// when the frame has no content at all.
fn shown_part(texture: PixelSize, content: PixelSize, crop: Option<SourceCrop>) -> Option<Rect> {
    let content_width = content.width.min(texture.width);
    let content_height = content.height.min(texture.height);
    if content_width == 0 || content_height == 0 {
        return None;
    }
    let whole = Rect::new(0, 0, content_width, content_height);
    let Some(crop) = crop else {
        return Some(whole);
    };
    let x = crop.x.min(content_width);
    let y = crop.y.min(content_height);
    let width = crop.width.min(content_width - x);
    let height = crop.height.min(content_height - y);
    if width == 0 || height == 0 {
        return Some(whole);
    }
    Some(Rect::new(
        i32::try_from(x).unwrap_or(i32::MAX),
        i32::try_from(y).unwrap_or(i32::MAX),
        width,
        height,
    ))
}

/// The constants of one draw call, in the order the shader declares them.
/// `None` when there is nothing to draw.
fn draw_constants(
    texture: PixelSize,
    content: PixelSize,
    crop: Option<SourceCrop>,
    target: PixelSize,
    look: &DrawLook,
) -> Option<[f32; DRAW_CONSTANTS]> {
    let shown = shown_part(texture, content, crop)?;
    ulo_core::look::draw_constants(
        Size::new(texture.width, texture.height),
        shown,
        Size::new(target.width, target.height),
        &look.view,
        &look.style,
        look.scale_percent,
    )
}

/// Copies the content of `frame` into a texture of its own, so the picture
/// can be drawn again after the source took its buffer back.
pub(crate) fn copy_frame(gpu: &GpuDevice, frame: &Frame) -> Result<Frame> {
    copy_frame_reusing(gpu, frame, None)
}

/// Like [`copy_frame`], into the texture of an `old` copy where that has the
/// right size.
pub(crate) fn copy_frame_reusing(
    gpu: &GpuDevice,
    frame: &Frame,
    old: Option<Frame>,
) -> Result<Frame> {
    let width = frame.content_size.width.min(frame.texture_size.width);
    let height = frame.content_size.height.min(frame.texture_size.height);
    if width == 0 || height == 0 {
        return Err(PlatformError::InvalidArgument("the frame has no content"));
    }
    let size = PixelSize::new(width, height);
    let texture = match old.filter(|old| old.texture_size == size) {
        Some(old) => old.texture.clone(),
        None => still_texture(gpu, size)?,
    };
    let part = D3D11_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: width,
        bottom: height,
        back: 1,
    };
    // SAFETY: the box outlives the call, and both textures belong to `gpu`'s
    // device and are at least as large as the box.
    unsafe {
        gpu.context()
            .CopySubresourceRegion(&texture, 0, 0, 0, 0, &frame.texture, 0, Some(&part));
    }
    Ok(Frame {
        texture,
        texture_size: size,
        content_size: size,
        timestamp: frame.timestamp,
        lease: None,
    })
}

fn still_texture(gpu: &GpuDevice, size: PixelSize) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.width,
        Height: size.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    // SAFETY: the descriptor outlives the call and the out pointer refers to
    // a local `Option`.
    unsafe {
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut texture))
    }
    .map_err(|error| classify("create still texture", error))?;
    created(texture, "create still texture")
}

#[cfg(test)]
mod tests {
    use ulo_core::engine::Color;

    use super::*;

    const TEXTURE: PixelSize = PixelSize::new(200, 100);

    fn stretched(
        content: PixelSize,
        crop: Option<SourceCrop>,
        target: PixelSize,
    ) -> Option<[f32; DRAW_CONSTANTS]> {
        draw_constants(TEXTURE, content, crop, target, &DrawLook::stretched())
    }

    fn uv(constants: Option<[f32; DRAW_CONSTANTS]>) -> Option<[f32; 4]> {
        constants.map(|c| [c[0], c[1], c[2], c[3]])
    }

    fn crop(x: u32, y: u32, width: u32, height: u32) -> Option<SourceCrop> {
        Some(SourceCrop {
            x,
            y,
            width,
            height,
        })
    }

    #[test]
    fn no_crop_covers_the_content() {
        let constants = stretched(PixelSize::new(100, 50), None, TEXTURE);
        assert_eq!(uv(constants), Some([0.0, 0.0, 0.5, 0.5]));
    }

    #[test]
    fn crop_is_expressed_as_fractions_of_the_texture() {
        let constants = stretched(TEXTURE, crop(50, 25, 100, 50), TEXTURE);
        assert_eq!(uv(constants), Some([0.25, 0.25, 0.5, 0.5]));
    }

    #[test]
    fn crop_is_clamped_to_the_content() {
        let constants = stretched(TEXTURE, crop(150, 0, 500, 500), TEXTURE);
        assert_eq!(uv(constants), Some([0.75, 0.0, 0.25, 1.0]));
    }

    #[test]
    fn a_crop_outside_the_content_shows_everything() {
        // The source shrank to 100 wide under a crop that starts at 150.
        let content = PixelSize::new(100, 100);
        let whole = Some([0.0, 0.0, 0.5, 1.0]);
        assert_eq!(uv(stretched(content, crop(150, 0, 40, 40), TEXTURE)), whole);
        assert_eq!(uv(stretched(content, crop(10, 10, 0, 10), TEXTURE)), whole);
    }

    #[test]
    fn a_frame_without_content_is_not_drawn() {
        assert_eq!(stretched(PixelSize::new(0, 50), None, TEXTURE), None);
        let look = DrawLook::stretched();
        assert_eq!(
            draw_constants(PixelSize::new(0, 0), TEXTURE, None, TEXTURE, &look),
            None
        );
    }

    #[test]
    fn a_stretched_picture_fills_the_target() {
        let constants = stretched(TEXTURE, None, PixelSize::new(300, 300)).expect("constants");
        assert_eq!(constants[4..8], [0.0, 0.0, 300.0, 300.0]);
        assert_eq!(constants[8..12], [300.0, 300.0, 0.0, 0.0]);
    }

    #[test]
    fn a_contained_picture_keeps_its_proportions() {
        let look = DrawLook {
            view: ViewSpec::default(),
            ..DrawLook::stretched()
        };
        let constants = draw_constants(TEXTURE, TEXTURE, None, PixelSize::new(300, 300), &look)
            .expect("constants");
        // 200 x 100 in 300 x 300: 300 x 150, in the middle.
        assert_eq!(constants[4..8], [0.0, 75.0, 300.0, 150.0]);
    }

    #[test]
    fn zoom_draws_a_smaller_part_of_the_source() {
        let look = DrawLook {
            view: ViewSpec {
                zoom_percent: 200,
                ..DrawLook::stretched().view
            },
            ..DrawLook::stretched()
        };
        let constants = draw_constants(TEXTURE, TEXTURE, None, TEXTURE, &look).expect("constants");
        assert_eq!(constants[0..4], [0.25, 0.25, 0.5, 0.5]);
    }

    #[test]
    fn lengths_of_the_style_follow_the_monitors_scale() {
        let look = DrawLook {
            style: OverlayStyle {
                corner_radius: 12,
                border_width: 2,
                border_color: Color::rgba(255, 0, 0, 255),
                background: Color::rgba(0, 0, 255, 255),
                ..OverlayStyle::default()
            },
            scale_percent: 150,
            ..DrawLook::stretched()
        };
        let constants = draw_constants(TEXTURE, TEXTURE, None, TEXTURE, &look).expect("constants");
        assert_eq!(constants[10..12], [18.0, 3.0]);
        assert_eq!(constants[12..16], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(constants[16..20], [0.0, 0.0, 1.0, 1.0]);
        // Corners never meet in the middle.
        let tiny = draw_constants(TEXTURE, TEXTURE, None, PixelSize::new(20, 10), &look)
            .expect("constants");
        assert_eq!(tiny[10], 5.0);
    }
}
