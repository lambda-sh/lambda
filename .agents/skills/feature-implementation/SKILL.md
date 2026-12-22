---
name: feature-implementation
description: Implement a Lambda feature or specification using existing engine patterns, incremental verification, comprehensive Rustdoc, and readable Rust code. Use when carrying out a feature plan or making a scoped engine behavior change.
---

# Feature Implementation

Implement the requested behavior through Lambda's normal public entry
points. Follow `AGENTS.md`, the applicable specification, and the user's
implementation plan when one exists.

## Establish the baseline

- Inspect the current worktree, relevant implementation, tests, Cargo
  features, and adjacent APIs. Preserve unrelated changes and identify
  existing behavior that callers rely on.
- Reuse Lambda's existing types, builders, commands, and platform
  abstractions. Keep dependency-specific details inside
  `lambda-rs-platform` where appropriate.
- Follow the existing plan's dependency order. For larger features without
  a plan, use `implementation-planning` when incremental planning would
  improve verification.

## Implement and verify each change

Follow this sequence for each planned step or logically complete change.

1. Implement the scoped behavior, preserving compatibility and handling
   the validation and failure conditions described by the specification.
2. Add or update focused tests when required by the repository, plan, or
   behavior being changed. Apply `feature-verification` to choose the
   relevant feature configurations and test layers.
3. Apply the code style, documentation, and feature-gating rules in
   `AGENTS.md`. Document code and tests as they are introduced.
4. Run the step's targeted checks. Confirm that intended tests actually run
   and that results match the required behavior before advancing.
5. Record actual results in the implementation plan when one is being
   maintained. Once a planned step passes verification, commit its repository
   changes, including new files, in a separate commit before starting the
   next step. For standalone changes outside a plan, commit when requested.
6. Record the step's commit identifier in the plan. For verification-only
   steps, record the commit identifiers of the changes verified. Mark the
   planned step complete only after verification and any required commit
   succeed.

Investigate failures against the specification and fix the actual defect.
If a test expectation contradicts the contract, correct the test with
evidence from that contract. Honor the user's instructions about pausing
for issues or unresolved decisions. For blockers that cannot be resolved,
report the affected step and pending checks. Update the plan for any
authorized deferral.

Before committing a step, inspect recent commit messages and the
configured Git identity or requested alias. Use the repository's
`[scope] message` format and stage only the files belonging to the step.
Preserve the configured identity and report any mismatch with the requested
author instead of guessing.

## Inspect the complete change

- Apply the same Rustdoc and readability standards to private, restricted,
  and public items. Review each new or changed function and method against
  its signature and implementation, including helpers in tests and demos.
  Follow `AGENTS.md` for the summary and applicable `# Arguments`, `# Returns`,
  `# Errors`, `# Panics`, and `# Safety` sections. Document the meaning of
  each outcome, including unavailable data and failure conditions.
- Check types, fields, enum variants, and test fixtures for ownership,
  units, constraints, and invariants. Document the intent of each test.
- Group logically related Rust statements with blank lines. Check clarity
  beyond formatting, including names, explicit returns, and control flow.
- Confirm that granular feature flags gate only their intended behavior
  and that default builds retain the required behavior. Maintain feature
  documentation, specifications, and examples affected by the change.
- Run `cargo +nightly fmt --all`,
  `cargo clippy --workspace --all-targets -- -D warnings`, and the
  relevant workspace and feature regression checks. See
  `feature-verification` for test and coverage selection.

Report completed behavior, verification results, and remaining limitations.
Use `pull-request-preparation` when a pull request or its description is
also requested.
