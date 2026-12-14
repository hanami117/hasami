#!/usr/bin/env bash
# Generates the benchmark sources (generated media only, nothing downloaded):
#   src-4k-hevc10.mkv   3840×2160 30 fps, 60 s, HEVC Main10 (NVENC if present, else x265), AAC
#   src-1080p-h264.mp4  1920×1080 60 fps, 60 s, H.264 (x264), AAC
#   src-1080p-fits.mp4  1920×1080 30 fps, 10 s, H.264 + AAC that already fits Discord 10 MB
# Picture: a zooming Mandelbrot (fine detail, steady motion) with a moving testsrc2 panel
# (sharp edges, text) and light film grain, so encoders have real work to do.
# Usage: make-media.sh OUT_DIR
set -euo pipefail
out=${1:?usage: make-media.sh OUT_DIR}
mkdir -p "$out"
ff=(ffmpeg -hide_banner -loglevel error -nostdin -y)

graph() { # W H FPS
  local w=$1 h=$2 r=$3 pw=$(( $1 / 3 )) ph=$(( $2 / 3 ))
  echo "mandelbrot=s=$((w/4))x$((h/4)):r=$r:maxiter=300:start_scale=3:end_scale=0.02:end_pts=60,scale=${w}:${h}:flags=bicubic,format=yuv420p[m];\
testsrc2=s=${pw}x${ph}:r=$r,format=yuv420p[t];\
[m][t]overlay=x='(W-w)*(0.5+0.45*sin(t*0.7))':y='(H-h)*(0.5+0.45*cos(t*0.5))',noise=alls=6:allf=t+u[v];\
sine=f=220:r=48000:beep_factor=4,volume=0.4[s];anoisesrc=r=48000:c=pink:a=0.08[n];[s][n]amix=inputs=2:normalize=0,aformat=channel_layouts=stereo[a]"
}

if [ ! -s "$out/src-4k-hevc10.mkv" ]; then
  if ffmpeg -hide_banner -encoders 2>/dev/null | grep -q hevc_nvenc && \
     "${ff[@]}" -f lavfi -i testsrc2=s=256x256:d=0.1 -c:v hevc_nvenc -f null - 2>/dev/null; then
    venc=(-c:v hevc_nvenc -profile:v main10 -preset p5 -rc vbr -b:v 30M -maxrate 45M -bufsize 60M)
  else
    venc=(-c:v libx265 -preset fast -crf 18 -profile:v main10)
  fi
  "${ff[@]}" -filter_complex "$(graph 3840 2160 30)" -map '[v]' -map '[a]' -t 60 \
    -pix_fmt p010le "${venc[@]}" -c:a aac -b:a 192k "$out/src-4k-hevc10.mkv.tmp.mkv"
  mv "$out/src-4k-hevc10.mkv.tmp.mkv" "$out/src-4k-hevc10.mkv"
fi
if [ ! -s "$out/src-1080p-h264.mp4" ]; then
  "${ff[@]}" -filter_complex "$(graph 1920 1080 60)" -map '[v]' -map '[a]' -t 60 \
    -c:v libx264 -preset veryfast -crf 18 -pix_fmt yuv420p -c:a aac -b:a 192k "$out/src-1080p-h264.mp4.tmp.mp4"
  mv "$out/src-1080p-h264.mp4.tmp.mp4" "$out/src-1080p-h264.mp4"
fi
if [ ! -s "$out/src-1080p-fits.mp4" ]; then
  # A 10 s phone-like clip that already fits Discord's 10 MB as H.264 + AAC.
  "${ff[@]}" -filter_complex "$(graph 1920 1080 30)" -map '[v]' -map '[a]' -t 10 \
    -c:v libx264 -preset veryfast -b:v 5M -maxrate 6M -bufsize 10M -pix_fmt yuv420p -c:a aac -b:a 128k \
    -movflags +faststart "$out/src-1080p-fits.mp4.tmp.mp4"
  mv "$out/src-1080p-fits.mp4.tmp.mp4" "$out/src-1080p-fits.mp4"
fi
for f in "$out"/src-*; do ffprobe -v error -show_entries stream=codec_name,width,height,pix_fmt,r_frame_rate:format=duration,size -of compact "$f"; done
