//! Vanilla `TheEndPortalRenderer`: end portal and end gateway blocks, drawn
//! as faces of `RenderType.endPortal` (`end_portal.frag`), whose stars are
//! projected from the screen rather than mapped onto the faces.
// TODO: the gateway's beam while it spawns or cools down.

use std::path::Path;

use crate::assets::{AssetIndex, resolve_asset_path};
use crate::position::BlockPos;
use crate::renderer::camera::CameraUniform;
use crate::renderer::{rhi, shader, util};
use crate::world::end_portals::{MAX_FACES, PortalFace, PortalKind};

/// A face, whose corners `end_portal.vert` knows.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct FaceInstance {
    /// The block's corner, from the camera's anchor.
    origin: [f32; 3],
    /// The side, as a `Direction`'s index, and 8 for a gateway's.
    side: u32,
}

pub struct EndPortalPipeline {
    pipeline: rhi::backend::RenderPipeline,
    pipeline_layout: rhi::backend::PipelineLayout,
    camera_layout: rhi::backend::BindGroupLayout,
    texture_layout: rhi::backend::BindGroupLayout,
    camera_sets: Vec<rhi::backend::BindGroup>,
    camera_buffers: Vec<rhi::backend::Buffer>,
    instance_buffers: Vec<rhi::backend::Buffer>,
    sampler: rhi::backend::Sampler,
    textures: [rhi::backend::Texture; 2],
    texture_sets: [rhi::backend::BindGroup; 2],
    faces: Vec<PortalFace>,
    /// Vanilla `GameTime`.
    game_time: f32,
}

impl EndPortalPipeline {
    pub fn new(
        device: &rhi::backend::Device,
        targets: rhi::backend::PipelineTargets,
        jar_assets_dir: &Path,
        asset_index: &Option<AssetIndex>,
    ) -> Self {
        let camera_layout = rhi::backend::create_bind_group_layout(device, util::VERTEX_UNIFORM);
        let texture_layout = rhi::backend::create_bind_group_layout(device, util::FRAGMENT_TEXTURE);
        let pipeline_layout = rhi::backend::create_pipeline_layout(
            device,
            &[camera_layout, texture_layout, texture_layout],
            Some(rhi::PushConstants {
                visibility: rhi::ShaderStages::FRAGMENT,
                size: 4,
            }),
        );
        let pipeline = create_pipeline(device, targets, pipeline_layout);
        let (camera_sets, camera_buffers) = util::create_uniform_sets(
            device,
            camera_layout,
            size_of::<CameraUniform>() as u64,
            "end_portal_cam",
        );
        let instance_buffers = util::create_per_frame_host_buffers(
            device,
            (MAX_FACES * size_of::<FaceInstance>()) as u64,
            rhi::BufferUsages::VERTEX,
            "end_portal_faces",
        );
        // `TheEndPortalRenderer.END_SKY_LOCATION` and `END_PORTAL_LOCATION`,
        // tiled across the screen.
        let sampler = rhi::backend::create_sampler(device, &rhi::SamplerDesc::NEAREST_REPEAT);
        // 26.1 moved the portal's texture into `entity/end_portal/`.
        let portal = [
            "minecraft/textures/entity/end_portal/end_portal.png",
            "minecraft/textures/entity/end_portal.png",
        ]
        .into_iter()
        .find(|key| resolve_asset_path(jar_assets_dir, asset_index, key).exists())
        .unwrap_or("minecraft/textures/entity/end_portal.png");
        let textures = ["minecraft/textures/environment/end_sky.png", portal]
            .map(|key| util::load_asset_texture(device, jar_assets_dir, asset_index, key));
        let texture_sets = [0, 1].map(|i| {
            util::create_texture_group(device, texture_layout, textures[i].handle(), sampler)
        });
        Self {
            pipeline,
            pipeline_layout,
            camera_layout,
            texture_layout,
            camera_sets,
            camera_buffers,
            instance_buffers,
            sampler,
            textures,
            texture_sets,
            faces: Vec::new(),
            game_time: 0.0,
        }
    }

    pub fn recreate_pipeline(
        &mut self,
        device: &rhi::backend::Device,
        targets: rhi::backend::PipelineTargets,
    ) {
        self.pipeline.destroy(device);
        self.pipeline = create_pipeline(device, targets, self.pipeline_layout);
    }

    pub fn update_camera(&mut self, frame: usize, uniform: &CameraUniform) {
        self.camera_buffers[frame].write(bytemuck::bytes_of(uniform));
    }

    /// This frame's portal faces, and the game clock (`gameTime % 24000`
    /// plus the partial tick) their stars scroll by.
    pub fn set_faces(&mut self, faces: Vec<PortalFace>, clock_ticks: f32) {
        self.faces = faces;
        self.game_time = clock_ticks / 24000.0;
    }

    pub fn draw(
        &mut self,
        pass: &mut rhi::backend::RenderPassEncoder,
        frame: usize,
        anchor: glam::DVec3,
    ) {
        if self.faces.is_empty() {
            return;
        }
        let instances: Vec<FaceInstance> = self
            .faces
            .iter()
            .take(MAX_FACES)
            .map(|face| {
                let BlockPos { x, y, z } = face.pos;
                let corner = glam::DVec3::new(f64::from(x), f64::from(y), f64::from(z));
                FaceInstance {
                    origin: (corner - anchor).as_vec3().to_array(),
                    side: u32::from(face.side) | u32::from(face.kind == PortalKind::Gateway) << 3,
                }
            })
            .collect();
        self.instance_buffers[frame].write(bytemuck::cast_slice(&instances));
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, self.camera_sets[frame]);
        pass.set_bind_group(1, self.texture_sets[0]);
        pass.set_bind_group(2, self.texture_sets[1]);
        pass.set_push_constants(
            rhi::ShaderStages::FRAGMENT,
            0,
            bytemuck::bytes_of(&self.game_time),
        );
        pass.set_vertex_buffer(0, self.instance_buffers[frame].handle());
        pass.draw(6, instances.len() as u32, 0, 0);
    }

    pub fn destroy(&mut self, device: &rhi::backend::Device) {
        util::destroy_buffers(device, &mut self.instance_buffers);
        util::destroy_buffers(device, &mut self.camera_buffers);
        util::destroy_bind_groups(device, self.camera_sets.drain(..));
        util::destroy_bind_groups(device, self.texture_sets);
        for texture in &mut self.textures {
            std::mem::take(texture).destroy(device);
        }
        self.sampler.destroy(device);
        self.pipeline.destroy(device);
        self.pipeline_layout.destroy(device);
        self.camera_layout.destroy(device);
        self.texture_layout.destroy(device);
    }
}

fn create_pipeline(
    device: &rhi::backend::Device,
    targets: rhi::backend::PipelineTargets,
    layout: rhi::backend::PipelineLayout,
) -> rhi::backend::RenderPipeline {
    rhi::backend::create_render_pipeline(
        device,
        targets,
        layout,
        &rhi::RenderPipelineDesc {
            depth: Some(rhi::DepthState::WRITE),
            ..rhi::RenderPipelineDesc::new(
                "end portal",
                shader::include_shader!("end_portal.vert"),
                shader::include_shader!("end_portal.frag"),
                &[rhi::VertexBufferLayout {
                    stride: size_of::<FaceInstance>() as u32,
                    step_mode: rhi::VertexStepMode::Instance,
                    attributes: &rhi::packed_attributes(
                        0,
                        [rhi::VertexFormat::Float32x3, rhi::VertexFormat::Uint32],
                    ),
                }],
            )
        },
    )
}
