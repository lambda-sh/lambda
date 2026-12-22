use naga::{
  back::spv,
  front::glsl,
  valid::{
    Capabilities,
    ValidationFlags,
    Validator,
  },
  ShaderStage,
};

use super::{
  ShaderKind,
  VirtualShader,
};

/// Builder for the naga-backed shader compiler.
pub struct ShaderCompilerBuilder {}

impl ShaderCompilerBuilder {
  /// Create a compiler builder.
  ///
  /// # Returns
  /// A builder with the default GLSL configuration.
  pub fn new() -> Self {
    return Self {};
  }

  /// Create the compiler.
  ///
  /// # Returns
  /// A reusable GLSL to SPIR-V compiler.
  pub fn build(self) -> ShaderCompiler {
    return ShaderCompiler {};
  }
}

impl Default for ShaderCompilerBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

/// A shader compiler that uses naga to translate shader sources into SPIR-V.
pub struct ShaderCompiler {}

impl ShaderCompiler {
  /// Compile a trusted shader using the supplied stage and entry point.
  ///
  /// # Arguments
  /// - `shader` - Named GLSL file or inline source.
  ///
  /// # Returns
  /// SPIR-V 1.5 words for the selected entry point.
  ///
  /// # Panics
  /// Panics on compilation failure. Use [`Self::try_compile_into_binary`]
  /// for recoverable errors.
  pub fn compile_into_binary(&mut self, shader: &VirtualShader) -> Vec<u32> {
    return self
      .try_compile_into_binary(shader)
      .unwrap_or_else(|message| panic!("{message}"));
  }

  /// Read, validate and compile a shader for one stage.
  ///
  /// # Arguments
  /// - `shader` - Named GLSL file or inline source.
  ///
  /// # Returns
  /// SPIR-V 1.5 words for the selected entry point.
  ///
  /// # Errors
  /// Identifies the shader, stage and entry point on file, parsing,
  /// validation or translation failure.
  pub fn try_compile_into_binary(
    &mut self,
    shader: &VirtualShader,
  ) -> Result<Vec<u32>, String> {
    let name = shader.name();
    let kind = shader.kind();
    let entry_point = shader.entry_point();
    let diagnostic = |reason: String| {
      return format!("{kind:?} shader '{name}' ({entry_point}): {reason}");
    };
    let file;
    let source = match shader {
      VirtualShader::File { path, .. } => {
        file = std::fs::read_to_string(path).map_err(|error| {
          diagnostic(format!("Cannot read {path}: {error}"))
        })?;
        file.as_str()
      }
      VirtualShader::Source { source, .. } => source.as_str(),
    };

    let stage = shader_kind_to_stage(kind);
    let mut frontend = glsl::Frontend::default();
    let module = frontend
      .parse(&glsl::Options::from(stage), source)
      .map_err(|error| diagnostic(error.emit_to_string(source)))?;

    let mut validator =
      Validator::new(ValidationFlags::all(), Capabilities::all());
    let module_info = validator
      .validate(&module)
      .map_err(|error| diagnostic(error.emit_to_string(source)))?;

    let options = spv::Options {
      lang_version: (1, 5),
      flags: spv::WriterFlags::empty(),
      ..Default::default()
    };

    let pipeline_options = spv::PipelineOptions {
      shader_stage: stage,
      entry_point: entry_point.to_string(),
    };

    return spv::write_vec(
      &module,
      &module_info,
      &options,
      Some(&pipeline_options),
    )
    .map_err(|error| diagnostic(format!("Cannot emit SPIR-V: {error}")));
  }
}

/// Translate the requested shader stage.
///
/// # Arguments
/// - `kind` - Lambda shader stage.
///
/// # Returns
/// The matching stage used by the parser and SPIR-V writer.
fn shader_kind_to_stage(kind: ShaderKind) -> ShaderStage {
  return match kind {
    ShaderKind::Vertex => ShaderStage::Vertex,
    ShaderKind::Fragment => ShaderStage::Fragment,
    ShaderKind::Compute => ShaderStage::Compute,
  };
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Every stage must compile the same source from a file and from memory.
  ///
  /// # Panics
  /// Fails on a missing fixture, a compiler error, or a different SPIR-V
  /// header or instruction stream between the two input paths.
  #[test]
  fn all_stages_emit_spirv_1_5_from_both_sources() {
    let mut compiler = ShaderCompilerBuilder::new().build();
    for (name, kind) in [
      ("triangle.vert", ShaderKind::Vertex),
      ("triangle.frag", ShaderKind::Fragment),
      ("empty.comp", ShaderKind::Compute),
    ] {
      let path =
        format!("{}/assets/shaders/{name}", env!("CARGO_MANIFEST_DIR"));
      let source = std::fs::read_to_string(&path).unwrap();
      let file = compiler.compile_into_binary(&VirtualShader::File {
        name: name.into(),
        entry_point: "main".into(),
        kind,
        path,
      });
      let inline = compiler.compile_into_binary(&VirtualShader::Source {
        name: name.into(),
        entry_point: "main".into(),
        kind,
        source,
      });

      assert!(file.starts_with(&[0x0723_0203, 0x0001_0500]), "{name}");
      assert_eq!(file, inline, "{name}");
    }
  }
}
