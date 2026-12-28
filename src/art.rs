use crate::remote::protocol::TrackId;
use eframe::{
    egui::*,
    wgpu::{self, util::DeviceExt},
};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, RenderState};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
};

type ResultImage = (TrackId, Option<Vec<u8>>);
enum Job {
    File(TrackId, PathBuf),
    Jpeg(TrackId, Vec<u8>),
}
pub struct Art {
    gpu: Option<Gpu>,
    cache: lru::LruCache<TrackId, Option<Cover>>,
    pending: HashSet<TrackId>,
    tx: mpsc::SyncSender<Job>,
    rx: mpsc::Receiver<ResultImage>,
}
enum Cover {
    Wgpu(wgpu::BindGroup),
    Egui(TextureHandle, TextureHandle),
}
struct Gpu {
    pipeline: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
    sampler: wgpu::Sampler,
}
struct Batch {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    bindings: Vec<wgpu::BindGroup>,
}
impl CallbackTrait for Batch {
    fn paint(
        &self,
        _: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _: &CallbackResources,
    ) {
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.buffer.slice(..));
        for (i, b) in self.bindings.iter().enumerate() {
            pass.set_bind_group(0, b, &[]);
            pass.draw(0..4, i as u32..i as u32 + 1);
        }
    }
}
fn decode_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    image::load_from_memory(bytes)
        .ok()?
        .resize_to_fill(256, 256, image::imageops::FilterType::Triangle)
        .into_rgba8()
        .into_raw()
        .into()
}
impl Gpu {
    fn new(state: &RenderState) -> Self {
        let pipeline = Self::build_pipeline(state);
        let format = state.target_format;
        let sampler = state.device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            format,
            sampler,
        }
    }
}
impl Art {
    pub fn new(state: Option<&RenderState>, ctx: &Context) -> Self {
        let (tx, jobs) = mpsc::sync_channel::<Job>(64);
        let jobs = Arc::new(Mutex::new(jobs));
        let (results, rx) = mpsc::channel();
        for _ in 0..2 {
            let jobs = jobs.clone();
            let results = results.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                loop {
                    let Ok(job) = jobs.lock().unwrap().recv() else {
                        break;
                    };
                    let (id, pixels) = match job {
                        Job::File(id, path) => (id, crate::library::cover(&path)),
                        Job::Jpeg(id, bytes) => (id, decode_jpeg(&bytes)),
                    };
                    if results.send((id, pixels)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self {
            gpu: state.map(Gpu::new),
            cache: lru::LruCache::new(
                std::num::NonZeroUsize::new(if cfg!(target_os = "android") || state.is_none() {
                    128
                } else {
                    512
                })
                .unwrap(),
            ),
            pending: Default::default(),
            tx,
            rx,
        }
    }
}
impl Gpu {
    fn build_pipeline(state: &RenderState) -> wgpu::RenderPipeline {
        let device = &state.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cover"),
            source: wgpu::ShaderSource::Wgsl(include_str!("cover.wgsl").into()),
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Circular cover"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 24,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0=>Float32x4,1=>Float32x2],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: state.target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    }
}
impl Art {
    pub fn clear(&mut self) {
        self.cache.clear();
        self.pending.clear();
    }
    pub fn knows(&self, id: TrackId) -> bool {
        self.cache.contains(&id) || self.pending.contains(&id)
    }
    pub fn mark_pending(&mut self, id: TrackId) {
        self.pending.insert(id);
    }
    pub fn enqueue_jpeg(&mut self, id: TrackId, bytes: Vec<u8>) {
        // Remote-requested ids are already marked pending by the request
        // path; pending must not block the reply. A completed entry is
        // replaced rather than suppressing the update: the follower
        // re-checks art on every connect, and that fresh result (present
        // or absent) must win over whatever was cached before.
        self.cache.pop(&id);
        if self.tx.try_send(Job::Jpeg(id, bytes)).is_ok() {
            self.pending.insert(id);
        }
    }
}
impl Gpu {
    fn upload(&self, state: &RenderState, rgba: &[u8]) -> wgpu::BindGroup {
        let texture = state.device.create_texture_with_data(
            &state.queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 256,
                    height: 256,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            rgba,
        );
        state.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &texture.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }
}
impl Art {
    pub fn draw(
        &mut self,
        state: Option<&RenderState>,
        painter: &Painter,
        rect: Rect,
        mut covers: Vec<(TrackId, Option<PathBuf>, Pos2, f32, f32, f32)>,
    ) {
        // Surface format can change across suspend/resume (notably Android);
        // the pipeline and cached textures are format-specific.
        if self.gpu.as_ref().map(|g| g.format) != state.map(|s| s.target_format) {
            self.gpu = state.map(Gpu::new);
            self.cache.clear();
        }
        while let Ok((id, data)) = self.rx.try_recv() {
            self.pending.remove(&id);
            let bind = data.map(|mut pixels| {
                if let (Some(gpu), Some(state)) = (&self.gpu, state) {
                    return Cover::Wgpu(gpu.upload(state, &pixels));
                }
                let texture = |p: &[u8]| {
                    painter.ctx().load_texture(
                        "cover",
                        ColorImage::from_rgba_unmultiplied([256, 256], p),
                        Default::default(),
                    )
                };
                let color = texture(&pixels);
                for px in pixels.as_chunks_mut::<4>().0 {
                    let gray =
                        ((54 * u16::from(px[0]) + 183 * u16::from(px[1]) + 19 * u16::from(px[2]))
                            >> 8) as u8;
                    px[..3].fill(gray);
                }
                Cover::Egui(color, texture(&pixels))
            });
            self.cache.put(id, bind);
        }
        covers.sort_by(|a, b| {
            a.2.distance_sq(rect.center())
                .total_cmp(&b.2.distance_sq(rect.center()))
        });
        let mut bindings = Vec::new();
        let mut bytes = Vec::new();
        for (id, path, p, radius, sat, opacity) in covers {
            if let Some(entry) = self.cache.get(&id) {
                if let Some(Cover::Egui(color, gray)) = entry {
                    let rect = Rect::from_center_size(p, Vec2::splat(radius * 2.));
                    let paint = |texture: &TextureHandle, alpha: f32| {
                        if alpha > 0. {
                            painter.add(
                                epaint::RectShape::filled(
                                    rect,
                                    255,
                                    Color32::WHITE.gamma_multiply(alpha),
                                )
                                .with_texture(
                                    texture.id(),
                                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                                ),
                            );
                        }
                    };
                    let top = opacity * sat;
                    if top < 1. {
                        paint(gray, (opacity - top) / (1. - top));
                    }
                    paint(color, top);
                } else if let Some(Cover::Wgpu(b)) = entry {
                    let xy = (p - rect.center()) * 2. / rect.size();
                    let r = Vec2::splat(radius) * 2. / rect.size();
                    for v in [xy.x, xy.y, r.x, r.y, sat, opacity] {
                        bytes.extend_from_slice(&v.to_ne_bytes());
                    }
                    bindings.push(b.clone());
                }
            } else if !self.pending.contains(&id)
                && let Some(path) = path
                && self.tx.try_send(Job::File(id, path)).is_ok()
            {
                self.pending.insert(id);
            }
        }
        if bindings.is_empty() {
            return;
        }
        let (Some(state), Some(gpu)) = (state, &self.gpu) else {
            return;
        };
        let buffer = state
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: &bytes,
                usage: wgpu::BufferUsages::VERTEX,
            });
        painter.add(Callback::new_paint_callback(
            rect,
            Batch {
                pipeline: gpu.pipeline.clone(),
                buffer,
                bindings,
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_without_wgpu_use_color_and_grayscale_textures() {
        let ctx = Context::default();
        let mut art = Art::new(None, &ctx);
        let id = TrackId([1; 16]);
        let (tx, rx) = mpsc::channel();
        art.rx = rx;
        tx.send((id, Some(vec![255; 256 * 256 * 4]))).unwrap();
        let painter = ctx.layer_painter(LayerId::background());
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(80.));
        art.draw(
            None,
            &painter,
            rect,
            vec![(id, None, rect.center(), 20., 0.5, 1.)],
        );
        assert!(matches!(art.cache.peek(&id), Some(Some(Cover::Egui(_, _)))));
    }
}
