//! Pipeline and shader module wrappers/builders for the platform layer.

use std::ops::Range;

use wgpu;

pub use crate::wgpu::vertex::VertexStepMode;
use crate::wgpu::{
  bind,
  gpu::Gpu,
  texture::{
    DepthFormat,
    TextureFormat,
  },
  vertex::ColorFormat,
};

/// Shader stage flags for visibility.
#[derive(Clone, Copy, Debug)]
///
/// This wrapper avoids exposing `wgpu` directly to higher layers while still
/// allowing flexible combinations when needed.
pub struct PipelineStage(wgpu::ShaderStages);

impl PipelineStage {
  /// Vertex stage only.
  pub const VERTEX: PipelineStage = PipelineStage(wgpu::ShaderStages::VERTEX);
  /// Fragment stage only.
  pub const FRAGMENT: PipelineStage =
    PipelineStage(wgpu::ShaderStages::FRAGMENT);
  /// Compute stage only.
  pub const COMPUTE: PipelineStage = PipelineStage(wgpu::ShaderStages::COMPUTE);

  /// Internal mapping to the underlying graphics API.
  pub fn to_wgpu(self) -> wgpu::ShaderStages {
    return self.0;
  }
}

impl std::ops::BitOr for PipelineStage {
  type Output = PipelineStage;

  fn bitor(self, rhs: PipelineStage) -> PipelineStage {
    return PipelineStage(self.0 | rhs.0);
  }
}

impl std::ops::BitOrAssign for PipelineStage {
  fn bitor_assign(&mut self, rhs: PipelineStage) {
    self.0 |= rhs.0;
  }
}

/// Immediate data declaration for a byte range.
#[derive(Clone, Debug)]
pub struct ImmediateDataRange {
  pub range: Range<u32>,
}

/// Face culling mode for graphics pipelines.
#[derive(Clone, Copy, Debug)]
pub enum CullingMode {
  None,
  Front,
  Back,
}

impl CullingMode {
  fn to_wgpu(self) -> Option<wgpu::Face> {
    return match self {
      CullingMode::None => None,
      CullingMode::Front => Some(wgpu::Face::Front),
      CullingMode::Back => Some(wgpu::Face::Back),
    };
  }
}

/// Blend mode for the (single) color target.
///
/// Notes
/// - Most pipelines are opaque and should use `BlendMode::None` for best
///   performance, especially on tile-based GPUs.
/// - This is currently a single blend state for a single color attachment.
///   Per-attachment blending for MRT is future work.
#[derive(Clone, Copy, Debug)]
pub enum BlendMode {
  /// No blending; replace destination (default).
  None,
  /// Standard alpha blending (`src_alpha`, `one_minus_src_alpha`).
  AlphaBlending,
  /// Premultiplied alpha blending.
  PremultipliedAlpha,
  /// Additive blending (`one`, `one`).
  Additive,
  /// Custom blend state.
  Custom(wgpu::BlendState),
}

impl BlendMode {
  fn to_wgpu(self) -> Option<wgpu::BlendState> {
    return match self {
      BlendMode::None => None,
      BlendMode::AlphaBlending => Some(wgpu::BlendState::ALPHA_BLENDING),
      BlendMode::PremultipliedAlpha => {
        Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING)
      }
      BlendMode::Additive => Some(wgpu::BlendState {
        color: wgpu::BlendComponent {
          src_factor: wgpu::BlendFactor::One,
          dst_factor: wgpu::BlendFactor::One,
          operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
          src_factor: wgpu::BlendFactor::One,
          dst_factor: wgpu::BlendFactor::One,
          operation: wgpu::BlendOperation::Add,
        },
      }),
      BlendMode::Custom(state) => Some(state),
    };
  }
}

/// Description of a single vertex attribute used by a pipeline.
#[derive(Clone, Copy, Debug)]
pub struct VertexAttributeDesc {
  pub shader_location: u32,
  pub offset: u64,
  pub format: ColorFormat,
}

/// Description of a single vertex buffer layout used by a pipeline.
#[derive(Clone, Debug)]
struct VertexBufferLayoutDesc {
  array_stride: u64,
  step_mode: VertexStepMode,
  attributes: Vec<VertexAttributeDesc>,
}

/// Compare function used for depth and stencil tests.
#[derive(Clone, Copy, Debug)]
pub enum CompareFunction {
  Never,
  Less,
  LessEqual,
  Greater,
  GreaterEqual,
  Equal,
  NotEqual,
  Always,
}

impl CompareFunction {
  fn to_wgpu(self) -> wgpu::CompareFunction {
    match self {
      CompareFunction::Never => wgpu::CompareFunction::Never,
      CompareFunction::Less => wgpu::CompareFunction::Less,
      CompareFunction::LessEqual => wgpu::CompareFunction::LessEqual,
      CompareFunction::Greater => wgpu::CompareFunction::Greater,
      CompareFunction::GreaterEqual => wgpu::CompareFunction::GreaterEqual,
      CompareFunction::Equal => wgpu::CompareFunction::Equal,
      CompareFunction::NotEqual => wgpu::CompareFunction::NotEqual,
      CompareFunction::Always => wgpu::CompareFunction::Always,
    }
  }
}

/// Stencil operation applied when the stencil test or depth test passes/fails.
#[derive(Clone, Copy, Debug)]
pub enum StencilOperation {
  Keep,
  Zero,
  Replace,
  Invert,
  IncrementClamp,
  DecrementClamp,
  IncrementWrap,
  DecrementWrap,
}

impl StencilOperation {
  fn to_wgpu(self) -> wgpu::StencilOperation {
    match self {
      StencilOperation::Keep => wgpu::StencilOperation::Keep,
      StencilOperation::Zero => wgpu::StencilOperation::Zero,
      StencilOperation::Replace => wgpu::StencilOperation::Replace,
      StencilOperation::Invert => wgpu::StencilOperation::Invert,
      StencilOperation::IncrementClamp => {
        wgpu::StencilOperation::IncrementClamp
      }
      StencilOperation::DecrementClamp => {
        wgpu::StencilOperation::DecrementClamp
      }
      StencilOperation::IncrementWrap => wgpu::StencilOperation::IncrementWrap,
      StencilOperation::DecrementWrap => wgpu::StencilOperation::DecrementWrap,
    }
  }
}

/// Per-face stencil state.
#[derive(Clone, Copy, Debug)]
pub struct StencilFaceState {
  pub compare: CompareFunction,
  pub fail_op: StencilOperation,
  pub depth_fail_op: StencilOperation,
  pub pass_op: StencilOperation,
}

impl StencilFaceState {
  fn to_wgpu(self) -> wgpu::StencilFaceState {
    wgpu::StencilFaceState {
      compare: self.compare.to_wgpu(),
      fail_op: self.fail_op.to_wgpu(),
      depth_fail_op: self.depth_fail_op.to_wgpu(),
      pass_op: self.pass_op.to_wgpu(),
    }
  }
}

/// Full stencil state (front/back + masks).
#[derive(Clone, Copy, Debug)]
pub struct StencilState {
  pub front: StencilFaceState,
  pub back: StencilFaceState,
  pub read_mask: u32,
  pub write_mask: u32,
}

/// Wrapper around `wgpu::ShaderModule` that preserves a label.
#[derive(Debug)]
pub struct ShaderModule {
  raw: wgpu::ShaderModule,
  label: Option<String>,
}

impl ShaderModule {
  /// Create a shader module from SPIR-V words.
  pub fn from_spirv(gpu: &Gpu, words: &[u32], label: Option<&str>) -> Self {
    let raw = gpu
      .device()
      .create_shader_module(wgpu::ShaderModuleDescriptor {
        label,
        source: wgpu::ShaderSource::SpirV(std::borrow::Cow::Borrowed(words)),
      });
    return Self {
      raw,
      label: label.map(|s| s.to_string()),
    };
  }

  /// Borrow the raw shader module.
  pub fn raw(&self) -> &wgpu::ShaderModule {
    &self.raw
  }

  /// Optional debug label used during creation.
  pub fn label(&self) -> Option<&str> {
    return self.label.as_deref();
  }
}

/// Wrapper around `wgpu::PipelineLayout`.
#[derive(Debug)]
pub struct PipelineLayout {
  /// Native layout shared with every pipeline built from it.
  raw: wgpu::PipelineLayout,
  /// Size of the contiguous immediate data region in bytes.
  immediate_size: u32,
  /// Optional diagnostic label.
  label: Option<String>,
}

impl PipelineLayout {
  /// Borrow the raw pipeline layout.
  pub fn raw(&self) -> &wgpu::PipelineLayout {
    return &self.raw;
  }

  /// Optional debug label used during creation.
  pub fn label(&self) -> Option<&str> {
    return self.label.as_deref();
  }
}

/// Builder for creating a `PipelineLayout`.
pub struct PipelineLayoutBuilder<'a> {
  label: Option<String>,
  layouts: Vec<&'a bind::BindGroupLayout>,
  immediate_data_ranges: Vec<ImmediateDataRange>,
}

impl<'a> Default for PipelineLayoutBuilder<'a> {
  fn default() -> Self {
    return Self::new();
  }
}

/// Align a `u32` value up to the provided power-of-two alignment.
fn align_up_u32(value: u32, alignment: u32) -> u32 {
  if alignment == 0 {
    return value;
  }
  let remainder = value % alignment;
  if remainder == 0 {
    return value;
  }
  return value + (alignment - remainder);
}

/// Validate immediate ranges and calculate the minimum allocation size.
///
/// wgpu uses a single byte region of size `immediate_size`, addressed by
/// `set_immediates(offset, data)`. This function enforces that the provided
/// ranges:
/// - Start at byte offset 0 (as a union)
/// - Cover a contiguous span with no gaps (as a union)
/// - Are aligned to `wgpu::IMMEDIATE_DATA_ALIGNMENT`
fn validate_and_calculate_immediate_size(
  immediate_data_ranges: &[ImmediateDataRange],
) -> Result<u32, String> {
  if immediate_data_ranges.is_empty() {
    return Ok(0);
  }

  let alignment = wgpu::IMMEDIATE_DATA_ALIGNMENT;

  let mut sorted_ranges: Vec<Range<u32>> = immediate_data_ranges
    .iter()
    .map(|r| r.range.clone())
    .collect();
  sorted_ranges.sort_by_key(|range| (range.start, range.end));

  for range in &sorted_ranges {
    if range.start > range.end {
      return Err(format!(
        "Immediate data range start {} exceeds end {}.",
        range.start, range.end
      ));
    }
    if range.start == range.end {
      return Err(format!(
        "Immediate data range {}..{} is empty.",
        range.start, range.end
      ));
    }
    if range.start % alignment != 0 {
      return Err(format!(
        "Immediate data range start {} is not aligned to {} bytes.",
        range.start, alignment
      ));
    }
    if range.end % alignment != 0 {
      return Err(format!(
        "Immediate data range end {} is not aligned to {} bytes.",
        range.end, alignment
      ));
    }
  }

  let mut current_end = 0;
  for range in &sorted_ranges {
    if range.start > current_end {
      return Err(format!(
        "Immediate data ranges must be contiguous starting at 0; found gap \
{}..{}.",
        current_end, range.start
      ));
    }
    current_end = current_end.max(range.end);
  }

  if current_end % alignment != 0 {
    return Err(format!(
      "Immediate data size {} is not aligned to {} bytes.",
      current_end, alignment
    ));
  }

  return Ok(current_end);
}

impl<'a> PipelineLayoutBuilder<'a> {
  /// New builder with no layouts or immediate data.
  pub fn new() -> Self {
    return Self {
      label: None,
      layouts: Vec::new(),
      immediate_data_ranges: Vec::new(),
    };
  }

  /// Attach a label.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    return self;
  }

  /// Provide bind group layouts.
  pub fn with_layouts(mut self, layouts: &'a [&bind::BindGroupLayout]) -> Self {
    self.layouts = layouts.to_vec();
    return self;
  }

  /// Provide immediate data byte ranges.
  pub fn with_immediate_data_ranges(
    mut self,
    ranges: Vec<ImmediateDataRange>,
  ) -> Self {
    self.immediate_data_ranges = ranges;
    return self;
  }

  /// Build the layout.
  ///
  /// # Arguments
  /// - `gpu` - Device that owns the bind group layouts.
  ///
  /// # Returns
  /// A layout with a single aligned immediate data region.
  ///
  /// # Panics
  /// Debug builds reject gaps or misaligned ranges. Device validation can
  /// reject layouts that exceed the requested limits.
  pub fn build(self, gpu: &Gpu) -> PipelineLayout {
    let layouts_raw: Vec<Option<&wgpu::BindGroupLayout>> = self
      .layouts
      .iter()
      .map(|layout| Some(layout.raw()))
      .collect();

    // wgpu allocates a single immediate byte region sized by
    // `PipelineLayoutDescriptor::immediate_size`. If callers provide multiple
    // ranges, they are treated as sub-ranges of the same contiguous allocation.
    //
    // Validate that the union of ranges starts at 0 and has no gaps so that the
    // required allocation size is well-defined.
    let (immediate_size, fallback_used) =
      match validate_and_calculate_immediate_size(&self.immediate_data_ranges) {
        Ok(size) => (size, false),
        Err(message) => {
          logging::error!(
            "Invalid immediate data ranges for pipeline layout: {}",
            message
          );
          debug_assert!(false, "{}", message);

          let max_end = self
            .immediate_data_ranges
            .iter()
            .map(|r| r.range.end)
            .max()
            .unwrap_or(0);
          (align_up_u32(max_end, wgpu::IMMEDIATE_DATA_ALIGNMENT), true)
        }
      };

    let raw =
      gpu
        .device()
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
          label: self.label.as_deref(),
          bind_group_layouts: layouts_raw.as_slice(),
          immediate_size,
        });
    if fallback_used {
      logging::warn!(
        "Pipeline layout immediate size computed using fallback; consider \
declaring immediate ranges as a single contiguous span starting at 0."
      );
    }
    return PipelineLayout {
      raw,
      immediate_size,
      label: self.label,
    };
  }
}

#[cfg(test)]
mod immediate_size_tests {
  use super::{
    validate_and_calculate_immediate_size,
    ImmediateDataRange,
  };

  #[test]
  fn immediate_size_empty_ok() {
    let size = validate_and_calculate_immediate_size(&[]).unwrap();
    assert_eq!(size, 0);
  }

  #[test]
  fn immediate_size_overlapping_ranges_ok() {
    let ranges = vec![
      ImmediateDataRange { range: 0..64 },
      ImmediateDataRange { range: 0..32 },
    ];
    let size = validate_and_calculate_immediate_size(&ranges).unwrap();
    assert_eq!(size, 64);
  }

  #[test]
  fn immediate_size_contiguous_ranges_ok() {
    let ranges = vec![
      ImmediateDataRange { range: 0..16 },
      ImmediateDataRange { range: 16..32 },
    ];
    let size = validate_and_calculate_immediate_size(&ranges).unwrap();
    assert_eq!(size, 32);
  }

  #[test]
  fn immediate_size_gap_is_error() {
    let ranges = vec![
      ImmediateDataRange { range: 0..16 },
      ImmediateDataRange { range: 32..48 },
    ];
    let err = validate_and_calculate_immediate_size(&ranges).unwrap_err();
    assert!(err.contains("gap"));
  }

  #[test]
  fn immediate_size_non_zero_start_is_error() {
    let ranges = vec![ImmediateDataRange { range: 16..32 }];
    let err = validate_and_calculate_immediate_size(&ranges).unwrap_err();
    assert!(err.contains("gap"));
  }
}

/// Wrapper around `wgpu::RenderPipeline`.
#[derive(Debug)]
pub struct RenderPipeline {
  /// Native pipeline for the selected shaders and attachments.
  raw: wgpu::RenderPipeline,
  /// Layout identity and byte count for passes using immediate data.
  pub(super) immediate_layout: Option<(wgpu::PipelineLayout, u32)>,
  /// Optional diagnostic label.
  label: Option<String>,
}

impl RenderPipeline {
  /// Borrow the raw pipeline.
  pub(crate) fn raw(&self) -> &wgpu::RenderPipeline {
    return &self.raw;
  }
  /// Pipeline label if provided.
  pub fn label(&self) -> Option<&str> {
    return self.label.as_deref();
  }
}

/// Builder for creating a graphics render pipeline.
pub struct RenderPipelineBuilder<'a> {
  label: Option<String>,
  /// Explicit layout used to initialize immediate data, if requested.
  layout: Option<&'a PipelineLayout>,
  vertex_buffers: Vec<VertexBufferLayoutDesc>,
  cull_mode: CullingMode,
  color_target_format: Option<wgpu::TextureFormat>,
  blend_mode: BlendMode,
  depth_stencil: Option<wgpu::DepthStencilState>,
  sample_count: u32,
}

impl<'a> Default for RenderPipelineBuilder<'a> {
  fn default() -> Self {
    return Self::new();
  }
}

impl<'a> RenderPipelineBuilder<'a> {
  /// New builder with defaults.
  pub fn new() -> Self {
    return Self {
      label: None,
      layout: None,
      vertex_buffers: Vec::new(),
      cull_mode: CullingMode::Back,
      color_target_format: None,
      blend_mode: BlendMode::None,
      depth_stencil: None,
      sample_count: 1,
    };
  }

  /// Attach a label.
  pub fn with_label(mut self, label: &str) -> Self {
    self.label = Some(label.to_string());
    return self;
  }

  /// Use the provided pipeline layout.
  ///
  /// # Arguments
  /// - `layout` - Layout borrowed until the pipeline is built.
  ///
  /// # Returns
  /// The builder with explicit resource and immediate bindings.
  pub fn with_layout(mut self, layout: &'a PipelineLayout) -> Self {
    self.layout = Some(layout);
    return self;
  }

  /// Add a vertex buffer layout with attributes.
  pub fn with_vertex_buffer(
    mut self,
    array_stride: u64,
    attributes: Vec<VertexAttributeDesc>,
  ) -> Self {
    self = self.with_vertex_buffer_step_mode(
      array_stride,
      VertexStepMode::Vertex,
      attributes,
    );
    return self;
  }

  /// Add a vertex buffer layout with attributes and an explicit step mode.
  pub fn with_vertex_buffer_step_mode(
    mut self,
    array_stride: u64,
    step_mode: VertexStepMode,
    attributes: Vec<VertexAttributeDesc>,
  ) -> Self {
    self.vertex_buffers.push(VertexBufferLayoutDesc {
      array_stride,
      step_mode,
      attributes,
    });
    return self;
  }

  /// Set cull mode (None disables culling).
  pub fn with_cull_mode(mut self, mode: CullingMode) -> Self {
    self.cull_mode = mode;
    return self;
  }

  /// Set single color target for fragment stage from a texture format.
  pub fn with_color_target(mut self, format: TextureFormat) -> Self {
    self.color_target_format = Some(format.to_wgpu());
    return self;
  }

  /// Set the blend mode for the color target. Defaults to `BlendMode::None`.
  pub fn with_blend(mut self, mode: BlendMode) -> Self {
    self.blend_mode = mode;
    return self;
  }

  /// Enable depth testing/writes using the provided depth format and default compare/write settings.
  ///
  /// Defaults: compare Less, depth writes enabled, no stencil.
  pub fn with_depth_stencil(mut self, format: DepthFormat) -> Self {
    self.depth_stencil = Some(wgpu::DepthStencilState {
      format: format.to_wgpu(),
      depth_write_enabled: Some(true),
      depth_compare: Some(wgpu::CompareFunction::Less),
      stencil: wgpu::StencilState::default(),
      bias: wgpu::DepthBiasState::default(),
    });
    return self;
  }

  /// Set the depth compare function. Requires depth to be enabled.
  pub fn with_depth_compare(mut self, compare: CompareFunction) -> Self {
    let ds = self.depth_stencil.get_or_insert(wgpu::DepthStencilState {
      format: wgpu::TextureFormat::Depth32Float,
      depth_write_enabled: Some(true),
      depth_compare: Some(wgpu::CompareFunction::Less),
      stencil: wgpu::StencilState::default(),
      bias: wgpu::DepthBiasState::default(),
    });
    ds.depth_compare = Some(compare.to_wgpu());
    return self;
  }

  /// Enable or disable depth writes. Requires depth-stencil enabled.
  pub fn with_depth_write_enabled(mut self, enabled: bool) -> Self {
    let ds = self.depth_stencil.get_or_insert(wgpu::DepthStencilState {
      format: wgpu::TextureFormat::Depth32Float,
      depth_write_enabled: Some(true),
      depth_compare: Some(wgpu::CompareFunction::Less),
      stencil: wgpu::StencilState::default(),
      bias: wgpu::DepthBiasState::default(),
    });
    ds.depth_write_enabled = Some(enabled);
    return self;
  }

  /// Configure stencil state (front/back ops and masks). Requires depth-stencil enabled.
  pub fn with_stencil(mut self, stencil: StencilState) -> Self {
    let ds = self.depth_stencil.get_or_insert(wgpu::DepthStencilState {
      format: wgpu::TextureFormat::Depth24PlusStencil8,
      depth_write_enabled: Some(true),
      depth_compare: Some(wgpu::CompareFunction::Less),
      stencil: wgpu::StencilState::default(),
      bias: wgpu::DepthBiasState::default(),
    });
    ds.stencil = wgpu::StencilState {
      front: stencil.front.to_wgpu(),
      back: stencil.back.to_wgpu(),
      read_mask: stencil.read_mask,
      write_mask: stencil.write_mask,
    };
    return self;
  }

  /// Configure multisampling. Count MUST be >= 1 and supported by the device.
  pub fn with_sample_count(mut self, count: u32) -> Self {
    self.sample_count = count.max(1);
    return self;
  }

  /// Build the render pipeline from provided shader modules.
  ///
  /// # Arguments
  /// - `gpu` - Device that owns the shader modules and layouts.
  /// - `vertex_shader` - Vertex stage with a `main` entry point.
  /// - `fragment_shader` - Optional fragment stage with a `main` entry point.
  ///
  /// # Returns
  /// A pipeline retaining the original vertex slots and immediate layout.
  ///
  /// # Panics
  /// Unhandled device validation errors can reject incompatible shaders,
  /// layouts or attachments.
  pub fn build(
    self,
    gpu: &Gpu,
    vertex_shader: &ShaderModule,
    fragment_shader: Option<&ShaderModule>,
  ) -> RenderPipeline {
    // Convert vertex attributes into raw `wgpu` descriptors while keeping
    // storage stable for layout lifetimes.
    let mut attr_storage: Vec<Box<[wgpu::VertexAttribute]>> = Vec::new();
    let mut strides: Vec<u64> = Vec::new();
    let mut step_modes: Vec<VertexStepMode> = Vec::new();
    for buffer_desc in &self.vertex_buffers {
      let mut raw_attrs: Vec<wgpu::VertexAttribute> =
        Vec::with_capacity(buffer_desc.attributes.len());

      for attribute in buffer_desc.attributes.iter() {
        raw_attrs.push(wgpu::VertexAttribute {
          shader_location: attribute.shader_location,
          offset: attribute.offset,
          format: attribute.format.to_vertex_format(),
        });
      }
      let boxed: Box<[wgpu::VertexAttribute]> = raw_attrs.into_boxed_slice();
      attr_storage.push(boxed);
      strides.push(buffer_desc.array_stride);
      step_modes.push(buffer_desc.step_mode);
    }
    // Now build layouts referencing the stable storage in `attr_storage`.
    let mut layouts = Vec::with_capacity(attr_storage.len());
    for (index, attributes) in attr_storage.iter().enumerate() {
      layouts.push(Some(wgpu::VertexBufferLayout {
        array_stride: strides[index],
        step_mode: step_modes[index].to_wgpu(),
        attributes,
      }));
    }

    let color_targets: Vec<Option<wgpu::ColorTargetState>> =
      match &self.color_target_format {
        Some(fmt) => vec![Some(wgpu::ColorTargetState {
          format: *fmt,
          blend: self.blend_mode.to_wgpu(),
          write_mask: wgpu::ColorWrites::ALL,
        })],
        None => Vec::new(),
      };

    let fragment = fragment_shader.map(|fs| wgpu::FragmentState {
      module: fs.raw(),
      entry_point: Some("main"),
      compilation_options: wgpu::PipelineCompilationOptions::default(),
      targets: color_targets.as_slice(),
    });

    let vertex_state = wgpu::VertexState {
      module: vertex_shader.raw(),
      entry_point: Some("main"),
      compilation_options: wgpu::PipelineCompilationOptions::default(),
      buffers: &layouts,
    };

    let primitive_state = wgpu::PrimitiveState {
      cull_mode: self.cull_mode.to_wgpu(),
      ..wgpu::PrimitiveState::default()
    };

    let layout_ref = self.layout.map(PipelineLayout::raw);
    let raw =
      gpu
        .device()
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
          label: self.label.as_deref(),
          layout: layout_ref,
          vertex: vertex_state,
          primitive: primitive_state,
          depth_stencil: self.depth_stencil,
          multisample: wgpu::MultisampleState {
            count: self.sample_count,
            ..wgpu::MultisampleState::default()
          },
          fragment,
          multiview_mask: None,
          cache: None,
        });

    let immediate_layout = self
      .layout
      .filter(|layout| layout.immediate_size != 0)
      .map(|layout| (layout.raw.clone(), layout.immediate_size));
    return RenderPipeline {
      raw,
      immediate_layout,
      label: self.label,
    };
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn vertex_step_mode_maps_to_wgpu() {
    let vertex_mode = VertexStepMode::Vertex.to_wgpu();
    let instance_mode = VertexStepMode::Instance.to_wgpu();

    assert_eq!(vertex_mode, wgpu::VertexStepMode::Vertex);
    assert_eq!(instance_mode, wgpu::VertexStepMode::Instance);
  }

  #[test]
  fn with_vertex_buffer_defaults_to_per_vertex_step_mode() {
    let builder = RenderPipelineBuilder::new().with_vertex_buffer(
      16,
      vec![VertexAttributeDesc {
        shader_location: 0,
        offset: 0,
        format: ColorFormat::Rgb32Sfloat,
      }],
    );

    let vertex_buffers = &builder.vertex_buffers;

    assert_eq!(vertex_buffers.len(), 1);
    assert!(matches!(
      vertex_buffers[0].step_mode,
      VertexStepMode::Vertex
    ));
  }

  #[test]
  fn render_pipeline_builder_defaults_to_no_blending() {
    let builder = RenderPipelineBuilder::new();
    assert!(matches!(builder.blend_mode, BlendMode::None));
  }

  #[test]
  fn blend_mode_maps_to_wgpu_blend_state() {
    assert_eq!(
      BlendMode::AlphaBlending.to_wgpu(),
      Some(wgpu::BlendState::ALPHA_BLENDING)
    );
    assert_eq!(
      BlendMode::PremultipliedAlpha.to_wgpu(),
      Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING)
    );
    assert_eq!(
      BlendMode::Additive.to_wgpu(),
      Some(wgpu::BlendState {
        color: wgpu::BlendComponent {
          src_factor: wgpu::BlendFactor::One,
          dst_factor: wgpu::BlendFactor::One,
          operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
          src_factor: wgpu::BlendFactor::One,
          dst_factor: wgpu::BlendFactor::One,
          operation: wgpu::BlendOperation::Add,
        },
      })
    );
    let custom = wgpu::BlendState::ALPHA_BLENDING;
    assert_eq!(BlendMode::Custom(custom).to_wgpu(), Some(custom));
    assert_eq!(BlendMode::None.to_wgpu(), None);
  }
}
