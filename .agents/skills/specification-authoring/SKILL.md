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

## Combine design rationale with an engineering contract

Use **design rationale** for the repository specification by default. Start
with a concrete problem. For each design decision, explain the constraint,
the choice and its consequences for callers or maintainers. Keep the
reason next to the decision. Use a worked example when it clarifies a
trade-off. Follow an explicit user preference for a different style.

Use **engineering contract** language wherever the specification defines
API requirements, validation or acceptance criteria. State who MUST do
what, under which conditions, and what a caller can observe. Keep these
rules explicit even when the surrounding section explains a trade-off.

- For API requirements, specify signatures, units, ownership, defaults
  and guarantees. Separate illustrative values from required defaults.
- For validation, identify the enforcing layer, when it checks the rule,
  failure details, effects on state and the caller's recovery options.
- For acceptance, map each checklist item to a test layer, scenario and
  expected result. Identify the evidence needed to close the item.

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
- Use a table in `Cargo Features` for the exact features introduced,
  changed, or directly relied on by the proposed behavior. Include owning
  crates, build defaults, gated behavior, umbrella relationships, and
  expected runtime cost. Explain the feature's role within the design and
  identify whether it is new, changed, or existing. List every applicable
  flag in this section. Keep shared backend features outside the table
  unless they directly control the specified functionality. Update
  `docs/features.md` for affected library features.
- Include both `Cargo Features` and `Environment Variables` sections and
  entries for them in the table of contents. Use `None.` for a section with
  no applicable settings.
- Use a table in `Environment Variables` for variables introduced, changed,
  or directly relied on by the specified behavior. Include the owning crate,
  exact name or naming convention, status, purpose, accepted values, and default.
  Explain unset or invalid input, precedence, read/write timing, and applicable
  Cargo features, build types, or platforms. Document shared test settings
  in Verification and Testing only when a verification procedure needs them.
  Check `docs/environment-variables.md` for overlap and naming. Require
  catalog updates in the same implementation change for added, changed, or
  removed settings. Keep proposed settings in the specification until
  implemented. Keep environment settings managed exclusively by external
  dependencies or repository tooling in their relevant documentation.
- Analyze performance-sensitive paths using relevant workload sizes,
  algorithmic complexity, memory use, and allocation behavior. Explain
  trade-offs. Identify claims requiring benchmarks and distinguish estimates
  from measured results.

## Prepare three review drafts for every new specification

For each new specification, produce all three complete Markdown drafts
from the same technical decisions. Keep them separate from the combined
repository version. A summary or sample passage alone is insufficient.

- `design-rationale.md` explains constraints, decisions, alternatives and
  consequences throughout the document.
- `engineering-contract.md` leads with obligations, invariants, defaults
  and observable outcomes.
- `developer-guide.md` addresses the developer directly. Walk through
  adoption, normal use and recovery with the same examples and guarantees.

Save all three under the Git-ignored directory
`docs/plans/spec-drafts/<subsystem>/<spec-name>/`. Adjust relative links
for their location. Only the selected specification belongs under
`docs/specs/` and in its index. Keep review copies out of tracked links
and commits.

Check all three against the repository version for the same scope, API
signatures, defaults, feature gates, examples, validation rules, acceptance
criteria and verification scenarios. Resolve any differences in behavior
or requirement strength before delivery.

Link each full draft and preview the same passage from all three with
clear style labels so the user can compare them directly. Keep the
combined version as the default without requiring a selection. For
later edits to an existing specification, revise the selected copy unless
the user requests another comparison.

## Define verification

Make each functional requirement independently verifiable. Use the
requirements checklist for implementation evidence and map its requirements
to focused test scenarios, expected outcomes, and test layers in the
verification section. Consult
`.agents/skills/feature-verification/SKILL.md` to choose meaningful coverage
and relevant feature configurations.

Cover important failure modes and existing caller behavior. Identify manual
or platform-specific checks and any limitations of the proposed automated
tests. Include verification of affected environment variables' valid, unset,
and invalid values, precedence, and availability where applicable.

Keep detailed implementation sequencing in a separate plan when requested
or when the specification needs a companion development plan. Use
`.agents/skills/implementation-planning/SKILL.md` for that deliverable.

## Review before delivery

For a new specification, delivery requires three complete, distinct,
readable review drafts, working links and a matched preview in addition
to the repository specification.

Check that the design rationale is clear, signatures and examples match the
proposed API, validation outcomes are unambiguous, and every functional
requirement has a verification scenario. Validate metadata, links, table of
contents, and feature documentation. Keep implementation checklist items
open until evidence supports completion.
Check that both configuration sections exist, list each directly applicable
setting with its purpose and behavior in a table, and account for updates to
the corresponding catalogs. Remove generic settings unrelated to the feature.
