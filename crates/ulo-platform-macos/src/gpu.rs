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

/// One full-screen triangle. The fragment shader decides for every pixel of
/// the overlay what it shows: the source (cropped, fitted and magnified by
/// choosing texture coordinates, which costs nothing extra), the background
/// beside it, the border, or nothing outside a round corner. The uniforms
/// are the numbers of `ulo_core::look::draw_constants`, in its order.
const SHADER_SOURCE: &str = r"
#include <metal_stdlib>
using namespace metal;

struct Uniforms {
    float4 uv_rect;      // part of the texture: offset xy, extent zw
    float4 dest_rect;    // where it goes on the target, pixels: origin xy, size zw
    float4 shape;        // target width, height, corner radius, border width
    float4 border_color; // premultiplied
    float4 background;   // premultiplied
    float4 uv_bounds;    // limits of the texture coordinates: min xy, max zw
};

struct VertexOut {
    float4 position [[position]];
};

vertex VertexOut ulo_vertex(uint vertex_id [[vertex_id]]) {
    float2 corner = float2((vertex_id << 1) & 2, vertex_id & 2);
    VertexOut out;
    out.position = float4(corner * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

fragment float4 ulo_fragment(VertexOut in [[stage_in]],
                             constant Uniforms &u [[buffer(0)]],
                             texture2d<float> source [[texture(0)]],
                             sampler source_sampler [[sampler(0)]]) {
    // Pixels from the top-left corner of the target, at pixel centres.
    float2 p = in.position.xy;
    float2 rel = (p - u.dest_rect.xy) / u.dest_rect.zw;
    float4 color = u.background;
    if (rel.x >= 0.0 && rel.y >= 0.0 && rel.x <= 1.0 && rel.y <= 1.0) {
        // Never closer to the edge of the part shown than half a texel:
        // smoothing must not mix in what lies beside it.
        float2 uv = clamp(u.uv_rect.xy + rel * u.uv_rect.zw, u.uv_bounds.xy, u.uv_bounds.zw);
        // Captured content is opaque.
        color = float4(source.sample(source_sampler, uv, level(0.0)).rgb, 1.0);
    }
    if (u.shape.z > 0.0 || u.shape.w > 0.0) {
        // Distance to the edge of the rounded rectangle, negative inside.
        float2 half_size = u.shape.xy * 0.5;
        float2 q = abs(p - half_size) - (half_size - u.shape.z);
        float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - u.shape.z;
        if (u.shape.w > 0.0) {
            color = mix(u.border_color, color, saturate(0.5 - (d + u.shape.w)));
        }
        color *= saturate(0.5 - d);
    }
    return color;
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
