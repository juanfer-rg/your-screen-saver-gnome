#!/bin/sh
# Runs each style for a while (full screen, closes by itself) and prints the
# average GPU busy % (AMD sysfs when available), the CPU % of the main
# (rendering) thread and of the other threads (mostly decoding), and
# the frame rate the engine logs. Usage: scripts/perf-check.sh [style...]
# Needs a release build and GSETTINGS_SCHEMA_DIR (see `make perf-check`).
set -u
BIN=${BIN:-./target/release/your-screen-saver}
SECONDS_PER_STYLE=${SECONDS_PER_STYLE:-90}
WARMUP=${WARMUP:-6}
STYLES=${*:-classic ken_burns floating tunnel cube masonry photo_wall shifting_tiles vintage_prints sliding_panels windows_photos}
GPU=$(ls /sys/class/drm/card*/device/gpu_busy_percent 2>/dev/null | head -1)
LOG=$(mktemp)
trap 'rm -f "$LOG"' EXIT
printf '%-16s %5s %6s %7s %s\n' style gpu% main% decode% fps
for style in $STYLES; do
    RUST_LOG=${RUST_LOG:-info,yourscreensaver::saver::player=debug} \
        "$BIN" preview --style "$style" --cycles 1 --seconds "$SECONDS_PER_STYLE" >"$LOG" 2>&1 &
    pid=$!
    sleep "$WARMUP"
    main0=$(awk '{print $14+$15}' /proc/$pid/task/$pid/stat 2>/dev/null || echo 0)
    ticks0=$(awk '{print $14+$15}' /proc/$pid/stat 2>/dev/null || echo 0)
    gsum=0; n=0
    end=$((SECONDS_PER_STYLE - WARMUP - 2))
    i=0
    while [ $i -lt $end ]; do
        [ -n "$GPU" ] && gsum=$((gsum + $(cat "$GPU")))
        n=$((n + 1)); i=$((i + 1)); sleep 1
    done
    main1=$(awk '{print $14+$15}' /proc/$pid/task/$pid/stat 2>/dev/null || echo 0)
    ticks1=$(awk '{print $14+$15}' /proc/$pid/stat 2>/dev/null || echo 0)
    wait $pid
    hz=$(getconf CLK_TCK)
    main=$(( (main1 - main0) * 100 / hz / n ))
    other=$(( (ticks1 - ticks0 - main1 + main0) * 100 / hz / n ))
    gpu=$([ -n "$GPU" ] && echo $((gsum / n)) || echo "-")
    fps=$(grep -oE '[0-9.]+ fps, longest frame [0-9.]+ ms' "$LOG" | tail -n +2 |
        awk '{f+=$1; if ($5>m) m=$5; c++} END {if (c) printf "%.1f fps, worst %.1f ms", f/c, m}')
    printf '%-16s %5s %6s %7s %s\n' "$style" "$gpu" "$main" "$other" "$fps"
done
