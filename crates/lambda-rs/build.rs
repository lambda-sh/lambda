//! Checkout-only configuration. This script is excluded from the package.

/// Enables tests that require the workspace's demo fonts and related files.
///
/// Missing assets in a checkout must fail verification. Packaged builds
/// have no access to the demo directory and omit those test modules.
fn main() {
  println!("cargo::rerun-if-changed=build.rs");
  println!("cargo::rustc-cfg=lambda_text_fixtures");
}
