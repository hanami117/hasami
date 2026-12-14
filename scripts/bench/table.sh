#!/usr/bin/env bash
# Markdown table from results files: table.sh target/bench/results-LABEL.jsonl…
# Per case: wall time, CPU% (all cores = 1200% on 12 threads), size vs limit (worst output),
# encodes per output (first passes not counted), VMAF (mean over outputs).
set -euo pipefail
echo "| run | case | wall s | CPU % | size / limit | encodes | VMAF |"
echo "|---|---|---:|---:|---:|---:|---:|"
for f in "$@"; do
  run=$(basename "$f" .jsonl); run=${run#results-}
  jq -r --arg run "$run" 'select(.error == null) |
    [ $run, .case, (.wall*10|round/10), (.cpu_pct|round),
      ((.outputs | map(.bytes) | max) / .limit * 1000 | round / 10 | tostring + " %"),
      (.outputs | map(.attempts) | add / length * 10 | round / 10),
      (.outputs | map(.vmaf // empty) | if length > 0 then add / length * 10 | round / 10 else "–" end)
    ] | "| " + (map(tostring) | join(" | ")) + " |"' "$f"
done
