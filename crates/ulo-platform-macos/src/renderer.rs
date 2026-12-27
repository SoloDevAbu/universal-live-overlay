//! Draws a frame's surface into a render target.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLLoadAction, MTLOrigin,
    MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLSize,
    MTLStoreAction, MTLTexture,
};
use ulo_core::engine::OverlayStyle;
use ulo_core::look::{DRAW_CONSTANTS, draw_constants};
use ulo_core::view::{ContentFit, ViewSpec, layout};
use ulo_core::{Rect, Size};

use crate::MacError;
use crate::frame::{BYTES_PER_PIXEL, Frame};
use crate::gpu::GpuContext;

/// How a frame is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawParams {
    /// Part of the source to show, in source pixels. `None` shows all of it.
    /// A crop reaching outside the source is limited to the source.
    pub crop: Option<Rect>,
    /// Fit, magnification and pan.
    pub view: ViewSpec,
    /// Corners, border and background. Lengths are logical units.
    pub style: OverlayStyle,
    /// Scale of the display the overlay is on: pixels per 100 points.
    pub scale_percent: u32,
}

impl Default for DrawParams {
    /// The bare picture, stretched over the whole target.
    fn default() -> Self {
        Self {
            crop: None,
            view: ViewSpec {
                fit: ContentFit::Stretch,
                ..ViewSpec::default()
            },
            style: OverlayStyle::default(),
            scale_percent: 100,
        }
    }
}

/// Layout must match `Uniforms` in the shader: five float4.
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy)]
struct Uniforms([f32; DRAW_CONSTANTS]);

/// How many source textures are remembered. ScreenCaptureKit cycles through a
/// small pool of surfaces, so this many entries make wrapping a one-time cost.
const TEXTURE_CACHE_CAPACITY: usize = 8;

struct CachedTexture {
    surface_id: u32,
    size: Size,
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
}

/// Renders frames for one overlay. Not shared between threads: each overlay
/// owns one, and the heavy objects live in the shared [`GpuContext`].
pub struct Renderer {
    gpu: Arc<GpuContext>,
    textures: Vec<CachedTexture>,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field("cached_textures", &self.textures.len())
            .finish_non_exhaustive()
    }
}

// SAFETY: Metal textures may be used from any thread. The renderer is only
// ever used by one thread at a time (`&mut self`), so moving it is sound.
unsafe impl Send for Renderer {}

impl Renderer {
    pub fn new(gpu: Arc<GpuContext>) -> Self {
        Self {
            gpu,
            textures: Vec::with_capacity(TEXTURE_CACHE_CAPACITY),
        }
    }

    pub fn gpu(&self) -> &Arc<GpuContext> {
        &self.gpu
    }

    /// Forgets the cached source textures, releasing their surfaces.
    pub fn clear_cache(&mut self) {
        self.textures.clear();
    }

    /// Encodes one render pass that draws `frame` into `target` as `params`
    /// describe. Every pixel of the target is written.
    pub(crate) fn encode(
        &mut self,
        commands: &ProtocolObject<dyn MTLCommandBuffer>,
        frame: &Frame,
        target: &ProtocolObject<dyn MTLTexture>,
        params: &DrawParams,
    ) -> Result<(), MacError> {
        let source_size = frame.size();
        let target_size = Size::new(target.width() as u32, target.height() as u32);
        if source_size.is_empty() || target_size.is_empty() {
            return Err(MacError::EmptySize);
        }
        let whole = Rect::new(0, 0, source_size.width, source_size.height);
        let crop = match params.crop {
            Some(crop) => crop.clamped_to(whole).ok_or(MacError::EmptySize)?,
            None => whole,
        };
        let placed = layout(crop, target_size, &params.view).ok_or(MacError::EmptySize)?;
        let uniforms = Uniforms(
            draw_constants(
                source_size,
                crop,
                target_size,
                &params.view,
                &params.style,
                params.scale_percent,
            )
            .ok_or(MacError::EmptySize)?,
        );
        let source = self.source_texture(frame)?;
        // Pixel-exact when nothing is scaled, smooth otherwise.
        let sampler = if placed.source.size() == placed.dest.size() {
            &self.gpu.sampler_nearest
        } else {
            &self.gpu.sampler_linear
        };

        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: index 0 is always a valid colour attachment slot.
        let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        attachment.setTexture(Some(target));
        attachment.setLoadAction(MTLLoadAction::Clear);
        attachment.setStoreAction(MTLStoreAction::Store);
        attachment.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        });
        let encoder = commands
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or_else(|| MacError::Metal("could not start a render pass".to_owned()))?;
        encoder.setRenderPipelineState(&self.gpu.pipeline);
        let bytes = NonNull::from(&uniforms).cast::<c_void>();
        // SAFETY: `bytes` points to `size_of::<Uniforms>()` readable bytes that
        // Metal copies during the call, and the fragment shader declares
        // buffer 0 with that layout; the texture and sampler are valid
        // objects of this device; three vertices are generated in the shader
        // from the vertex id, so no vertex buffer is needed.
        unsafe {
            encoder.setFragmentBytes_length_atIndex(bytes, size_of::<Uniforms>(), 0);
            encoder.setFragmentTexture_atIndex(Some(&source), 0);
            encoder.setFragmentSamplerState_atIndex(Some(sampler), 0);
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        Ok(())
    }

    /// Draws `frame` into an off-screen target of `target_size` and returns
    /// its pixels as tightly packed BGRA rows. Blocks until the GPU is done.
    /// For tests and diagnostics: the live path never reads pixels back.
    pub fn render_to_pixels(
        &mut self,
        frame: &Frame,
        target_size: Size,
        params: &DrawParams,
    ) -> Result<Vec<u8>, MacError> {
        let target = self.gpu.readable_target(target_size)?;
        let commands = self
            .gpu
            .queue
            .commandBuffer()
            .ok_or_else(|| MacError::Metal("could not create a command buffer".to_owned()))?;
        self.encode(&commands, frame, &target, params)?;
        commands.commit();
        commands.waitUntilCompleted();
        if let Some(error) = commands.error() {
            return Err(MacError::metal("rendering failed", &error));
        }
        read_pixels(&target)
    }

    fn source_texture(
        &mut self,
        frame: &Frame,
    ) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MacError> {
        let surface = frame.surface();
        let (surface_id, size) = (surface.id(), frame.size());
        // A cached texture keeps its surface alive, so an id cannot be reused
        // by a different surface while its entry exists.
        if let Some(index) = self
            .textures
            .iter()
            .position(|t| t.surface_id == surface_id && t.size == size)
        {
            // Keep the most recently used entry at the back.
            let entry = self.textures.remove(index);
            let texture = entry.texture.clone();
            self.textures.push(entry);
            return Ok(texture);
        }
        let texture = self.gpu.texture_for_surface(surface)?;
        if self.textures.len() == TEXTURE_CACHE_CAPACITY {
            self.textures.remove(0);
        }
        self.textures.push(CachedTexture {
            surface_id,
            size,
            texture: texture.clone(),
        });
        Ok(texture)
    }
}

/// Copies a CPU-readable texture into tightly packed BGRA rows.
pub(crate) fn read_pixels(texture: &ProtocolObject<dyn MTLTexture>) -> Result<Vec<u8>, MacError> {
    let (width, height) = (texture.width(), texture.height());
    let row_bytes = width * BYTES_PER_PIXEL;
    let mut pixels = vec![0u8; row_bytes * height];
    let Some(buffer) = NonNull::new(pixels.as_mut_ptr().cast::<c_void>()) else {
        return Err(MacError::EmptySize);
    };
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    };
    // SAFETY: the buffer holds exactly `row_bytes * height` bytes, which is
    // what Metal writes for this region of a 4-byte-per-pixel texture.
    unsafe { texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(buffer, row_bytes, region, 0) };
    Ok(pixels)
}
