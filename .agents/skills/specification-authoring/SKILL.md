---
name: specification-authoring
description: Design, draft, or revise a Lambda technical specification, including public API design, architectural rationale, behavior, performance, and verification requirements. Use for the technical contract of a proposed feature or behavior change.
---

# Specification Authoring

Produce a durable technical contract that a maintainer can evaluate and an
implementer can follow. Apply `AGENTS.md` and
`.agents/skills/long-lived-docs-authoring/SKILL.md` for repository rules,
metadata, and document style.

## Investigate the current implementation

- Read the tracking issue and its acceptance criteria when one exists.
  Examine the relevant public APIs, platform abstractions, tests, demos,
  related specifications, and Cargo features in the working tree.
- Identify the current behavior, constraints, compatibility requirements,
  and reusable patterns. Check assumptions about dependencies against the
  versions pinned by the repository.
- Distinguish current behavior from the proposed contract. State goals and
  non-goals, and resolve design ambiguities that materially affect the API
  or acceptance criteria.

## Write the specification

Start new specifications from `docs/specs/_spec-template.md`, place them in
the relevant subsystem folder, and update `docs/specs/README.md`.

- Explain the problem, intended outcome, and rationale for the design.
  Describe ownership, data flow, crate boundaries, and why each component
  owns its responsibilities. Use an ASCII diagram when helpful.
- Prefer ergonomic, minimal public APIs that follow Lambda's existing
  builders and abstractions. Explain how an existing consumer adopts the
  feature, including defaults and any required migration. Provide realistic
  Rust examples with the necessary context and imports.
- Define observable behavior, including defaults, units, ordering, state
  transitions, lifetimes, and edge cases where relevant. Use tables for
  event sequences or state transitions when they clarify the contract.
- For each validation rule, specify the enforcing layer, when it runs,
  the resulting error or diagnostic and its context, what happens to
  existing state, and how a caller can recover when applicable.
- Specify the exact Cargo features introduced or relied on, owning crates,
  umbrella relationships, build defaults, gated behavior, and expected
  runtime cost. Update `docs/features.md` for affected library features.
- Analyze performance-sensitive paths using relevant workload sizes,
  algorithmic complexity, memory use, and allocation behavior. Explain
  trade-offs. Identify claims requiring benchmarks and distinguish estimates
  from measured results.

## Define verification

Make each functional requirement independently verifiable. Use the
requirements checklist for implementation evidence and map its requirements
to focused test scenarios, expected outcomes, and test layers in the
verification section. Consult
`.agents/skills/feature-verification/SKILL.md` to choose meaningful coverage
and relevant feature configurations.

Cover important failure modes and existing caller behavior. Identify manual
or platform-specific checks and any limitations of the proposed automated
tests.

Keep detailed implementation sequencing in a separate plan when requested
or when the specification needs a companion development plan. Use
`.agents/skills/implementation-planning/SKILL.md` for that deliverable.

## Review before delivery

Check that the design rationale is clear, signatures and examples match the
proposed API, validation outcomes are unambiguous, and every functional
requirement has a verification scenario. Validate metadata, links, table of
contents, and feature documentation. Keep implementation checklist items
open until evidence supports completion.
