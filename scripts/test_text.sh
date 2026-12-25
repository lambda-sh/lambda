#!/usr/bin/env bash
# Run the engine and platform text suites with a required adapter. A passing
# Cargo invocation can still omit a suite if a feature name or gate changes.
set -euo pipefail

fonts=demos/render/assets/fonts
for directory in "$fonts" "$fonts/fixtures"; do
  (
    cd "$directory"
    if command -v sha256sum >/dev/null; then
      sha256sum -c SHA256SUMS
    else
      shasum -a 256 -c SHA256SUMS
    fi
  )
done

report=$(mktemp)
trap 'rm -f "$report"' EXIT
export LAMBDA_REQUIRE_GPU_ADAPTER=1
"$@" 2>&1 | tee "$report"

# Match completed tests, including the result, so ignored tests cannot count.
required=(
  text::analysis::tests::uses_thai_words_and_japanese_punctuation
  wgpu::gpu::readback::text_atlas_upload_preserves_gutters_and_tracks_transfers
  text_public::markup::produces_the_same_label_and_selection_as_typed_input
  render::text::submission::tests::all_placements_and_overrides_match_their_reference_images
  render::text::recovery::partial_upload_preserves_unwritten_third_page
  render::text::benchmark_tests::text_benchmark_counts_and_pixels_match_the_pinned_workloads
  text_benchmark::comparisons::saved_pairs_separate_confirmed_regressions_from_mismatches
  text_features::downstream_feature_boundaries
)
for test_name in "${required[@]}"; do
  if ! grep -Fq "test $test_name ... ok" "$report"; then
    echo "Missing passing text test $test_name" >&2
    exit 1
  fi
done
