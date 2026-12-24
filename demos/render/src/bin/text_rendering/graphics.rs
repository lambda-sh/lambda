//! Record the same harbor image for the main display and the inset.

use lambda::{
  render::{
    bind::{
      BindGroup,
      BindGroupBuilder,
      BindGroupLayout,
      BindGroupLayoutBuilder,
    },
    command::RenderDestination,
    pipeline::{
      CullingMode,
      RenderPipelineBuilder,
    },
    render_pass::RenderPassBuilder,
    shader::{
      Shader,
      ShaderBuilder,
      ShaderKind,
      VirtualShader,
    },
    targets::offscreen::{
      OffscreenTarget,
      OffscreenTargetBuilder,
    },
    texture::SamplerBuilder,
    ResourceId,
  },
  text::TextRect,
};

use super::*;

/// Shared scene pass and resources, owned by the attached renderer.
pub(super) struct Graphics {
  /// Color pass compatible with the target and surface.
  pass: ResourceId,
  /// Scene texture replaced in place on resize.
  target: ResourceId,
  /// Fullscreen map and selection pipeline.
  background: ResourceId,
  /// Compositing pipeline for the two copies.
  composite: ResourceId,
  /// Bindings for the current scene texture.
  group: ResourceId,
  /// Stable description shared by replacement bind groups.
  layout: BindGroupLayout,
}

impl Graphics {
  /// Compiles the scene pipelines and creates a texture for the first frame.
  ///
  /// # Arguments
  /// - `context`: Renderer retaining all attached graphics resources.
  ///
  /// # Returns
  /// The handles needed to record both passes.
  ///
  /// # Errors
  /// Reports shader compilation or target creation failures.
  pub(super) fn new(context: &mut RenderContext) -> Result<Self, String> {
    let vertex =
      shader("scene", ShaderKind::Vertex, include_str!("scene.vert"))?;
    let scene =
      shader("harbor", ShaderKind::Fragment, include_str!("harbor.frag"))?;
    let inset =
      shader("inset", ShaderKind::Fragment, include_str!("inset.frag"))?;
    let pass = RenderPassBuilder::new().with_label("Harbor color").build(
      context.gpu(),
      context.surface_format(),
      context.depth_format(),
    );
    let layout = BindGroupLayoutBuilder::new()
      .with_sampled_texture(0)
      .with_sampler(1)
      .build(context.gpu());
    let (target, group) = scene_texture(context, &layout)?;

    let pipeline = |builder: RenderPipelineBuilder, fragment: &Shader| {
      return builder.with_culling(CullingMode::None).build(
        context.gpu(),
        context.surface_format(),
        context.depth_format(),
        &pass,
        &vertex,
        Some(fragment),
      );
    };
    let background = pipeline(
      RenderPipelineBuilder::new()
        .with_label("Harbor map")
        .with_immediate_data(64),
      &scene,
    );
    let composite = pipeline(
      RenderPipelineBuilder::new()
        .with_label("Harbor inset")
        .with_layouts(&[&layout])
        .with_immediate_data(16),
      &inset,
    );

    return Ok(Self {
      pass: context.attach_render_pass(pass),
      target: context.attach_offscreen_target(target),
      background: context.attach_pipeline(background),
      composite: context.attach_pipeline(composite),
      group: context.attach_bind_group(group),
      layout,
    });
  }

  /// Builds one ordered offscreen and surface submission.
  ///
  /// # Arguments
  /// - `context`: Renderer whose surface sets the target dimensions.
  /// - `panel`: Labels and transformations for the current window.
  /// - `frame`: Camera route index.
  /// - `selection`: Current highlight and caret, if present.
  ///
  /// # Returns
  /// Both passes or an empty list until a pending resize takes effect.
  ///
  /// # Errors
  /// Reports target replacement, camera or text geometry failures.
  pub(super) fn draw(
    &self,
    context: &mut RenderContext,
    panel: &Panel,
    frame: u32,
    selection: Option<&Selection>,
  ) -> Result<Vec<RenderCommand>, String> {
    let surface = &panel.surface;
    if context.surface_size() != (surface.width, surface.height) {
      return Ok(Vec::new());
    }
    if context.get_offscreen_target(self.target).size()
      != context.surface_size()
    {
      let (target, group) = scene_texture(context, &self.layout)?;
      context.replace_bind_group(self.group, group)?;
      context.replace_offscreen_target(self.target, target)?;
    }

    let camera = panel.camera(frame)?;
    let world = |point| {
      camera
        .screen_to_world(point)
        .map_err(|error| error.to_string())
    };
    let [left, top] = world([0.0, 0.0])?;
    let right = world([f64::from(surface.width), 0.0])?;
    let bottom = world([0.0, f64::from(surface.height)])?;
    let player = camera
      .world_to_screen(PLAYER)
      .map_err(|error| error.to_string())?;
    let parameters = [
      surface.width as f32,
      surface.height as f32,
      panel.map.x as f32,
      panel.scale,
      left,
      top,
      right[0] - left,
      right[1] - top,
      bottom[0] - left,
      bottom[1] - top,
      player[0] as f32,
      player[1] as f32,
      0.0,
      0.0,
      0.0,
      0.0,
    ];

    let mut commands = vec![
      RenderCommand::BeginRenderPassTo {
        render_pass: self.pass,
        viewport: surface.clone(),
        destination: RenderDestination::Offscreen(self.target),
      },
      RenderCommand::SetPipeline {
        pipeline: self.background,
      },
      RenderCommand::Immediates {
        pipeline: self.background,
        offset: 0,
        bytes: parameters.map(f32::to_bits).to_vec(),
      },
      triangle(),
    ];
    if let Some(selection) = selection {
      self
        .highlight(&mut commands, panel, selection)
        .map_err(|error| error.to_string())?;
    }

    let mut overlay = TextBatch::new();
    overlay.push(panel.placement.clone());
    overlay.push(
      TextDraw::screen(
        &panel.counter,
        [
          panel.map.x as f32 + MARGIN * panel.scale,
          60.0 * panel.scale,
        ],
      )
      .with_scale(panel.scale)
      .with_tint(MINT)
      .with_clip(&panel.map)
      .with_technique(panel.technique),
    );

    commands.extend([
      RenderCommand::SetViewports {
        start_at: 0,
        viewports: vec![panel.map.clone()],
      },
      RenderCommand::DrawText {
        batch: panel.map_labels(&camera),
      },
      RenderCommand::SetViewports {
        start_at: 0,
        viewports: vec![surface.clone()],
      },
      RenderCommand::DrawText {
        batch: panel.labels.clone(),
      },
      RenderCommand::DrawText { batch: overlay },
      RenderCommand::EndRenderPass,
      RenderCommand::BeginRenderPass {
        render_pass: self.pass,
        viewport: surface.clone(),
      },
      RenderCommand::SetPipeline {
        pipeline: self.composite,
      },
      RenderCommand::SetBindGroup {
        set: 0,
        group: self.group,
        dynamic_offsets: vec![],
      },
      RenderCommand::Immediates {
        pipeline: self.composite,
        offset: 0,
        bytes: panel.inset.map(f32::to_bits).to_vec(),
      },
      triangle(),
      RenderCommand::EndRenderPass,
    ]);
    return Ok(commands);
  }

  /// Paints each disjoint visual interval and the caret behind the text.
  ///
  /// # Arguments
  /// - `commands`: List with the background pipeline still bound.
  /// - `panel`: Message layout and the matching physical clip.
  /// - `selection`: Logical endpoints in either order.
  ///
  /// # Returns
  /// Success after recording all nonempty rectangles.
  ///
  /// # Errors
  /// Propagates invalid byte ranges or caret positions.
  fn highlight(
    &self,
    commands: &mut Vec<RenderCommand>,
    panel: &Panel,
    selection: &Selection,
  ) -> Result<(), TextError> {
    let start = selection.anchor.min(selection.caret.byte);
    let end = selection.anchor.max(selection.caret.byte);
    let mut intervals = Vec::new();
    panel.message.selection_rects(start..end, &mut intervals)?;
    let mut fill = |rectangle: TextRect, color: [f32; 4]| {
      let clip = &panel.clip;
      let [left, top] = rectangle
        .origin
        .map(|value| (value * panel.scale).round() as u32);
      let [width, height] = rectangle
        .size
        .map(|value| (value * panel.scale).ceil() as u32);
      let left = clip.x + left;
      let top = clip.y + top;
      let right = (left + width).min(clip.x + clip.width);
      let bottom = (top + height)
        .min(clip.y + clip.height)
        .min(panel.surface.height);
      if right > left && bottom > top {
        let bounds = ViewportBuilder::new()
          .with_coordinates(left as i32, top as i32)
          .build(right - left, bottom - top);
        commands.extend([
          RenderCommand::SetScissors {
            start_at: 0,
            viewports: vec![bounds],
          },
          RenderCommand::Immediates {
            pipeline: self.background,
            offset: 48,
            bytes: color.map(f32::to_bits).to_vec(),
          },
          triangle(),
        ]);
      }
    };
    for interval in intervals {
      fill(interval, [0.04, 0.22, 0.42, 1.0]);
    }
    let mut caret = panel.message.caret(selection.caret)?;
    caret.size[0] = 1.5;
    fill(caret, MINT);
    return Ok(());
  }
}

/// Compiles a named shader included in the demo binary.
///
/// # Arguments
/// - `name`: Diagnostic name of the shader.
/// - `kind`: Pipeline stage.
/// - `source`: Embedded GLSL source.
///
/// # Returns
/// The compiled program for the selected stage.
///
/// # Errors
/// Reports compiler diagnostics for invalid shaders.
fn shader(
  name: &str,
  kind: ShaderKind,
  source: &str,
) -> Result<Shader, String> {
  return ShaderBuilder::new().try_build(VirtualShader::Source {
    source: source.into(),
    name: name.into(),
    kind,
    entry_point: "main".into(),
  });
}

/// Matches the scene texture and sampling bindings to the surface.
///
/// # Arguments
/// - `context`: Renderer providing the dimensions and color format.
/// - `layout`: Bindings shared with the composite pipeline.
///
/// # Returns
/// The new target and a group sampling that target.
///
/// # Errors
/// Reports invalid target dimensions or format.
fn scene_texture(
  context: &RenderContext,
  layout: &BindGroupLayout,
) -> Result<(OffscreenTarget, BindGroup), String> {
  let (width, height) = context.surface_size();
  let target = OffscreenTargetBuilder::new()
    .with_color(context.surface_format(), width, height)
    .with_label("Harbor scene")
    .build(context.gpu())
    .map_err(|error| format!("Cannot create harbor texture: {error:?}"))?;
  let sampler = SamplerBuilder::new().linear_clamp().build(context.gpu());
  let group = BindGroupBuilder::new()
    .with_layout(layout)
    .with_texture(0, target.color_texture())
    .with_sampler(1, &sampler)
    .build(context.gpu());
  return Ok((target, group));
}

/// Requests the three procedural vertices of the fullscreen triangle.
///
/// # Returns
/// A single unindexed draw.
fn triangle() -> RenderCommand {
  return RenderCommand::Draw {
    vertices: 0..3,
    instances: 0..1,
  };
}
