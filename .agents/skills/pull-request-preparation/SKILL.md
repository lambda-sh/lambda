---
name: pull-request-preparation
description: Prepare or create a Lambda pull request using repository templates, the maintainer's established writing style, verified test results, and platform or demo evidence. Use for pull request descriptions and readiness checks.
---

# Pull Request Preparation

Prepare an accurate, reviewable description of the change using
`AGENTS.md` and `.github/PULL_REQUEST_TEMPLATE.md`.

## Inspect the change

- Determine the target branch, actual comparison base, and head. Review
  the complete proposed diff, relevant commits, tracking issues, and
  specification or implementation plan. Identify changes left uncommitted
  that belong to the intended submission.
- Verify the affected crates, API changes, migrations, feature flags,
  documentation, and demos. Review the diff for the repository's coding
  style, comprehensive Rustdoc, and logical spacing.
- Use recent comparable pull requests authored by the maintainer as
  examples when available. Follow their terminology and level of detail
  within the current repository template.
- Check for an existing pull request on the same branch when publication
  is requested.

## Establish verification

Consult `feature-verification` to identify the required checks, including
default and relevant feature builds. Collect actual test commands and
results from the current change. Run missing in-scope checks where possible
and record pending, skipped, or failed checks accurately.

For visual changes, include screenshots or recordings that demonstrate
the implemented behavior, using available capture tools when appropriate.
Include reproducible manual verification steps, the platform and hardware
conditions, and any checks still awaiting verification.

When coverage is available, report its scope and feature configuration so
the reviewer can interpret the results and known gaps.

## Prepare the pull request

Complete the repository's pull request template using the actual changes.

- Summary and intent, related issues, and a concise list of changes.
- Applicable change types and affected crates.
- Checklist entries supported by verification evidence.
- Exact test commands and results, including manual verification steps.
- Screenshots or recordings for visual changes, tested platforms, and
  pending checks or compatibility notes.

Use issue-closing keywords for work that satisfies the issue's acceptance
criteria and relationship links for partial or related work. Verify links
and examples. Preserve existing reviewer context when updating a PR.

For descriptions or readiness checks, deliver the prepared material. When
the user requests publication, verify that the intended branch and commits
are present on the remote, and create or update the appropriate PR. Use a
draft PR by default unless the user requests otherwise. Confirm the
published PR's title, state, target branch, and link.
