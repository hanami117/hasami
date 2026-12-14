#!/usr/bin/env bash
# Runs the encode benchmark through the real export code and appends one JSON line per case to
# target/bench/results-LABEL.jsonl. Generated media only (make-media.sh), scratch XDG folders,
# no network. Usage: run.sh LABEL [CASE_REGEX]
# Extra env passed through to the export: HASAMI_ENCODE_* toggles (see core/src/jobs.rs).
set -euo pipefail
cd "$(dirname "$0")/../.."
label=${1:?usage: run.sh LABEL [CASE_REGEX]}
only=${2:-.}
bench=$PWD/target/bench
media=$bench/media
scripts/bench/make-media.sh "$media" >/dev/null
cargo build --release -q -p hasami-core --example encode_bench
bin=target/release/examples/encode_bench
mkdir -p "$bench/scratch"; scratch=$(mktemp -d "$bench/scratch/run.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
export HASAMI_TEST_INSTANCE=1 HASAMI_OFFLINE=1 HASAMI_CTL_SOCKET=$scratch/ctl.sock
export XDG_CONFIG_HOME=$scratch/config XDG_DATA_HOME=$scratch/data XDG_CACHE_HOME=$scratch/cache XDG_STATE_HOME=$scratch/state
results=$bench/results-$label.jsonl
k4=$media/src-4k-hevc10.mkv
hd=$media/src-1080p-h264.mp4
cases=(
  "4k-vp9|$k4|discord-free|vp9"
  "4k-x264|$k4|discord-free|x264"
  "4k-x265|$k4|discord-free|x265"
  "4k-svtav1|$k4|discord-free|svtav1:mp4"
  "1080p-vp9|$hd|discord-free|vp9"
  "1080p-x264|$hd|discord-free|x264"
  "1080p-x265|$hd|discord-free|x265"
  "1080p-svtav1|$hd|discord-free|svtav1:mp4"
  "4k-10clips-gif|$k4|4chan-gif|vp9|--clips 10 --clip-len 30 --clip-step 3"
  "1080p-fits-x264|$media/src-1080p-fits.mp4|discord-free|x264"
)
for c in "${cases[@]}"; do
  IFS='|' read -r name src target format extra <<<"$c"
  [[ $name =~ $only ]] || continue
  echo "== $label $name (load $(cut -d' ' -f1 /proc/loadavg))" >&2
  # shellcheck disable=SC2086
  "$bin" --case "$name" --src "$src" --target "$target" --format "$format" --out "$scratch/out-$name" $extra \
    | tee -a "$results"
  rm -rf "$scratch/out-$name"
done
