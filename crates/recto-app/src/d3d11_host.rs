use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::epaint::{self, Primitive};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE,
    D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_SRV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDeviceAndSwapChain, ID3D11BlendState, ID3D11Buffer, ID3D11Device,
    ID3D11DeviceContext, ID3D11InputLayout, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_INDEX_BUFFER,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_VERTEX_BUFFER, D3D11_BLEND_DESC,
    D3D11_BLEND_INV_DEST_ALPHA, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD,
    D3D11_BOX, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_ALWAYS,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_FLAG, D3D11_CULL_NONE, D3D11_FILL_SOLID,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_INPUT_ELEMENT_DESC,
    D3D11_INPUT_PER_VERTEX_DATA, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD,
    D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_SUBRESOURCE_DATA,
    D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_TEXTURE_ADDRESS_MIRROR, D3D11_TEXTURE_ADDRESS_WRAP, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_FORMAT_UNKNOWN, DXGI_MODE_DESC, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory, IDXGISwapChain, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT,
    DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_DISCARD,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::StudioApp;

const DIRECT_MESH_MIN_VERTICES: usize = 512;

pub(crate) struct FrameMesh {
    clip_rect: egui::Rect,
    mesh: Arc<epaint::Mesh>,
    transform: egui::emath::TSTransform,
}

pub(crate) fn prepare_frame_meshes(
    ctx: &egui::Context,
    shapes: Vec<epaint::ClippedShape>,
    pixels_per_point: f32,
) -> Vec<FrameMesh> {
    let mut meshes = Vec::new();
    let mut pending_shapes = Vec::new();
    let debug_tessellation = ctx.tessellation_options(|options| {
        options.debug_paint_clip_rects
            || options.debug_paint_text_rects
            || options.debug_ignore_clip_rects
            || options.validate_meshes
    });
    let flush = |pending: &mut Vec<_>, meshes: &mut Vec<_>| {
        if !pending.is_empty() {
            meshes.extend(
                ctx.tessellate(std::mem::take(pending), pixels_per_point)
                    .into_iter()
                    .filter_map(|item| match item.primitive {
                        Primitive::Mesh(mesh) => Some(FrameMesh {
                            clip_rect: item.clip_rect,
                            mesh: Arc::new(mesh),
                            transform: egui::emath::TSTransform::IDENTITY,
                        }),
                        Primitive::Callback(_) => None,
                    }),
            );
        }
    };
    if debug_tessellation {
        pending_shapes = shapes;
    } else {
        for item in shapes {
            match &item.shape {
                egui::Shape::Mesh(mesh)
                    if Arc::strong_count(mesh) > 1
                        && mesh.vertices.len() >= DIRECT_MESH_MIN_VERTICES =>
                {
                    if item.clip_rect.is_positive() && item.transform_after_tessellation.is_valid()
                    {
                        flush(&mut pending_shapes, &mut meshes);
                        meshes.push(FrameMesh {
                            clip_rect: item.clip_rect,
                            mesh: Arc::clone(mesh),
                            transform: item.transform_after_tessellation,
                        });
                    }
                }
                _ => pending_shapes.push(item),
            }
        }
    }
    flush(&mut pending_shapes, &mut meshes);
    meshes
}

#[cfg(test)]
mod mesh_tests {
    use super::*;

    #[test]
    fn frame_preparation_shares_cached_meshes_and_preserves_draw_order_and_clipping() {
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        let rect = egui::Rect::from_min_max(egui::pos2(3.0, 4.0), egui::pos2(12.0, 19.0));
        let mut cached = epaint::Mesh::default();
        for _ in 0..DIRECT_MESH_MIN_VERTICES / 4 {
            cached.add_colored_rect(rect, egui::Color32::BLUE);
        }
        let cached = Arc::new(cached);
        let clip = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(26.0, 28.0));
        let shapes = vec![
            epaint::ClippedShape {
                clip_rect: clip,
                shape: egui::Shape::rect_filled(rect, 0.0, egui::Color32::RED),
                transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
            },
            epaint::ClippedShape {
                clip_rect: clip,
                shape: egui::Shape::Mesh(Arc::clone(&cached)),
                transform_after_tessellation: egui::emath::TSTransform::new(
                    egui::vec2(8.0, 2.0),
                    1.25,
                ),
            },
            epaint::ClippedShape {
                clip_rect: clip,
                shape: egui::Shape::rect_filled(rect, 0.0, egui::Color32::GREEN),
                transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
            },
        ];
        let expected = ctx.tessellate(shapes.clone(), 1.0);
        let prepared = prepare_frame_meshes(&ctx, shapes, 1.0);
        assert_eq!(prepared.len(), 3);
        assert!(Arc::ptr_eq(&prepared[1].mesh, &cached));
        let expected: Vec<_> = expected
            .iter()
            .flat_map(|item| match &item.primitive {
                Primitive::Mesh(mesh) => mesh.indices.iter().map(|&index| {
                    (
                        item.clip_rect,
                        mesh.texture_id,
                        mesh.vertices[index as usize],
                    )
                }),
                Primitive::Callback(_) => unreachable!(),
            })
            .collect();
        let actual: Vec<_> = prepared
            .iter()
            .flat_map(|item| {
                item.mesh.indices.iter().map(|&index| {
                    let mut vertex = item.mesh.vertices[index as usize];
                    vertex.pos = item.transform * vertex.pos;
                    (item.clip_rect, item.mesh.texture_id, vertex)
                })
            })
            .collect();
        assert_eq!(expected, actual);
    }
}

const EGUI_HLSL: &str = r#"
cbuffer ScreenConstants : register(b0) {
    float2 screen_size;
    float2 _pad;
};

struct VsIn {
    float2 pos   : POSITION;
    float2 uv    : TEXCOORD0;
    float4 color : COLOR0;
};

struct VsOut {
    float4 pos   : SV_POSITION;
    float2 uv    : TEXCOORD0;
    float4 color : COLOR0;
};

VsOut vs_main(VsIn input) {
    VsOut o;
    o.pos = float4(
        2.0 * input.pos.x / max(screen_size.x, 1.0) - 1.0,
        1.0 - 2.0 * input.pos.y / max(screen_size.y, 1.0),
        0.0,
        1.0
    );
    o.uv = input.uv;
    o.color = input.color;
    return o;
}

Texture2D tex0 : register(t0);
SamplerState samp0 : register(s0);

float4 ps_main(VsOut input) : SV_TARGET {
    return input.color * tex0.Sample(samp0, input.uv);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct ScreenConstants {
    screen_size: [f32; 2],
    _pad: [f32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SamplerKey {
    nearest: bool,
    wrap_u: u8,
    wrap_v: u8,
}

impl SamplerKey {
    fn from_options(options: egui::TextureOptions) -> Self {
        let wrap = |mode: egui::TextureWrapMode| match mode {
            egui::TextureWrapMode::ClampToEdge => 0,
            egui::TextureWrapMode::Repeat => 1,
            egui::TextureWrapMode::MirroredRepeat => 2,
        };
        Self {
            nearest: options.magnification == egui::TextureFilter::Nearest,
            wrap_u: wrap(options.wrap_mode),
            wrap_v: wrap(options.wrap_mode),
        }
    }
}

struct GpuTexture {
    texture: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
    sampler: SamplerKey,
}

#[derive(Clone, Copy)]
struct DrawCall {
    scissor: RECT,
    tex_id: egui::TextureId,
    index_count: u32,
    start_index: u32,
    base_vertex: i32,
}

struct D3D11Renderer {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain,
    rtv: Option<ID3D11RenderTargetView>,
    width: u32,
    height: u32,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    input_layout: ID3D11InputLayout,
    blend_state: ID3D11BlendState,
    rasterizer_state: ID3D11RasterizerState,
    constant_buffer: ID3D11Buffer,
    screen_size: Option<[f32; 2]>,
    vertex_buffer: Option<ID3D11Buffer>,
    vertex_capacity: usize,
    index_buffer: Option<ID3D11Buffer>,
    index_capacity: usize,
    draw_calls: Vec<DrawCall>,
    textures: HashMap<egui::TextureId, GpuTexture>,
    samplers: HashMap<SamplerKey, ID3D11SamplerState>,
    adapter_summary: String,
}

fn compile_hlsl(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>, String> {
    let mut blob = None;
    let mut err_blob = None;
    let res = unsafe {
        D3DCompile(
            EGUI_HLSL.as_ptr().cast(),
            EGUI_HLSL.len(),
            s!("egui_d3d11.hlsl"),
            None,
            None,
            entry,
            target,
            1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &mut blob,
            Some(&mut err_blob),
        )
    };
    if let Err(err) = res {
        let msg = err_blob
            .map(|b| unsafe {
                let slice = std::slice::from_raw_parts(
                    b.GetBufferPointer().cast::<u8>(),
                    b.GetBufferSize(),
                );
                String::from_utf8_lossy(slice).into_owned()
            })
            .unwrap_or_else(|| err.to_string());
        return Err(format!("HLSL compile error: {msg}"));
    }
    let blob = blob.ok_or("D3DCompile returned no shader bytecode")?;
    let bytes = unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
            .to_vec()
    };
    Ok(bytes)
}

fn feature_level_label(level: D3D_FEATURE_LEVEL) -> &'static str {
    if level == D3D_FEATURE_LEVEL_11_0 {
        "11.0"
    } else if level == D3D_FEATURE_LEVEL_10_1 {
        "10.1"
    } else if level == D3D_FEATURE_LEVEL_10_0 {
        "10.0"
    } else {
        "10+"
    }
}

impl D3D11Renderer {
    fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self, String> {
        let width = width.max(1);
        let height = height.max(1);
        let swap_desc = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC {
                Width: width,
                Height: height,
                RefreshRate: DXGI_RATIONAL {
                    Numerator: 0,
                    Denominator: 1,
                },
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ..Default::default()
            },
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            OutputWindow: hwnd,
            Windowed: true.into(),
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: 0,
        };

        let levels = [
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let create = |driver: D3D_DRIVER_TYPE, desc: &DXGI_SWAP_CHAIN_DESC| {
            let mut swap_chain = None;
            let mut device = None;
            let mut ctx = None;
            let mut feature_level = D3D_FEATURE_LEVEL_10_0;
            unsafe {
                D3D11CreateDeviceAndSwapChain(
                    None,
                    driver,
                    Default::default(),
                    D3D11_CREATE_DEVICE_FLAG(0),
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(desc),
                    Some(&mut swap_chain),
                    Some(&mut device),
                    Some(&mut feature_level),
                    Some(&mut ctx),
                )
            }
            .map_err(|error| error.to_string())?;
            Ok::<_, String>((
                swap_chain.ok_or("Missing DXGI swap chain")?,
                device.ok_or("Missing D3D11 device")?,
                ctx.ok_or("Missing D3D11 immediate context")?,
                feature_level,
            ))
        };
        // Use flip presentation to share buffers with the Windows compositor.
        // Keep hardware rendering available on drivers that only support blt.
        let (resources, driver_kind, presentation) = match create(
            D3D_DRIVER_TYPE_HARDWARE,
            &swap_desc,
        ) {
            Ok(resources) => (resources, "Hardware", "flip"),
            Err(flip_error) => {
                let legacy_desc = DXGI_SWAP_CHAIN_DESC {
                    SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                    ..swap_desc
                };
                match create(D3D_DRIVER_TYPE_HARDWARE, &legacy_desc) {
                        Ok(resources) => (resources, "Hardware", "blt"),
                        Err(hardware_error) => (
                            create(D3D_DRIVER_TYPE_WARP, &legacy_desc).map_err(|warp_error| {
                                format!(
                                    "D3D11 init failed (flip: {flip_error}; blt: {hardware_error}; WARP: {warp_error})"
                                )
                            })?,
                            "Software WARP",
                            "blt",
                        ),
                    }
            }
        };
        let (swap_chain, device, ctx, feature_level) = resources;

        let mut adapter_name = String::from("GPU");
        if let Ok(dxgi_device) = device.cast::<IDXGIDevice>() {
            if let Ok(adapter) = unsafe { dxgi_device.GetAdapter() } {
                if let Ok(desc) = unsafe { adapter.GetDesc() } {
                    let end = desc
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.Description.len());
                    adapter_name = String::from_utf16_lossy(&desc.Description[..end]);
                }
                if let Ok(factory) = unsafe { adapter.GetParent::<IDXGIFactory>() } {
                    let _ = unsafe { factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER) };
                }
            }
        }
        let adapter_summary = format!(
            "{driver_kind} D3D11 ({}) · {adapter_name}",
            feature_level_label(feature_level)
        );
        if std::env::var_os("RECTO_LOG_GPU").is_some() {
            eprintln!("[recto-gpu] {adapter_summary} · {presentation} presentation");
        }

        let vs_code = compile_hlsl(s!("vs_main"), s!("vs_4_0"))?;
        let ps_code = compile_hlsl(s!("ps_main"), s!("ps_4_0"))?;

        let mut vs = None;
        unsafe { device.CreateVertexShader(&vs_code, None, Some(&mut vs)) }
            .map_err(|e| format!("CreateVertexShader: {e}"))?;
        let vs = vs.unwrap();

        let mut ps = None;
        unsafe { device.CreatePixelShader(&ps_code, None, Some(&mut ps)) }
            .map_err(|e| format!("CreatePixelShader: {e}"))?;
        let ps = ps.unwrap();

        let input_elems = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 8,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                InputSlot: 0,
                AlignedByteOffset: 16,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];
        let mut input_layout = None;
        unsafe { device.CreateInputLayout(&input_elems, &vs_code, Some(&mut input_layout)) }
            .map_err(|e| format!("CreateInputLayout: {e}"))?;
        let input_layout = input_layout.unwrap();

        let mut blend_desc = D3D11_BLEND_DESC::default();
        blend_desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_INV_DEST_ALPHA,
            DestBlendAlpha: D3D11_BLEND_ONE,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut blend_state = None;
        unsafe { device.CreateBlendState(&blend_desc, Some(&mut blend_state)) }
            .map_err(|e| format!("CreateBlendState: {e}"))?;
        let blend_state = blend_state.unwrap();

        let raster_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            ScissorEnable: true.into(),
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        let mut rasterizer_state = None;
        unsafe { device.CreateRasterizerState(&raster_desc, Some(&mut rasterizer_state)) }
            .map_err(|e| format!("CreateRasterizerState: {e}"))?;
        let rasterizer_state = rasterizer_state.unwrap();

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<ScreenConstants>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let mut constant_buffer = None;
        unsafe { device.CreateBuffer(&cb_desc, None, Some(&mut constant_buffer)) }
            .map_err(|e| format!("CreateBuffer(CB): {e}"))?;
        let constant_buffer = constant_buffer.unwrap();

        let mut renderer = Self {
            device,
            ctx,
            swap_chain,
            rtv: None,
            width,
            height,
            vs,
            ps,
            input_layout,
            blend_state,
            rasterizer_state,
            constant_buffer,
            screen_size: None,
            vertex_buffer: None,
            vertex_capacity: 0,
            index_buffer: None,
            index_capacity: 0,
            draw_calls: Vec::new(),
            textures: HashMap::new(),
            samplers: HashMap::new(),
            adapter_summary,
        };
        renderer.create_render_target()?;
        Ok(renderer)
    }

    fn create_render_target(&mut self) -> Result<(), String> {
        let back_buffer: ID3D11Texture2D =
            unsafe { self.swap_chain.GetBuffer(0) }.map_err(|e| format!("GetBuffer(0): {e}"))?;
        let mut rtv = None;
        unsafe {
            self.device
                .CreateRenderTargetView(&back_buffer, None, Some(&mut rtv))
        }
        .map_err(|e| format!("CreateRenderTargetView: {e}"))?;
        self.rtv = rtv;
        Ok(())
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        let width = width.max(1);
        let height = height.max(1);
        if self.width == width && self.height == height && self.rtv.is_some() {
            return Ok(());
        }
        unsafe { self.ctx.OMSetRenderTargets(None, None) };
        self.rtv = None;
        unsafe {
            self.swap_chain.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )
        }
        .map_err(|e| format!("ResizeBuffers: {e}"))?;
        self.width = width;
        self.height = height;
        self.create_render_target()
    }

    fn get_or_create_sampler(&mut self, key: SamplerKey) -> Result<ID3D11SamplerState, String> {
        if let Some(s) = self.samplers.get(&key) {
            return Ok(s.clone());
        }
        let addr = |w: u8| match w {
            1 => D3D11_TEXTURE_ADDRESS_WRAP,
            2 => D3D11_TEXTURE_ADDRESS_MIRROR,
            _ => D3D11_TEXTURE_ADDRESS_CLAMP,
        };
        let desc = D3D11_SAMPLER_DESC {
            Filter: if key.nearest {
                D3D11_FILTER_MIN_MAG_MIP_POINT
            } else {
                D3D11_FILTER_MIN_MAG_MIP_LINEAR
            },
            AddressU: addr(key.wrap_u),
            AddressV: addr(key.wrap_v),
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_ALWAYS,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut sampler = None;
        unsafe { self.device.CreateSamplerState(&desc, Some(&mut sampler)) }
            .map_err(|e| format!("CreateSamplerState: {e}"))?;
        let sampler = sampler.unwrap();
        self.samplers.insert(key, sampler.clone());
        Ok(sampler)
    }

    fn update_texture(
        &mut self,
        id: egui::TextureId,
        delta: &epaint::ImageDelta,
    ) -> Result<(), String> {
        let width = delta.image.width() as u32;
        let height = delta.image.height() as u32;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let epaint::ImageData::Color(image) = &delta.image;
        let bytes: &[u8] = bytemuck::cast_slice(&image.pixels);
        let sampler = SamplerKey::from_options(delta.options);

        if let Some(pos) = delta.pos {
            if let Some(existing) = self.textures.get_mut(&id) {
                existing.sampler = sampler;
                let left = pos[0] as u32;
                let top = pos[1] as u32;
                let box_ = D3D11_BOX {
                    left,
                    top,
                    front: 0,
                    right: (left + width).min(existing.width),
                    bottom: (top + height).min(existing.height),
                    back: 1,
                };
                if box_.right > box_.left && box_.bottom > box_.top {
                    unsafe {
                        self.ctx.UpdateSubresource(
                            &existing.texture,
                            0,
                            Some(&box_),
                            bytes.as_ptr().cast(),
                            width * 4,
                            0,
                        );
                    }
                }
                return Ok(());
            }
        }

        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bytes.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe {
            self.device
                .CreateTexture2D(&tex_desc, Some(&init), Some(&mut texture))
        }
        .map_err(|e| format!("CreateTexture2D: {e}"))?;
        let texture = texture.unwrap();

        let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut srv = None;
        unsafe {
            self.device
                .CreateShaderResourceView(&texture, Some(&srv_desc), Some(&mut srv))
        }
        .map_err(|e| format!("CreateShaderResourceView: {e}"))?;
        let srv = srv.unwrap();

        self.textures.insert(
            id,
            GpuTexture {
                texture,
                srv,
                width,
                height,
                sampler,
            },
        );
        Ok(())
    }

    fn ensure_vertex_buffer(&mut self, needed: usize) -> Result<(), String> {
        if needed <= self.vertex_capacity && self.vertex_buffer.is_some() {
            return Ok(());
        }
        let cap = needed.max(4096).next_power_of_two();
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: (cap * std::mem::size_of::<epaint::Vertex>()) as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let mut buf = None;
        unsafe { self.device.CreateBuffer(&desc, None, Some(&mut buf)) }
            .map_err(|e| format!("CreateBuffer(VB): {e}"))?;
        self.vertex_buffer = buf;
        self.vertex_capacity = cap;
        Ok(())
    }

    fn ensure_index_buffer(&mut self, needed: usize) -> Result<(), String> {
        if needed <= self.index_capacity && self.index_buffer.is_some() {
            return Ok(());
        }
        let cap = needed.max(8192).next_power_of_two();
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: (cap * std::mem::size_of::<u32>()) as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_INDEX_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let mut buf = None;
        unsafe { self.device.CreateBuffer(&desc, None, Some(&mut buf)) }
            .map_err(|e| format!("CreateBuffer(IB): {e}"))?;
        self.index_buffer = buf;
        self.index_capacity = cap;
        Ok(())
    }

    fn render(
        &mut self,
        pixels_per_point: f32,
        textures_delta: &egui::TexturesDelta,
        meshes: &[FrameMesh],
    ) -> Result<(), String> {
        for (id, deltas) in &textures_delta.set {
            for delta in deltas {
                self.update_texture(*id, delta)?;
            }
        }

        let Some(rtv) = self.rtv.clone() else {
            return Ok(());
        };
        let clear_color = [0.094_f32, 0.094, 0.094, 1.0];
        unsafe {
            self.ctx
                .OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            self.ctx.ClearRenderTargetView(&rtv, &clear_color);
        }

        let mut total_verts = 0usize;
        let mut total_indices = 0usize;
        for item in meshes {
            if !item.mesh.vertices.is_empty() && !item.mesh.indices.is_empty() {
                total_verts += item.mesh.vertices.len();
                total_indices += item.mesh.indices.len();
            }
        }

        if total_verts > 0 && total_indices > 0 {
            self.ensure_vertex_buffer(total_verts)?;
            self.ensure_index_buffer(total_indices)?;
            let vb = self.vertex_buffer.as_ref().expect("vertex buffer").clone();
            let ib = self.index_buffer.as_ref().expect("index buffer").clone();

            let screen_size = [
                self.width as f32 / pixels_per_point,
                self.height as f32 / pixels_per_point,
            ];
            if self.screen_size != Some(screen_size) {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                unsafe {
                    self.ctx.Map(
                        &self.constant_buffer,
                        0,
                        D3D11_MAP_WRITE_DISCARD,
                        0,
                        Some(&mut mapped),
                    )
                }
                .map_err(|e| format!("Map(CB): {e}"))?;
                unsafe {
                    mapped
                        .pData
                        .cast::<ScreenConstants>()
                        .write(ScreenConstants {
                            screen_size,
                            _pad: [0.0, 0.0],
                        });
                    self.ctx.Unmap(&self.constant_buffer, 0);
                }
                self.screen_size = Some(screen_size);
            }

            let mut mapped_vb = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.ctx
                    .Map(&vb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped_vb))
            }
            .map_err(|e| format!("Map(VB): {e}"))?;
            let mut mapped_ib = D3D11_MAPPED_SUBRESOURCE::default();
            if let Err(error) = unsafe {
                self.ctx
                    .Map(&ib, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped_ib))
            } {
                unsafe { self.ctx.Unmap(&vb, 0) };
                return Err(format!("Map(IB): {error}"));
            }
            let vertices = mapped_vb.pData.cast::<epaint::Vertex>();
            let indices = mapped_ib.pData.cast::<u32>();

            let mut v_off = 0usize;
            let mut i_off = 0usize;
            self.draw_calls.clear();
            self.draw_calls.reserve(meshes.len());

            for clipped in meshes {
                let mesh = &clipped.mesh;
                if mesh.vertices.is_empty() || mesh.indices.is_empty() {
                    continue;
                }
                let left = (clipped.clip_rect.min.x * pixels_per_point)
                    .round()
                    .clamp(0.0, self.width as f32) as i32;
                let top = (clipped.clip_rect.min.y * pixels_per_point)
                    .round()
                    .clamp(0.0, self.height as f32) as i32;
                let right = (clipped.clip_rect.max.x * pixels_per_point)
                    .round()
                    .clamp(0.0, self.width as f32) as i32;
                let bottom = (clipped.clip_rect.max.y * pixels_per_point)
                    .round()
                    .clamp(0.0, self.height as f32) as i32;
                if right <= left || bottom <= top {
                    continue;
                }
                let v_len = mesh.vertices.len();
                let i_len = mesh.indices.len();
                // Both offsets are bounded by the totals used to allocate the mapped buffers.
                unsafe {
                    if clipped.transform == egui::emath::TSTransform::IDENTITY {
                        std::ptr::copy_nonoverlapping(
                            mesh.vertices.as_ptr(),
                            vertices.add(v_off),
                            v_len,
                        );
                    } else {
                        // Apply the final pan or drag transform as we upload. The source mesh stays shared.
                        for (index, vertex) in mesh.vertices.iter().enumerate() {
                            vertices.add(v_off + index).write(epaint::Vertex {
                                pos: clipped.transform * vertex.pos,
                                ..*vertex
                            });
                        }
                    }
                    std::ptr::copy_nonoverlapping(mesh.indices.as_ptr(), indices.add(i_off), i_len);
                }
                self.draw_calls.push(DrawCall {
                    scissor: RECT {
                        left,
                        top,
                        right,
                        bottom,
                    },
                    tex_id: mesh.texture_id,
                    index_count: i_len as u32,
                    start_index: i_off as u32,
                    base_vertex: v_off as i32,
                });
                v_off += v_len;
                i_off += i_len;
            }

            unsafe {
                self.ctx.Unmap(&vb, 0);
                self.ctx.Unmap(&ib, 0);
            }

            let viewport = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.width as f32,
                Height: self.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let stride = std::mem::size_of::<epaint::Vertex>() as u32;
            let offset = 0u32;
            unsafe {
                self.ctx.RSSetViewports(Some(&[viewport]));
                self.ctx.IASetInputLayout(&self.input_layout);
                self.ctx
                    .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.ctx
                    .IASetVertexBuffers(0, 1, Some(&Some(vb)), Some(&stride), Some(&offset));
                self.ctx.IASetIndexBuffer(&ib, DXGI_FORMAT_R32_UINT, 0);
                self.ctx.VSSetShader(&self.vs, None);
                self.ctx
                    .VSSetConstantBuffers(0, Some(&[Some(self.constant_buffer.clone())]));
                self.ctx.PSSetShader(&self.ps, None);
                self.ctx
                    .OMSetBlendState(&self.blend_state, None, 0xFFFF_FFFF);
                self.ctx.RSSetState(&self.rasterizer_state);
            }

            let mut last_tex: Option<egui::TextureId> = None;
            let mut last_scissor = None;
            for index in 0..self.draw_calls.len() {
                let call = self.draw_calls[index];
                if last_tex != Some(call.tex_id) {
                    if let Some((srv, sampler_key)) = self
                        .textures
                        .get(&call.tex_id)
                        .map(|t| (t.srv.clone(), t.sampler))
                    {
                        let sampler = self.get_or_create_sampler(sampler_key)?;
                        unsafe {
                            self.ctx.PSSetSamplers(0, Some(&[Some(sampler)]));
                            self.ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
                        }
                        last_tex = Some(call.tex_id);
                    } else {
                        continue;
                    }
                }
                if last_scissor != Some(call.scissor) {
                    unsafe { self.ctx.RSSetScissorRects(Some(&[call.scissor])) };
                    last_scissor = Some(call.scissor);
                }
                unsafe {
                    self.ctx
                        .DrawIndexed(call.index_count, call.start_index, call.base_vertex);
                }
            }
        }

        let hr = unsafe { self.swap_chain.Present(1, DXGI_PRESENT(0)) };
        if hr.is_err() {
            return Err(format!("DXGI Present failed: {hr}"));
        }

        for id in &textures_delta.free {
            self.textures.remove(id);
        }
        Ok(())
    }
}

enum UserEvent {
    RequestRepaint(egui::RequestRepaintInfo),
}

struct HostState {
    ctx: egui::Context,
    window: Option<Arc<Window>>,
    egui_winit: Option<egui_winit::State>,
    renderer: Option<D3D11Renderer>,
    app: StudioApp,
    repaint_at: Option<Instant>,
    last_title: String,
    init_error: Option<String>,
    log_fps: bool,
    log_frame_times: bool,
    pending_input_at: Option<Instant>,
    frame_count: u64,
    fps_window_start: Instant,
}

impl HostState {
    fn new(ctx: egui::Context) -> Self {
        let app = StudioApp::new_with_context(&ctx);
        Self {
            ctx,
            window: None,
            egui_winit: None,
            renderer: None,
            app,
            repaint_at: None,
            last_title: "Recto Studio".into(),
            init_error: None,
            log_fps: std::env::var_os("RECTO_LOG_FPS").is_some(),
            log_frame_times: std::env::var_os("RECTO_LOG_FRAME_TIMES").is_some(),
            pending_input_at: None,
            frame_count: 0,
            fps_window_start: Instant::now(),
        }
    }
}

impl ApplicationHandler<UserEvent> for HostState {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("Recto Studio")
            .with_visible(false)
            .with_inner_size(LogicalSize::new(1280.0_f64, 720.0))
            .with_min_inner_size(LogicalSize::new(960.0_f64, 600.0));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.init_error = Some(format!("Failed to create window: {err}"));
                event_loop.exit();
                return;
            }
        };

        let hwnd = match window.window_handle() {
            Ok(handle) => match handle.as_raw() {
                RawWindowHandle::Win32(win32) => HWND(win32.hwnd.get() as *mut c_void),
                other => {
                    self.init_error = Some(format!("Unsupported window handle: {other:?}"));
                    event_loop.exit();
                    return;
                }
            },
            Err(err) => {
                self.init_error = Some(format!("Missing window handle: {err}"));
                event_loop.exit();
                return;
            }
        };

        // The usable desktop can be smaller than the default window,
        // particularly at high DPI or with the taskbar along an edge.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            let area = info.rcWork;
            let outer = window.outer_size();
            let work_width = (area.right - area.left).max(1) as u32;
            let work_height = (area.bottom - area.top).max(1) as u32;
            if outer.width > work_width || outer.height > work_height {
                window.set_maximized(true);
            } else if let Ok(position) = window.outer_position() {
                let position = winit::dpi::PhysicalPosition::new(
                    position.x.clamp(area.left, area.right - outer.width as i32),
                    position
                        .y
                        .clamp(area.top, area.bottom - outer.height as i32),
                );
                window.set_outer_position(position);
            }
        }
        let size = window.inner_size();
        match D3D11Renderer::new(hwnd, size.width, size.height) {
            Ok(renderer) => {
                self.app.session.status_message = renderer.adapter_summary.clone();
                self.renderer = Some(renderer);
            }
            Err(err) => {
                self.init_error = Some(err);
                event_loop.exit();
                return;
            }
        }

        let egui_state = egui_winit::State::new(
            self.ctx.clone(),
            egui::ViewportId::ROOT,
            event_loop,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(8192),
        );
        self.egui_winit = Some(egui_state);
        window.set_visible(true);
        window.request_redraw();
        self.window = Some(window);
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::RequestRepaint(info) => {
                let pass = self.ctx.cumulative_pass_nr_for(info.viewport_id);
                if pass.saturating_sub(info.current_cumulative_pass_nr) <= 1 {
                    if let Some(deadline) = Instant::now().checked_add(info.delay) {
                        self.repaint_at =
                            Some(self.repaint_at.map_or(deadline, |old| old.min(deadline)));
                    }
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let (Some(window), Some(egui_state)) = (&self.window, &mut self.egui_winit) else {
            return;
        };

        if matches!(event, WindowEvent::CloseRequested) {
            if self.app.defer_close_for_save() {
                window.request_redraw();
            } else {
                event_loop.exit();
            }
            return;
        }

        if let WindowEvent::Resized(size) = event {
            if size.width > 0 && size.height > 0 {
                if let Some(renderer) = &mut self.renderer {
                    let _ = renderer.resize(size.width, size.height);
                }
            }
        }

        let response = egui_state.on_window_event(window, &event);
        if response.repaint && !matches!(event, WindowEvent::RedrawRequested) {
            if self.log_frame_times
                && matches!(
                    event,
                    WindowEvent::CursorMoved { .. }
                        | WindowEvent::MouseInput { .. }
                        | WindowEvent::MouseWheel { .. }
                        | WindowEvent::KeyboardInput { .. }
                )
            {
                self.pending_input_at.get_or_insert_with(Instant::now);
            }
            window.request_redraw();
        }

        if matches!(event, WindowEvent::RedrawRequested) {
            let t_frame = Instant::now();
            self.repaint_at = None;
            let raw_input = egui_state.take_egui_input(window);
            let mut full_output = self
                .ctx
                .run_ui(raw_input, |ui| self.app.render_ui_frame(ui));
            let after_ui = self.log_frame_times.then(Instant::now);
            let pass_count = full_output.platform_output.num_completed_passes;
            let discard_reasons = self
                .log_frame_times
                .then(|| std::mem::take(&mut full_output.platform_output.request_discard_reasons));
            egui_state.handle_platform_output(window, full_output.platform_output);

            if let Some(vp) = full_output.viewport_output.get(&egui::ViewportId::ROOT) {
                self.repaint_at = t_frame.checked_add(vp.repaint_delay);
                for cmd in &vp.commands {
                    match cmd {
                        egui::ViewportCommand::Title(title) if *title != self.last_title => {
                            window.set_title(title);
                            self.last_title = title.clone();
                        }
                        egui::ViewportCommand::Close => event_loop.exit(),
                        _ => {}
                    }
                }
            }

            let meshes =
                prepare_frame_meshes(&self.ctx, full_output.shapes, full_output.pixels_per_point);
            let before_submit = self.log_frame_times.then(Instant::now);
            if let Some(renderer) = &mut self.renderer {
                if let Err(err) = renderer.render(
                    full_output.pixels_per_point,
                    &full_output.textures_delta,
                    &meshes,
                ) {
                    if std::env::var_os("RECTO_LOG_GPU").is_some() {
                        eprintln!("[recto-gpu] {err}");
                    }
                    self.app.session.status_message = err;
                }
            }
            full_output.textures_delta.clear();
            if let (Some(after_ui), Some(before_submit)) = (after_ui, before_submit) {
                let end = Instant::now();
                let input_ms = self.pending_input_at.take().map_or_else(
                    || "-".to_owned(),
                    |input| format!("{:.2}", end.duration_since(input).as_secs_f64() * 1000.0),
                );
                eprintln!(
                    "[recto-frame] input_to_present_return_ms={input_ms} total_ms={:.2} ui_ms={:.2} prepare_ms={:.2} submit_present_ms={:.2}",
                    end.duration_since(t_frame).as_secs_f64() * 1000.0,
                    after_ui.duration_since(t_frame).as_secs_f64() * 1000.0,
                    before_submit.duration_since(after_ui).as_secs_f64() * 1000.0,
                    end.duration_since(before_submit).as_secs_f64() * 1000.0,
                );
                // Writing to a redirected log can stall the UI thread. Keep
                // diagnostic output outside the measured render and present.
                for (section, elapsed) in self.app.take_frame_timings() {
                    eprintln!(
                        "[recto-ui] {section} {:.2} ms",
                        elapsed.as_secs_f64() * 1000.0
                    );
                }
                if pass_count > 1 {
                    eprintln!("[recto-layout] passes={pass_count}");
                }
                for cause in discard_reasons.into_iter().flatten() {
                    eprintln!("[recto-layout] {}", cause.reason);
                }
            }

            if self.log_fps {
                self.frame_count += 1;
                let elapsed = self.fps_window_start.elapsed();
                if elapsed >= Duration::from_secs(1) {
                    let fps = self.frame_count as f64 / elapsed.as_secs_f64();
                    eprintln!(
                        "[recto-fps] {fps:.1} fps (last frame {:.2} ms)",
                        t_frame.elapsed().as_secs_f64() * 1000.0
                    );
                    self.frame_count = 0;
                    self.fps_window_start = Instant::now();
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let (Some(window), Some(deadline)) = (&self.window, self.repaint_at) {
            if deadline > Instant::now() {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
                return;
            }
            self.repaint_at = None;
            window.request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::Wait);
    }
}

pub fn run_studio() -> Result<(), String> {
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .map_err(|e| format!("EventLoop failed: {e}"))?;
    let proxy = event_loop.create_proxy();
    let ctx = egui::Context::default();
    ctx.set_request_repaint_callback(move |info| {
        let _ = proxy.send_event(UserEvent::RequestRepaint(info));
    });
    let mut state = HostState::new(ctx);
    event_loop
        .run_app(&mut state)
        .map_err(|e| format!("EventLoop error: {e}"))?;
    if let Some(err) = state.init_error {
        return Err(err);
    }
    Ok(())
}
