//! Shader compilation to SPIR‑V modules.
//!
//! Purpose
//! - Provide a reusable `ShaderBuilder` that turns a `VirtualShader` (inline
//!   GLSL source or file path + metadata) into a SPIR‑V binary suitable for
//!   pipeline creation.
//!
//! Use the platform’s shader backend configured for the workspace (naga)
//! without exposing backend‑specific types in the public API.

// Expose the platform shader compiler abstraction
pub use lambda_platform::shader::{
  ShaderCompiler,
  ShaderCompilerBuilder,
  ShaderKind,
  VirtualShader,
};

/// Reusable compiler for turning virtual shaders into SPIR‑V modules.
///
/// Example
/// ```rust,no_run
/// use lambda::render::shader::{ShaderBuilder, ShaderKind, VirtualShader};
/// let vs = VirtualShader::File {
///   path: "crates/lambda-rs/assets/shaders/triangle.vert".into(),
///   kind: ShaderKind::Vertex,
///   name: "triangle-vert".into(),
///   entry_point: "main".into(),
/// };
/// let mut builder = ShaderBuilder::new();
/// let vertex_shader = builder.try_build(vs)?;
/// # Ok::<(), String>(())
/// ```
pub struct ShaderBuilder {
  /// Compiler shared across successive builds.
  compiler: ShaderCompiler,
}

impl Default for ShaderBuilder {
  fn default() -> Self {
    return Self::new();
  }
}

impl ShaderBuilder {
  /// Creates a new shader builder that can be reused for compiling shaders.
  pub fn new() -> Self {
    let compiler = ShaderCompilerBuilder::new().build();
    return Self { compiler };
  }

  /// Compile a trusted shader into a SPIR-V module.
  ///
  /// # Arguments
  /// - `virtual_shader` - Owned source and metadata retained by the shader.
  ///
  /// # Returns
  /// The compiled shader and its source description.
  ///
  /// # Panics
  /// Panics if compilation fails. Use [`Self::try_build`] to handle errors.
  pub fn build(&mut self, virtual_shader: VirtualShader) -> Shader {
    return self
      .try_build(virtual_shader)
      .unwrap_or_else(|message| panic!("{message}"));
  }

  /// Compile a shader and report diagnostics to the caller.
  ///
  /// # Arguments
  /// - `virtual_shader` - Owned file or inline source and stage information.
  ///
  /// # Returns
  /// The compiled shader and its original metadata.
  ///
  /// # Errors
  /// Reports file access, parsing, validation and translation failures with
  /// the shader name, stage and entry point.
  pub fn try_build(
    &mut self,
    virtual_shader: VirtualShader,
  ) -> Result<Shader, String> {
    logging::trace!("Compiling shader: {:?}", virtual_shader);
    let binary = self.compiler.try_compile_into_binary(&virtual_shader)?;
    return Ok(Shader {
      binary,
      virtual_shader,
    });
  }
}

/// A shader compiled into SPIR‑V binary along with its `VirtualShader` source.
pub struct Shader {
  binary: Vec<u32>,
  virtual_shader: VirtualShader,
}

impl Shader {
  /// Borrow the SPIR‑V binary representation of the shader as a word slice.
  ///
  /// Prefer this accessor to avoid unnecessary allocations when passing the
  /// shader to pipeline builders. Use `as_binary` when an owned buffer is
  /// explicitly required.
  pub fn binary(&self) -> &[u32] {
    return &self.binary;
  }

  /// Returns a copy of the SPIR‑V binary representation of the shader.
  ///
  /// Retained for compatibility with existing code that expects an owned
  /// `Vec<u32>`. Prefer `binary()` for zero‑copy borrowing.
  pub fn as_binary(&self) -> Vec<u32> {
    return self.binary.clone();
  }

  /// Borrow the `VirtualShader` used to compile this shader.
  pub fn virtual_shader(&self) -> &VirtualShader {
    return &self.virtual_shader;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Integer fragment inputs must specify flat interpolation.
  ///
  /// # Panics
  /// Fails if the invalid shader compiles or the diagnostic loses context.
  #[test]
  fn implicit_integer_interpolation_reports_the_interface_error() {
    let result = ShaderBuilder::new().try_build(VirtualShader::Source {
      source: r#"#version 450
        layout(location = 0) in int index;
        layout(location = 0) out vec4 color;
        void main() { color = vec4(float(index)); }"#
        .into(),
      name: "implicit-index".into(),
      kind: ShaderKind::Fragment,
      entry_point: "main".into(),
    });

    let Err(message) = result else {
      panic!("integer input without flat interpolation was accepted");
    };
    for expected in ["Fragment", "implicit-index", "main", "flat"] {
      assert!(message.contains(expected), "{message}");
    }
  }

  /// Recover from a missing entry point using the same compiler.
  ///
  /// # Panics
  /// Fails on a missing diagnostic or if a later valid compilation fails.
  #[test]
  fn failed_entry_point_does_not_poison_the_builder() {
    let mut builder = ShaderBuilder::new();
    let shader = |entry_point: &str| VirtualShader::Source {
      source: "#version 450\nvoid main() { gl_Position = vec4(0.0); }".into(),
      name: "position".into(),
      kind: ShaderKind::Vertex,
      entry_point: entry_point.into(),
    };

    let Err(message) = builder.try_build(shader("missing")) else {
      panic!("unknown entry point was accepted");
    };
    assert!(message.contains("missing"), "{message}");
    assert!(builder.try_build(shader("main")).is_ok());
  }

  /// Verify a matching pair of explicitly flat integer shader varyings.
  ///
  /// # Panics
  /// Fails if either stage cannot be compiled or loses its entry point.
  #[test]
  fn integer_interface_preserves_stage_and_entry_point() {
    let mut builder = ShaderBuilder::new();
    for (kind, source) in [
      (
        ShaderKind::Vertex,
        r#"#version 450
        layout(location = 0) flat out int index;
        void main() {
          index = 1;
          gl_Position = vec4(0, 0, 0, 1);
        }"#,
      ),
      (
        ShaderKind::Fragment,
        r#"#version 450
        layout(location = 0) flat in int index;
        layout(location = 0) out vec4 color;
        void main() { color = vec4(float(index)); }"#,
      ),
    ] {
      let shader = builder.build(VirtualShader::Source {
        source: source.into(),
        kind,
        name: "flat-index".into(),
        entry_point: "main".into(),
      });

      assert_eq!(shader.virtual_shader().kind(), kind);
      assert_eq!(shader.virtual_shader().entry_point(), "main");
      assert!(!shader.binary().is_empty());
    }
  }

  /// Compiles a minimal inline shader and verifies the compiled SPIR‑V is
  /// accessible via both borrowing and owned accessors.
  #[test]
  fn shader_builder_compiles_source_and_exposes_binary() {
    let source = r#"
      #version 450
      #extension GL_ARB_separate_shader_objects : enable
      void main() {
        gl_Position = vec4(0.0, 0.0, 0.0, 1.0);
      }
    "#;

    let mut builder = ShaderBuilder::new();
    let shader = builder.build(VirtualShader::Source {
      source: source.to_string(),
      kind: ShaderKind::Vertex,
      name: "test-vert".to_string(),
      entry_point: "main".to_string(),
    });

    assert!(!shader.binary().is_empty());
    assert_eq!(shader.as_binary(), shader.binary());
    assert_eq!(shader.virtual_shader().name(), "test-vert");
    assert!(matches!(shader.virtual_shader().kind(), ShaderKind::Vertex));
  }

  /// Compiles a shader from a file path and validates the output is non-empty.
  #[test]
  fn shader_builder_compiles_file_shader() {
    let vert_path = format!(
      "{}/assets/shaders/triangle.vert",
      env!("CARGO_MANIFEST_DIR")
    );

    let mut builder = ShaderBuilder::new();
    let shader = builder.build(VirtualShader::File {
      path: vert_path,
      kind: ShaderKind::Vertex,
      name: "triangle-vert".to_string(),
      entry_point: "main".to_string(),
    });

    assert!(!shader.binary().is_empty());
    assert_eq!(shader.virtual_shader().name(), "triangle-vert");
  }
}
