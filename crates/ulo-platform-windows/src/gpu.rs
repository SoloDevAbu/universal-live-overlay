//! The Direct3D 11 device and the draw pipeline every overlay shares.

use std::ffi::c_void;

use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FLOAT32_MAX,
    D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11Device4, ID3D11DeviceContext,
    ID3D11DeviceContext1, ID3D11Multithread, ID3D11PixelShader, ID3D11SamplerState,
    ID3D11VertexShader,
};
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice, IDCompositionDevice};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    IDXGIAdapter, IDXGIAdapter1, IDXGIAdapter3, IDXGIDevice, IDXGIFactory2,
};
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::core::{Interface, PCSTR, s};

use crate::error::{Context, PlatformError, Result};

/// What kind of adapter the device runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterKind {
    /// A real GPU.
    Hardware,
    /// WARP, the software renderer Windows falls back to without a GPU.
    Software,
}

/// Which adapter to create the device on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AdapterPreference {
    /// A real GPU when there is one, otherwise the software renderer.
    #[default]
    Auto,
    /// Always the software renderer. Gives the same pixels on every machine.
    Software,
}

/// The Direct3D 11 device with everything that is created once and shared by
/// all capture sessions and overlays: the composition device, the shaders and
/// the sampler.
///
/// Drawing uses the immediate context, so all drawing happens on the thread
/// that owns the overlays. The capture system uses the device from its own
/// threads, which is why multithread protection is switched on.
#[derive(Debug)]
pub struct GpuDevice {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    context1: ID3D11DeviceContext1,
    composition: IDCompositionDevice,
    kind: AdapterKind,
    adapter_name: String,
    vertex_shader: ID3D11VertexShader,
    pixel_shader: ID3D11PixelShader,
    dressed_shader: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    draw_buffer: ID3D11Buffer,
}

impl GpuDevice {
    /// Creates the device and the shared pipeline.
    pub fn new(preference: AdapterPreference) -> Result<Self> {
        let (device, context) = match preference {
            AdapterPreference::Software => create_device(D3D_DRIVER_TYPE_WARP)?,
            AdapterPreference::Auto => create_device(D3D_DRIVER_TYPE_HARDWARE)
                .or_else(|_| create_device(D3D_DRIVER_TYPE_WARP))?,
        };

        let multithread: ID3D11Multithread = context.cast().context("query multithread")?;
        // SAFETY: plain COM call on a live interface.
        let _ = unsafe { multithread.SetMultithreadProtected(true) };

        let context1: ID3D11DeviceContext1 = context.cast().context("query Direct3D 11.1")?;
        let dxgi_device: IDXGIDevice = device.cast().context("query DXGI device")?;
        let (kind, adapter_name) = adapter_identity(&dxgi_device);
        // SAFETY: the DXGI device is live for the call.
        let composition: IDCompositionDevice =
            unsafe { DCompositionCreateDevice(&dxgi_device) }.context("create composition")?;

        let vertex_code = compile(SHADER_SOURCE, s!("vs_main"), s!("vs_5_0"))?;
        let pixel_code = compile(SHADER_SOURCE, s!("ps_plain"), s!("ps_5_0"))?;
        let dressed_code = compile(SHADER_SOURCE, s!("ps_dressed"), s!("ps_5_0"))?;
        let mut vertex_shader = None;
        let mut pixel_shader = None;
        let mut dressed_shader = None;
        let mut sampler = None;
        let mut draw_buffer = None;
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: D3D11_FLOAT32_MAX,
            ..Default::default()
        };
        let buffer_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<[f32; DRAW_CONSTANTS]>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        // SAFETY: the byte slices and descriptors outlive the calls, and each
        // out pointer refers to a local `Option`.
        unsafe {
            device
                .CreateVertexShader(blob_bytes(&vertex_code), None, Some(&mut vertex_shader))
                .context("create vertex shader")?;
            device
                .CreatePixelShader(blob_bytes(&pixel_code), None, Some(&mut pixel_shader))
                .context("create pixel shader")?;
            device
                .CreatePixelShader(blob_bytes(&dressed_code), None, Some(&mut dressed_shader))
                .context("create pixel shader")?;
            device
                .CreateSamplerState(&sampler_desc, Some(&mut sampler))
                .context("create sampler")?;
            device
                .CreateBuffer(&buffer_desc, None, Some(&mut draw_buffer))
                .context("create constant buffer")?;
        }

        Ok(Self {
            device,
            context,
            context1,
            composition,
            kind,
            adapter_name,
            vertex_shader: created(vertex_shader, "create vertex shader")?,
            pixel_shader: created(pixel_shader, "create pixel shader")?,
            dressed_shader: created(dressed_shader, "create pixel shader")?,
            sampler: created(sampler, "create sampler")?,
            draw_buffer: created(draw_buffer, "create constant buffer")?,
        })
    }

    /// Has `event` signalled when the system takes the device away (driver
    /// update or crash, adapter removed). The registration ends with the
    /// device. Returns whether the system accepted it.
    pub(crate) fn signal_removal(&self, event: HANDLE) -> bool {
        let Ok(device) = self.device.cast::<ID3D11Device4>() else {
            return false;
        };
        // SAFETY: the event outlives the device: the caller owns both and
        // drops the device first.
        unsafe { device.RegisterDeviceRemovedEvent(event) }.is_ok()
    }

    /// Whether the system has taken the device away.
    pub(crate) fn is_removed(&self) -> bool {
        // SAFETY: plain COM call on a live device.
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }

    /// Whether the device runs on a real GPU or on the software renderer.
    pub fn kind(&self) -> AdapterKind {
        self.kind
    }

    /// The adapter's product name, such as the name of the graphics card.
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// The Direct3D 11 device.
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// The immediate context. Use it only on the thread that owns the overlays.
    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }

    pub(crate) fn context1(&self) -> &ID3D11DeviceContext1 {
        &self.context1
    }

    pub(crate) fn composition(&self) -> &IDCompositionDevice {
        &self.composition
    }

    pub(crate) fn vertex_shader(&self) -> &ID3D11VertexShader {
        &self.vertex_shader
    }

    /// Draws the bare picture.
    pub(crate) fn pixel_shader(&self) -> &ID3D11PixelShader {
        &self.pixel_shader
    }

    /// Draws a picture with round corners or a border.
    pub(crate) fn dressed_shader(&self) -> &ID3D11PixelShader {
        &self.dressed_shader
    }

    pub(crate) fn sampler(&self) -> &ID3D11SamplerState {
        &self.sampler
    }

    pub(crate) fn draw_buffer(&self) -> &ID3D11Buffer {
        &self.draw_buffer
    }

    /// The device as the WinRT object Windows Graphics Capture asks for.
    pub(crate) fn winrt_device(&self) -> Result<IDirect3DDevice> {
        let dxgi_device: IDXGIDevice = self.device.cast().context("query DXGI device")?;
        // SAFETY: the DXGI device is live for the call.
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
            .and_then(|inspectable| inspectable.cast())
            .context("wrap device for capture")
    }

    /// The DXGI factory that created the device's adapter.
    pub(crate) fn dxgi_factory(&self) -> Result<IDXGIFactory2> {
        // SAFETY: plain COM calls on live interfaces.
        unsafe { self.adapter()?.GetParent() }.context("get DXGI factory")
    }

    fn adapter(&self) -> Result<IDXGIAdapter> {
        let dxgi_device: IDXGIDevice = self.device.cast().context("query DXGI device")?;
        // SAFETY: plain COM call on a live interface.
        unsafe { dxgi_device.GetAdapter() }.context("get adapter")
    }

    /// Bytes of video memory this process uses on the adapter, when the
    /// adapter reports it. The software renderer and virtual adapters keep
    /// textures in system memory and report nothing or zero, which is `None`.
    pub fn video_memory_bytes(&self) -> Option<u64> {
        if self.kind == AdapterKind::Software {
            return None;
        }
        let adapter: IDXGIAdapter3 = self.adapter().ok()?.cast().ok()?;
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: `info` is valid for the call.
        unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }
            .ok()?;
        (info.CurrentUsage > 0).then_some(info.CurrentUsage)
    }
}

/// Asks the adapter itself. A machine without a GPU still offers a
/// "hardware" device, which is the software renderer under another name.
fn adapter_identity(device: &IDXGIDevice) -> (AdapterKind, String) {
    /// Vendor and device number of the Microsoft Basic Render Driver.
    const BASIC_RENDER_DRIVER: (u32, u32) = (0x1414, 0x8c);
    // SAFETY: plain COM calls on live interfaces.
    let description = unsafe { device.GetAdapter() }
        .and_then(|adapter| adapter.cast::<IDXGIAdapter1>())
        .and_then(|adapter| unsafe { adapter.GetDesc1() });
    let Ok(description) = description else {
        return (AdapterKind::Software, String::from("unknown adapter"));
    };
    let software = description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
        || (description.VendorId, description.DeviceId) == BASIC_RENDER_DRIVER;
    let length = description
        .Description
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(description.Description.len());
    let name = String::from_utf16_lossy(&description.Description[..length]);
    let kind = if software {
        AdapterKind::Software
    } else {
        AdapterKind::Hardware
    };
    (kind, name)
}

fn create_device(driver: D3D_DRIVER_TYPE) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut device = None;
    let mut context = None;
    // SAFETY: the out pointers refer to local `Option`s and the level list
    // outlives the call.
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            // BGRA support is what DirectComposition and the capture API need.
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .context("create Direct3D device")?;
    Ok((
        created(device, "create Direct3D device")?,
        created(context, "create Direct3D device")?,
    ))
}

/// Unwraps an out parameter that a successful call must have filled.
pub(crate) fn created<T>(value: Option<T>, context: &'static str) -> Result<T> {
    value.ok_or(PlatformError::Os {
        context,
        source: windows::core::Error::empty(),
    })
}

// How many floats the constants of a draw call are.
pub(crate) use ulo_core::look::DRAW_CONSTANTS;

/// One triangle over the whole viewport and two pixel shaders.
///
/// `ps_plain` is the bare picture: one texture read a pixel. The viewport is
/// set to where the picture goes, and the texture coordinates run across it.
///
/// `ps_dressed` is for an overlay with round corners or a border, drawn
/// with the viewport on the whole target. It finds, for the pixel it is
/// asked for, what the overlay shows there: the part of the source that is
/// drawn into `dest_rect`, the background around it, the border along the
/// edge, and nothing outside the round corners.
///
/// Colours leave premultiplied. Alpha of the picture is forced to 1 because
/// captured frames can carry alpha that means nothing.
const SHADER_SOURCE: &str = r"
cbuffer Draw : register(b0) {
    float4 uv_rect;      // part of the texture: offset xy, extent zw
    float4 dest_rect;    // where it goes on the target, pixels: origin xy, size zw
    float4 shape;        // target width, height, corner radius, border width
    float4 border_color; // premultiplied
    float4 background;   // premultiplied
    float4 uv_bounds;    // limits of the texture coordinates: min xy, max zw
};
Texture2D source_texture : register(t0);
SamplerState source_sampler : register(s0);
struct VsOut { float4 position : SV_Position; float2 uv : TEXCOORD0; };
VsOut vs_main(uint id : SV_VertexID) {
    VsOut o;
    float2 t = float2((id << 1) & 2, id & 2);
    o.position = float4(t * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.uv = uv_rect.xy + t * uv_rect.zw;
    return o;
}
float4 ps_plain(VsOut i) : SV_Target {
    // Never closer to the edge of the part shown than half a texel:
    // smoothing must not mix in what lies beside it.
    float2 uv = clamp(i.uv, uv_bounds.xy, uv_bounds.zw);
    return float4(source_texture.SampleLevel(source_sampler, uv, 0.0).rgb, 1.0);
}
float4 ps_dressed(VsOut i) : SV_Target {
    float2 p = i.position.xy;
    float2 rel = (p - dest_rect.xy) / dest_rect.zw;
    float4 color = background;
    if (rel.x >= 0.0 && rel.y >= 0.0 && rel.x <= 1.0 && rel.y <= 1.0) {
        float2 uv = clamp(uv_rect.xy + rel * uv_rect.zw, uv_bounds.xy, uv_bounds.zw);
        color = float4(source_texture.SampleLevel(source_sampler, uv, 0.0).rgb, 1.0);
    }
    float2 half_size = shape.xy * 0.5;
    float2 q = abs(p - half_size) - (half_size - shape.z);
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - shape.z;
    if (shape.w > 0.0) {
        color = lerp(border_color, color, saturate(0.5 - (d + shape.w)));
    }
    return color * saturate(0.5 - d);
}
";

pub(crate) fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: the source slice outlives the call, the names are static
    // null-terminated strings and the out pointers refer to local `Option`s.
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast::<c_void>(),
            source.len(),
            None,
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    match (result, code) {
        (Ok(()), Some(code)) => Ok(code),
        _ => Err(PlatformError::Shader(
            errors
                .map(|blob| String::from_utf8_lossy(blob_bytes(&blob)).into_owned())
                .unwrap_or_default(),
        )),
    }
}

pub(crate) fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob owns `GetBufferSize` bytes at `GetBufferPointer` for as
    // long as it lives, and the returned slice borrows the blob.
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    }
}
