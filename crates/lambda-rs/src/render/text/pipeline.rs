//! Shared shaders and attachment-compatible pipelines for text quads.

use super::prepare::Instance;
use crate::render::{
  bind::{
    BindGroup,
    BindGroupBuilder,
    BindGroupLayout,
    BindGroupLayoutBuilder,
  },
  gpu::Gpu,
  pipeline::{
    BlendMode,
    CompareFunction,
    CullingMode,
    RenderPipeline,
    RenderPipelineBuilder,
    StencilFaceState,
    StencilOperation,
    StencilState,
  },
  render_pass::RenderPass,
  shader::{
    Shader,
    ShaderBuilder,
    ShaderKind,
    VirtualShader,
  },
  texture::{
    DepthFormat,
    Sampler,
    SamplerBuilder,
    Texture,
    TextureFormat,
  },
  vertex::{
    ColorFormat,
    VertexAttribute,
    VertexElement,
  },
};

/// Formats and sampling state shared by compatible color passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Target {
  /// Actual format of the color attachment.
  color: TextureFormat,
  /// Format of the attached depth view, if present.
  depth: Option<DepthFormat>,
  /// Whether the pass also uses the stencil plane.
  stencil: bool,
  /// Samples per pixel, including one for an unresolved target.
  samples: u32,
}

impl Target {
  /// Validates the active attachments before creating a pipeline.
  ///
  /// # Arguments
  /// - `pass` - Color pass describing the active planes and sample count.
  /// - `color` - Destination color format.
  /// - `depth` - Actual attached format, absent for a color-only pass.
  ///
  /// # Returns
  /// A cache key independent of the pass label and load operations.
  ///
  /// # Errors
  /// Reports absent color, missing depth or an incompatible stencil plane.
  pub(super) fn new(
    pass: &RenderPass,
    color: TextureFormat,
    depth: Option<DepthFormat>,
  ) -> Result<Self, String> {
    let stencil = pass.stencil_operations().is_some();
    if !pass.uses_color() {
      return Err("text requires a color attachment".into());
    }
    if pass.depth_operations().is_some() && depth.is_none() {
      return Err("missing depth attachment for text pass".into());
    }
    if stencil && depth != Some(DepthFormat::Depth24PlusStencil8) {
      return Err("text pass requires a stencil-capable attachment".into());
    }

    return Ok(Self {
      color,
      depth,
      stencil,
      samples: pass.sample_count(),
    });
  }
}

/// Per-device shader binaries, atlas layout and filtering state.
pub(super) struct Pipelines {
  /// Vertex shader expanding one instance to two triangles.
  vertex: Shader,
  /// Fragment shader for both coverage and signed distances.
  fragment: Shader,
  /// One texture and one sampler, shared by every page.
  layout: BindGroupLayout,
  /// Linearly sample neighboring texels and clamp at the page edge.
  sampler: Sampler,
  /// One entry per distinct attachment configuration used by this device.
  entries: Vec<(Target, RenderPipeline)>,
}

impl Pipelines {
  /// Compiles the embedded shaders and creates the common page layout.
  ///
  /// # Arguments
  /// - `graphics` - Device that will execute text commands.
  ///
  /// # Returns
  /// Shared state with no allocated pipelines or atlas pages.
  ///
  /// # Errors
  /// Reports insufficient vertex or binding limits and shader errors.
  pub(super) fn new(graphics: &Gpu) -> Result<Self, String> {
    if graphics.limit_max_bind_groups() < 1
      || graphics.limit_max_vertex_buffers() < 1
      || graphics.limit_max_vertex_attributes() < 5
    {
      return Err("text needs one group and five instance attributes".into());
    }
    let mut compiler = ShaderBuilder::new();
    let vertex = compiler.try_build(VirtualShader::Source {
      source: include_str!("../../../assets/shaders/text.vert").into(),
      kind: ShaderKind::Vertex,
      name: "text.vert".into(),
      entry_point: "main".into(),
    })?;
    let fragment = compiler.try_build(VirtualShader::Source {
      source: include_str!("../../../assets/shaders/text.frag").into(),
      kind: ShaderKind::Fragment,
      name: "text.frag".into(),
      entry_point: "main".into(),
    })?;

    let layout = BindGroupLayoutBuilder::new()
      .with_sampled_texture(0)
      .with_sampler(1)
      .build(graphics);
    let sampler = SamplerBuilder::new().linear_clamp().build(graphics);
    return Ok(Self {
      vertex,
      fragment,
      layout,
      sampler,
      entries: Vec::new(),
    });
  }

  /// Allocates an empty atlas page and its permanent binding.
  ///
  /// # Arguments
  /// - `graphics` - Device that owns the common layout.
  ///
  /// # Returns
  /// A writable page and its matching texture and sampler group.
  ///
  /// # Errors
  /// Reports an unsupported page dimension or failed texture allocation.
  pub(super) fn page(
    &self,
    graphics: &Gpu,
  ) -> Result<(Texture, BindGroup), String> {
    let page = Texture::text_atlas_page(graphics)?;
    let binding = BindGroupBuilder::new()
      .with_layout(&self.layout)
      .with_texture(0, &page)
      .with_sampler(1, &self.sampler)
      .build(graphics);
    return Ok((page, binding));
  }

  /// Reuses or creates a pipeline without retaining the instance buffer.
  ///
  /// # Arguments
  /// - `graphics` - Device owning the page bindings.
  /// - `pass` - Pass used to construct `target`.
  /// - `target` - Validated attachment formats and sample count.
  ///
  /// # Returns
  /// Stable index into the device's append-only pipeline cache.
  pub(super) fn ensure(
    &mut self,
    graphics: &Gpu,
    pass: &RenderPass,
    target: Target,
  ) -> usize {
    if let Some(index) = self.entries.iter().position(|entry| entry.0 == target)
    {
      return index;
    }
    let attributes = (0..5)
      .map(|location| VertexAttribute {
        location,
        offset: location * 12,
        element: VertexElement {
          format: ColorFormat::Rgb32Sfloat,
          offset: 0,
        },
      })
      .collect();
    let mut builder = RenderPipelineBuilder::new()
      .with_label("Lambda text")
      .with_streamed_instances(
        std::mem::size_of::<Instance>() as u64,
        attributes,
      )
      .with_layouts(&[&self.layout])
      .with_culling(CullingMode::None)
      .with_blend(BlendMode::PremultipliedAlpha)
      .with_multi_sample(target.samples);

    if let Some(depth) = target.depth {
      builder = builder
        .with_depth_format(depth)
        .with_depth_compare(CompareFunction::Always)
        .with_depth_write(false);
    }
    if target.stencil {
      let face = StencilFaceState {
        compare: CompareFunction::Always,
        fail_op: StencilOperation::Keep,
        depth_fail_op: StencilOperation::Keep,
        pass_op: StencilOperation::Keep,
      };
      builder = builder.with_stencil(StencilState {
        front: face,
        back: face,
        read_mask: 0,
        write_mask: 0,
      });
    }

    let pipeline = builder.build(
      graphics,
      target.color,
      target.depth.unwrap_or(DepthFormat::Depth32Float),
      pass,
      &self.vertex,
      Some(&self.fragment),
    );
    let index = self.entries.len();
    self.entries.push((target, pipeline));
    return index;
  }

  /// Looks up a pipeline prepared for a command.
  ///
  /// # Arguments
  /// - `index` - Device-local index returned by `ensure`.
  ///
  /// # Returns
  /// A pipeline, or `None` if this device has no such entry.
  pub(super) fn get(&self, index: usize) -> Option<&RenderPipeline> {
    return self.entries.get(index).map(|entry| &entry.1);
  }
}

#[cfg(all(test, lambda_text_fixtures))]
mod tests;
