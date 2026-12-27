//! The one place that owns Metal objects shared by every overlay.

use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary, MTLPixelFormat,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLSamplerAddressMode,
    MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerState, MTLStorageMode, MTLTexture,
    MTLTextureDescriptor, MTLTextureUsage,
};
use ulo_core::Size;

use crate::MacError;
use crate::frame::Surface;

/// Pixel format of captured surfaces and of every render target. Not an sRGB
/// format on purpose: bytes pass through the shader unchanged, so what is
/// shown is exactly what was captured.
pub(crate) const PIXEL_FORMAT: MTLPixelFormat = MTLPixelFormat::BGRA8Unorm;

/// One full-screen triangle that samples the source texture. `source_rect`
/// selects the crop in texture coordinates, so cropping costs nothing extra.
const SHADER_SOURCE: &str = r"
#include <metal_stdlib>
using namespace metal;

struct Uniforms {
    float4 source_rect; // x, y, width, height in 0..1 texture coordinates
};

struct VertexOut {
    float4 position [[position]];
    float2 uv;
};

vertex VertexOut ulo_vertex(uint vertex_id [[vertex_id]],
                            constant Uniforms &uniforms [[buffer(0)]]) {
    float2 corner = float2((vertex_id << 1) & 2, vertex_id & 2);
    VertexOut out;
    out.position = float4(corner * 2.0 - 1.0, 0.0, 1.0);
    float2 uv = float2(corner.x, 1.0 - corner.y);
    out.uv = uniforms.source_rect.xy + uv * uniforms.source_rect.zw;
    return out;
}

fragment float4 ulo_fragment(VertexOut in [[stage_in]],
                             texture2d<float> source [[texture(0)]],
                             sampler source_sampler [[sampler(0)]]) {
    // Captured content is opaque. Overlay transparency is applied by the
    // window server through the window's alpha, not per pixel here.
    return float4(source.sample(source_sampler, in.uv).rgb, 1.0);
}
";

/// The Metal device and the objects compiled once for it. Shared by all
/// overlays through an `Arc`, and safe to use from any thread.
pub struct GpuContext {
    pub(crate) device: Retained<ProtocolObject<dyn MTLDevice>>,
    pub(crate) queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pub(crate) pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    pub(crate) sampler_nearest: Retained<ProtocolObject<dyn MTLSamplerState>>,
    pub(crate) sampler_linear: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

impl std::fmt::Debug for GpuContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuContext")
            .field("device", &self.device_name())
            .finish_non_exhaustive()
    }
}

impl GpuContext {
    pub fn new() -> Result<Arc<Self>, MacError> {
        let device = MTLCreateSystemDefaultDevice().ok_or(MacError::NoMetalDevice)?;
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| MacError::Metal("could not create a command queue".to_owned()))?;

        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER_SOURCE), None)
            .map_err(|e| MacError::metal("shader compilation failed", &e))?;
        let function = |name: &str| {
            library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or_else(|| MacError::Metal(format!("shader function {name} is missing")))
        };
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&*function("ulo_vertex")?));
        descriptor.setFragmentFunction(Some(&*function("ulo_fragment")?));
        // SAFETY: index 0 is always a valid colour attachment slot.
        let attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        attachment.setPixelFormat(PIXEL_FORMAT);
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .map_err(|e| MacError::metal("pipeline creation failed", &e))?;

        let sampler = |filter: MTLSamplerMinMagFilter| {
            let descriptor = MTLSamplerDescriptor::new();
            descriptor.setMinFilter(filter);
            descriptor.setMagFilter(filter);
            descriptor.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
            descriptor.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
            device
                .newSamplerStateWithDescriptor(&descriptor)
                .ok_or_else(|| MacError::Metal("could not create a sampler".to_owned()))
        };

        Ok(Arc::new(Self {
            sampler_nearest: sampler(MTLSamplerMinMagFilter::Nearest)?,
            sampler_linear: sampler(MTLSamplerMinMagFilter::Linear)?,
            pipeline,
            queue,
            device,
        }))
    }

    /// Name of the GPU, for example "Apple M2". Identifies hardware, not a user.
    pub fn device_name(&self) -> String {
        self.device.name().to_string()
    }

    /// Bytes of GPU memory this process currently has allocated on the device.
    pub fn allocated_bytes(&self) -> u64 {
        self.device.currentAllocatedSize() as u64
    }

    /// Wraps a surface as a texture. The texture shares the surface's memory:
    /// nothing is copied, and the texture keeps the surface alive.
    pub(crate) fn texture_for_surface(
        &self,
        surface: &Surface,
    ) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MacError> {
        let size = surface.size();
        let descriptor = texture_descriptor(size, MTLTextureUsage::ShaderRead)?;
        self.device
            .newTextureWithDescriptor_iosurface_plane(&descriptor, surface.as_ref(), 0)
            .ok_or_else(|| MacError::Metal("could not wrap a surface as a texture".to_owned()))
    }

    /// A render target whose pixels the CPU can read back. For tests and
    /// diagnostics only: overlays render into their layer's drawables.
    pub(crate) fn readable_target(
        &self,
        size: Size,
    ) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MacError> {
        let descriptor = texture_descriptor(
            size,
            MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
        )?;
        descriptor.setStorageMode(MTLStorageMode::Shared);
        self.device
            .newTextureWithDescriptor(&descriptor)
            .ok_or_else(|| MacError::Metal("could not create a render target".to_owned()))
    }
}

fn texture_descriptor(
    size: Size,
    usage: MTLTextureUsage,
) -> Result<Retained<MTLTextureDescriptor>, MacError> {
    if size.is_empty() {
        return Err(MacError::EmptySize);
    }
    // SAFETY: the format is a plain colour format and both dimensions are
    // non-zero, which is all this constructor requires.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            PIXEL_FORMAT,
            size.width as usize,
            size.height as usize,
            false,
        )
    };
    descriptor.setUsage(usage);
    Ok(descriptor)
}
