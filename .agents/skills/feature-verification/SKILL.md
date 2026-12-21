---
name: feature-verification
description: Plan, run, or assess Lambda feature verification, including focused tests, Cargo feature configurations, coverage, CI applicability, and native demo checks. Use when specifying acceptance tests, implementing tests, or checking a feature's behavior.
---

# Feature Verification

Establish which requirements are verified, by which checks, and under which
build and platform conditions. Follow the testing rules in `AGENTS.md`.

## Design meaningful coverage

Read the specification, acceptance criteria, changed code, and existing
test entry points. Map requirements to scenarios and expected outcomes.
Choose the test layers that establish the necessary behavior.

- Unit tests for internal algorithms, validation, and state invariants.
- Public API integration tests that use the exported `lambda` API to
  confirm application-facing behavior and compatibility.
- Runtime integration tests for interactions between engine subsystems,
  dispatch and lifecycle ordering, failure handling, and feature gating.
- Reference-model tests when state transitions or combinations have
  enough complexity to benefit from independently computed expectations.
- Manual demo or platform checks for behavior that depends on a native
  event loop, GPU, audio device, or other hardware.

Keep unit tests alongside the implementation. Register feature-specific
integration modules through `crates/lambda-rs/tests/integration.rs`, and
consult `demos/README.md` and the relevant demo manifest for runnable
verification. Prefer complementary tests with distinct coverage
responsibilities.

## Select Cargo configurations

Inspect the affected manifests and the actual feature graph. Cover default
and supported feature-disabled behavior, directly affected granular
features, and relevant umbrella compositions. If default features enable
the behavior under test, add a separate supported feature-disabled run
using `--no-default-features`. Re-enable only companion features needed by
that configuration. Confirm that the target feature is absent from the
resolved graph, including any transitive or umbrella activation. If the
feature cannot be disabled in a supported build, record that constraint.
Test release-only or debug-only behavior when the contract or feature
gating depends on build mode.

For a feature in `lambda-rs`, select the relevant command forms below.
Replace the feature placeholders with manifest names before running them.

```sh
cargo test -p lambda-rs
cargo test -p lambda-rs --no-default-features --features <companion-features>
cargo test -p lambda-rs --features <granular-feature>
cargo test -p lambda-rs --features <umbrella-feature>
cargo clippy -p lambda-rs --all-targets --features <granular-feature> -- -D warnings
```

Omit the companion feature argument when no companion is required.
Add targeted test filters or `--release` when needed. Use the owning crate
and its actual entry points for platform shims and other crates.

Verify that targeted commands run the intended tests. A successful exit
with zero matching tests or skipped required scenarios is insufficient
evidence. Record commands, feature flags, test counts, failures, and skips.

Before delivering implementation changes, run the repository's required
format and workspace Clippy commands, along with `cargo test --workspace`
and the targeted feature regression checks. Check
`.github/workflows/compile_lambda_rs.yml` and
`.github/workflows/coverage.yml` for the actual build and coverage
configurations. Identify affected tests or branches that CI would omit.
Adjust CI within the requested scope when needed, or report the gap.

## Verify Rustdoc and readability

Review new and changed functions and methods at every visibility, including
private helpers, `pub(super)`, `pub(crate)`, and `pub(in ...)`. Include test
helpers, examples, and demos. Apply the same spacing and readability checks
throughout the change.

- Compare the summary and `# Arguments` with the signature. Check every
  parameter name, unit, and constraint, excluding the `self` receiver.
- Check `# Returns` against each non-unit result and `# Errors` against
  each `Result` failure path. Review `# Panics` and `# Safety` against the
  implementation and the requirements in `AGENTS.md`.
- Build the affected crates with `cargo doc --no-deps --document-private-items`
  and the relevant features. Also inspect source for items excluded from
  that build. A successful build or a summary alone cannot establish
  section completeness. Report any remaining gaps and their locations.

## Assess coverage and performance

When measuring coverage, use `cargo-llvm-cov` with the relevant feature
configuration. Obtain machine-readable results with `--json` and compare
the executable added or changed lines against the appropriate Git base.
Report the covered and total executable lines and the resulting percentage.
State the exact configuration and denominator.
Distinguish changed-line coverage, changed-file coverage, and whole-crate
coverage. Identify test code and demo exclusions and report those
separately when useful.

Inspect uncovered behavior to identify the highest-value test gaps.
Determine whether missed lines are reachable in automated tests or require
native platform checks. If coverage tooling is unavailable, describe the
verified behavior and limitation without inventing a percentage.

For performance-sensitive changes, verify algorithmic claims with
representative workloads and benchmarks when required by the specification
or acceptance criteria. Distinguish observed results from complexity
estimates.

## Verify native demos

Use the actual demo launch command and feature selection. Specify
prerequisites, deterministic interactions, and observable pass criteria.
Record the OS, relevant hardware or display scaling, and results. Use logs,
screenshots, or recordings as appropriate for reproducible evidence.
Check that the available interaction tools can control the native window
when automated input is needed.

If a device, platform, or interaction capability is unavailable, report the
blocked scenario, what was verified, and what remains. A simulated check
can establish the underlying logic while the live device check remains
pending. Record user-authorized deferrals as pending verification.
