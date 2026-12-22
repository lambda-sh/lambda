---
name: tutorial-authoring
description: Use when creating or revising step-by-step tutorials in `docs/tutorials/`. This skill applies Lambda's required metadata, instructional structure, tone, code-snippet rules, and validation expectations for tutorial documents.
---

# Tutorial Authoring

Use this skill for tutorial documents that teach a discrete task in the
repository. It includes the long-lived documentation rules that tutorials
inherit, plus the additional section and narrative requirements specific to
`docs/tutorials/`.

## When To Use

- New tutorials in `docs/tutorials/`.
- Revisions to existing tutorials that change structure, examples, or prose.
- Documentation tasks that teach a step-by-step workflow with validation and
  exercises.
- Do not use this skill for generic guides, specs, or roadmaps outside
  `docs/tutorials/`.

## Workflow

1. Place the file correctly.
   Tutorials belong in `docs/tutorials/` and should use kebab-case file names.
   Include the `tutorial` tag in the metadata.
2. Add the required metadata header.
   Tutorials use the same YAML front matter fields as other long-lived docs:
   `title`, `document_id`, `status`, `created`, `last_updated`, `version`,
   `engine_workspace_version`, `wgpu_version`, `shader_backend_default`,
   `winit_version`, `repo_commit`, `owners`, `reviewers`, and `tags`.
3. Build the required section layout.
   Tutorials should include a table of contents and these sections:
   `Goals`, `Overview`, `Prerequisites`, `Implementation Steps`,
   `Validation`, `Notes`, `Conclusion`, `Exercises`, and `Changelog`.
4. Write implementation steps using a problem-driven instructional narrative.
   Introduce the concrete problem the reader encounters at the current stage
   of the implementation and explain its consequence. Connect the problem to
   the result of the previous step when applicable. Explain why the chosen
   Lambda API or design solves it, then direct the reader through the code.
   After each code block, describe the resulting behavior, why it solves the
   problem, and how it prepares the reader for the next operation. For steps
   containing multiple code blocks, use the intervening prose to connect the
   result of one operation to the reason for the next.
5. Keep the instructional tone precise.
   Teach through the reader's implementation decisions and observable
   results. Introduce technical concepts when the task requires them and use
   concrete examples, values, or failure cases when they illustrate the
   problem. Prefer direct imperative instructions. Limited second-person
   phrasing is acceptable when it improves the instruction.
6. Keep terminology and examples consistent.
   Define acronyms on first use, use terms such as `GPU`, `CPU`, `wgpu`,
   `bind group`, and `pipeline layout` consistently, and refer to identifiers
   with backticks.
7. Keep code snippets minimal and repository-aligned.
   Match repository style: 2-space indentation, line width near 80 columns,
   explicit return statements, and no abbreviations or acronyms in code
   identifiers. Prefer workspace-relative file paths in prose and examples.
8. Update maintenance metadata on substantive edits.
   Update `last_updated`, bump `version` semantically, set `repo_commit` to
   `HEAD`, and maintain the `Changelog`.

## Required Style Rules

- Use clear, direct, neutral language.
- Prefer active voice and present tense.
- Begin the overview with the practical problem or behavior that motivates
  the tutorial and explain the outcome the reader will build.
- Explain the consequences of an implementation choice in the context of the
  current example. Connect data flow, concepts, and API calls to the behavior
  they produce. Avoid sequences of disconnected definitions or statements
  that merely repeat the code.
- Make validation a continuation of the implementation. Explain what to
  observe and how the observation demonstrates the solution. Keep goals,
  prerequisites, constraints, commands, and exercises concise and actionable.
- Avoid conversational filler, rhetorical questions, emojis, marketing claims,
  speculation, and AI authorship references.
- Use RFC-2119 keywords in `Notes` when the content is normative.
- Do not include commentary about internal process documents or guideline
  updates.

## Example of Problem-Driven Instruction

Consider what happens when rendering our triangle in an 800 × 600 window.
If we pass the vertex positions directly into clip space, the horizontal and
vertical axes scale differently. Resizing the window can therefore distort
the triangle.

To solve this, establish a consistent relationship between world units and
screen pixels. Use `Camera2DBuilder` to create an orthographic camera whose
zoom depends on the shorter physical viewport dimension.

```rust
pub fn fitted_camera(viewport: &Viewport) -> Result<Camera2D, Camera2DError> {
  let zoom = viewport.width.min(viewport.height) as f32 * 0.5;
  return Camera2DBuilder::new().with_zoom(zoom).build(viewport);
}
```

For an 800 × 600 viewport, the calculation produces a zoom of 300 physical
pixels per world unit. Resizing to 600 × 800 produces the same zoom, allowing
the triangle to maintain its proportions in either orientation. The next
step supplies the camera's view-projection matrix to the vertex shader.

## Validation Checklist

- The tutorial lives under `docs/tutorials/` with a kebab-case file name.
- Metadata header and `tutorial` tag are present.
- A table of contents is present.
- All required sections are present and ordered clearly.
- The overview establishes the problem and expected result.
- Each implementation step connects a concrete need to the proposed solution,
  explains why the reader should use it before the code, and describes its
  observable result afterward.
- The narrative builds on prior steps and explains why each API or design
  choice matters in the example.
- Code snippets are minimal, buildable, and repository-aligned.
- `Validation` contains exact commands and expected behavior.
- `Exercises` contains 5 to 7 focused follow-up tasks.
