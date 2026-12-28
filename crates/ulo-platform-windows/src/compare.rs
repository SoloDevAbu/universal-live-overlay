//! Tells on the GPU whether two frames have the same pixels.
//!
//! Used where the system does not say what changed in a frame of a monitor
//! (before Windows 11 24H2), see [`ulo_core::engine::EchoWatch`]. No pixel
//! leaves the GPU: the answer is one number.

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_UNORDERED_ACCESS, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, ID3D11Buffer, ID3D11ComputeShader, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11UnorderedAccessView,
};
use windows::core::s;

use crate::error::{Result, classify};
use crate::frame::Frame;
use crate::gpu::{GpuDevice, blob_bytes, compile, created};

/// Pixels a thread group looks at in each direction.
const GROUP_SIDE: u32 = 16;

/// Sets the one number of the result when a pixel differs. The copy has
/// exactly the size of the content, the frame's texture can be larger. Alpha
/// is left out: that of a captured frame means nothing.
const SHADER_SOURCE: &str = r"
Texture2D<float4> frame : register(t0);
Texture2D<float4> copy : register(t1);
RWStructuredBuffer<uint> result : register(u0);
[numthreads(16, 16, 1)]
void cs_main(uint3 id : SV_DispatchThreadID) {
    uint2 size;
    copy.GetDimensions(size.x, size.y);
    if (id.x < size.x && id.y < size.y) {
        int3 at = int3(id.xy, 0);
        if (any(frame.Load(at).rgb != copy.Load(at).rgb)) {
            result[0] = 1;
        }
    }
}
";

/// The shader and the buffers of a comparison. Made when the first one is
/// needed, on the device whose frames it compares.
#[derive(Debug)]
pub(crate) struct FrameComparer {
    shader: ID3D11ComputeShader,
    result: ID3D11Buffer,
    result_view: ID3D11UnorderedAccessView,
    readable: ID3D11Buffer,
}

impl FrameComparer {
    pub(crate) fn new(gpu: &GpuDevice) -> Result<Self> {
        let code = compile(SHADER_SOURCE, s!("cs_main"), s!("cs_5_0"))?;
        let result_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<u32>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
            StructureByteStride: size_of::<u32>() as u32,
            ..Default::default()
        };
        let readable_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<u32>() as u32,
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let context = "create frame comparison";
        let failed = |error| classify(context, error);
        let mut shader = None;
        let mut result = None;
        let mut result_view = None;
        let mut readable = None;
        // SAFETY: the byte slice and descriptors outlive the calls, and each
        // out pointer refers to a local `Option`.
        unsafe {
            let device = gpu.device();
            device
                .CreateComputeShader(blob_bytes(&code), None, Some(&mut shader))
                .map_err(failed)?;
            device
                .CreateBuffer(&result_desc, None, Some(&mut result))
                .map_err(failed)?;
            device
                .CreateBuffer(&readable_desc, None, Some(&mut readable))
                .map_err(failed)?;
            let result = created(result.clone(), context)?;
            device
                .CreateUnorderedAccessView(&result, None, Some(&mut result_view))
                .map_err(failed)?;
        }
        Ok(Self {
            shader: created(shader, context)?,
            result: created(result, context)?,
            result_view: created(result_view, context)?,
            readable: created(readable, context)?,
        })
    }

    /// Whether `frame` has the pixels of `copy`, which
    /// [`crate::surface::copy_frame`] made of an earlier frame. Waits for the
    /// GPU, so it is not for every frame.
    pub(crate) fn is_same(&self, gpu: &GpuDevice, frame: &Frame, copy: &Frame) -> Result<bool> {
        if frame.content_size != copy.content_size {
            return Ok(false);
        }
        let views = [
            Some(view(gpu, &frame.texture)?),
            Some(view(gpu, &copy.texture)?),
        ];
        let size = copy.content_size;
        let context = gpu.context();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: everything bound belongs to `gpu`'s device and lives until
        // it is unbound again below. The mapped memory holds one `u32` and is
        // read before it is unmapped.
        unsafe {
            context.ClearUnorderedAccessViewUint(&self.result_view, &[0; 4]);
            context.CSSetShader(&self.shader, None);
            context.CSSetShaderResources(0, Some(&views));
            context.CSSetUnorderedAccessViews(0, 1, Some(&Some(self.result_view.clone())), None);
            context.Dispatch(
                size.width.div_ceil(GROUP_SIDE),
                size.height.div_ceil(GROUP_SIDE),
                1,
            );
            // The frame's buffer goes back to the capture: nothing may keep it.
            context.CSSetShaderResources(0, Some(&[None, None]));
            context.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            context.CopyResource(&self.readable, &self.result);
            context
                .Map(&self.readable, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|error| classify("compare frames", error))?;
            let differs = mapped.pData.cast::<u32>().read();
            context.Unmap(&self.readable, 0);
            Ok(differs == 0)
        }
    }
}

fn view(gpu: &GpuDevice, texture: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
    let mut view = None;
    // SAFETY: the out pointer refers to a local `Option`.
    unsafe {
        gpu.device()
            .CreateShaderResourceView(texture, None, Some(&mut view))
    }
    .map_err(|error| classify("create texture view", error))?;
    created(view, "create texture view")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::FrameSource;
    use crate::gpu::AdapterPreference;
    use crate::surface::copy_frame;
    use crate::{PixelSize, SyntheticPattern, SyntheticSource};

    fn next(source: &mut SyntheticSource) -> Frame {
        source
            .next_frame()
            .expect("generate")
            .expect("every call generates a frame")
    }

    #[test]
    fn a_frame_is_the_same_as_its_copy_and_differs_from_the_next() {
        let gpu = GpuDevice::new(AdapterPreference::Software).expect("device");
        let comparer = FrameComparer::new(&gpu).expect("comparer");
        // Not a multiple of the thread group: the edge must count, too.
        let size = PixelSize::new(333, 211);
        let mut source =
            SyntheticSource::new(&gpu, size, 60, SyntheticPattern::MovingBar).expect("source");
        let first = next(&mut source);
        let copy = copy_frame(&gpu, &first).expect("copy");
        assert!(comparer.is_same(&gpu, &first, &copy).expect("compare"));
        drop(first);
        let second = next(&mut source);
        assert!(!comparer.is_same(&gpu, &second, &copy).expect("compare"));
        // The answer of one comparison does not stay for the next.
        let copy = copy_frame(&gpu, &second).expect("copy");
        assert!(comparer.is_same(&gpu, &second, &copy).expect("compare"));
    }

    #[test]
    fn frames_of_different_sizes_are_not_the_same() {
        let gpu = GpuDevice::new(AdapterPreference::Software).expect("device");
        let comparer = FrameComparer::new(&gpu).expect("comparer");
        let mut frames = [(320, 200), (320, 201)].map(|(width, height)| {
            let size = PixelSize::new(width, height);
            let mut source =
                SyntheticSource::new(&gpu, size, 60, SyntheticPattern::MovingBar).expect("source");
            copy_frame(&gpu, &next(&mut source)).expect("copy")
        });
        let [small, large] = &mut frames;
        assert!(!comparer.is_same(&gpu, large, small).expect("compare"));
    }
}
