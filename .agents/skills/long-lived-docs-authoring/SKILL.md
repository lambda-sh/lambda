---
name: long-lived-docs-authoring
description: Apply Lambda's shared metadata, structure, style, and maintenance rules when drafting or revising durable repository documentation, including specifications, roadmaps, guides, and feature docs. Use specification-authoring for technical specification design and tutorial-authoring for tutorials.
---

# Long Lived Docs Authoring

Use this skill for durable Markdown documents that are meant to stay in the
repository and be maintained over time. The goal is to apply Lambda's
documentation metadata, tone, and maintenance rules without keeping those
details in the main task prompt.

## When To Use

- New or updated specifications in `docs/specs/`, in conjunction with
  `specification-authoring` for their technical content.
- Roadmaps, plans, feature documents, and other durable docs in `docs/`.
- Documentation changes that need YAML front matter, changelog discipline,
  and repository-specific style constraints.
- Do not use this skill for tutorials in `docs/tutorials/`.
- Do not use this skill for Rustdoc-only work.

## Workflow

1. Identify the document type and location.
   Use `docs/specs/_spec-template.md` for new specifications instead of
   starting from another spec. Consult
   `.agents/skills/specification-authoring/SKILL.md` for specification design
   and `.agents/skills/implementation-planning/SKILL.md` when developing a
   companion implementation plan.
2. Add or preserve the metadata header.
   Long-lived docs require YAML front matter with these fields:
   `title`, `document_id`, `status`, `created`, `last_updated`, `version`,
   `engine_workspace_version`, `wgpu_version`, `shader_backend_default`,
   `winit_version`, `repo_commit`, `owners`, `reviewers`, and `tags`.
   Populate the current workspace and dependency versions from `Cargo.toml`,
   `crates/lambda-rs/Cargo.toml`, and
   `crates/lambda-rs-platform/Cargo.toml`. Consult `Cargo.lock` for resolved
   versions where necessary. Determine the default shader backend from the
   platform crate's feature definitions. Preserve the document's original
   creation date and stable identifier on edits.
3. Structure the document for maintenance.
   Keep sections short, scannable, and diff-friendly. Specifications should
   include a table of contents. Use stable headings and avoid unnecessary
   renames. Align Markdown table columns in the source, including their
   header, separator, and data rows.
4. Apply repository documentation style.
   Use clear, direct, neutral language in active voice. Prefer present tense.
   Avoid conversational phrasing, rhetorical questions, marketing language,
   speculation, emojis, exclamation-based emphasis, and AI authorship
   references.
5. Use consistent technical terminology.
   Define unfamiliar or domain-specific acronyms on first use. Use familiar
   technical acronyms such as API directly. Prefer American English.
   Refer to crates by name, such as `lambda-rs` and `lambda-rs-platform`.
   Wrap code identifiers in backticks.
6. Keep examples minimal and buildable.
   Use concise Rust sketches when proposing APIs. Mirror the repository's
   existing builder and command patterns. Use ASCII diagrams only and do not
   embed binaries.
7. Maintain the feature catalog when applicable.
   For `docs/features.md`, follow `AGENTS.md`. List umbrella features
   before their constituent granular features, including the owning crate,
   debug/release defaults, behavior, and runtime cost. Keep demo-only
   features and forwarding aliases in demo documentation.
   Maintain `docs/environment-variables.md` when a Lambda Rust crate
   introduces, changes, or removes environment-based configuration. Group
   entries by owning crate and, where appropriate, by feature. Use tables
   for variable names, accepted values, defaults, and purposes. Describe
   read/write timing, precedence, invalid-value handling, and availability
   alongside the tables. Verify claims against the implementation. Keep
   proposed variables in their specification until they are implemented.
8. Update maintenance metadata on substantive edits.
   Update `last_updated`, bump `version` semantically, set `repo_commit` to
   `HEAD`, and append or update the `Changelog` section.

## Required Style Rules

- Use RFC-2119 keywords when the content is normative.
- Explain why architectural decisions and constraints matter. Use concise
  `Rationale` bullets or focused prose alongside the associated design.
- Keep bullets short when possible.
- Avoid filler sentences and meta commentary such as "this aims to".
- Do not make unscoped promises such as "we will add" without a linked issue.

## Validation Checklist

- Metadata header is present and complete.
- Dependency and engine metadata reflect the repository at the update.
- The file uses stable headings, short sections, and aligned tables.
- The tone is professional, direct, and repository-aligned.
- Unfamiliar and domain-specific acronyms are defined on first use.
- Code snippets are minimal and stylistically consistent with the repository.
- `last_updated`, `version`, `repo_commit`, and `Changelog` are updated for
  substantive edits.
