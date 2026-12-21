---
name: implementation-planning
description: Create or revise an implementation plan for a Lambda specification or feature, with small dependency-ordered changes, targeted verification, and progress tracking. Use when planning development or preparing a plan for execution.
---

# Implementation Planning

Turn the approved or proposed technical contract into independently
implementable, verifiable steps. Apply the architecture and development
rules from `AGENTS.md`.

## Establish scope

- Read the specification, tracking issue when available, current code,
  feature definitions, and existing tests and demos. Identify dependencies,
  shared prerequisites, compatibility requirements, and unresolved decisions.
- Use the specification as the source of intended behavior. Highlight
  conflicting or incomplete requirements that would prevent reliable
  implementation or verification.

## Store the plan

- Create and maintain local implementation plans in `docs/plans/`. Create
  the directory if needed. Use `<feature>-implementation-plan.md` for new
  plans and update an existing plan in place when revising it.
- Link from the plan to its specification using a relative path. Keep
  plans local to the worktree. Git ignores `docs/plans/`. Do not stage
  or commit plans or link to them from tracked documents or indexes.
- If the user requests another location, follow that request. For a
  separate Lambda workspace document, use the available workspace
  document tools and link to the repository specification. Apply
  `long-lived-docs-authoring` to durable repository Markdown.

## Plan verifiable steps

Decompose the work into the smallest logically complete changes that can
be implemented and tested independently. Reuse existing code and tests
where they support the requirement. Order steps by dependency. Keep the
workspace buildable with each completed step and identify independently
deliverable improvements where possible.

Record the following information for each step.

- A stable step number, implementation objective, and current status.
- The specification requirement or behavior it satisfies, relevant files,
  and prerequisite steps.
- The verification command or manual procedure, including Cargo features
  and prerequisites where relevant.
- The expected result, including meaningful assertions or observable
  behavior, so an agent can determine whether the step passed.
- A place to record actual verification results and the step's Git commit
  identifier.

For example, a registration step can implement duplicate-name validation
and verify that registration returns the specified error while leaving
previous definitions intact. A dependent lookup step can then rely on
those validated definitions.

Plan for documentation, public API examples, feature catalog updates,
automated tests, compatibility tests, and relevant platform checks as the
feature requires. Consult `feature-verification` for test selection and a
final regression pass.

## Completion and tracking

Define completion in terms of the specified verification. A failed check,
unexpectedly skipped check, or test filter that runs zero intended tests
leaves that check open. Investigate failures and distinguish implementation
defects, incorrect test expectations, and unavailable prerequisites.

Require a separate Git commit for each step with repository changes,
including new files, after its required verification passes and before the
next step begins. Record the commit identifier in the plan and mark the step
complete only after verification and the commit succeed. For verification-only
steps, record the commit identifiers of the changes that were verified.

Keep the plan current during execution. When a required check cannot be
performed, identify the affected requirement, the missing prerequisite, and
the verification still needed.
Record a deferral only when the user authorizes proceeding with that
remaining check.

Before delivery, verify that dependencies are ordered, each step has
concrete verification and applicable commit requirements, and the complete
plan covers the specification's functional and verification requirements.
