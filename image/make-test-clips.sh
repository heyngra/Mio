#!/bin/bash
set -euo pipefail

OUT="${1:?usage: make-test-clips.sh OUT_DIR}"
FONT="${FONT:-/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf}"
mkdir -p "$OUT/demo"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

ffmpeg -v error -y -f lavfi -i "testsrc2=size=1920x1080:rate=30" \
    -t 20 -c:v libx264 -preset veryfast -crf 32 -pix_fmt yuv420p -g 30 "$OUT/testclip-1080p30.mp4"
ffmpeg -v error -y -f lavfi -i "testsrc2=size=640x360:rate=24" \
    -t 10 -c:v libx264 -preset veryfast -crf 28 -pix_fmt yuv420p "$OUT/testclip-small.mp4"

cat >"$tmp/subs.ass" <<'ASS'
[Script Info]
ScriptType: v4.00+
PlayResX: 1280
PlayResY: 720

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,DejaVu Sans,44,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,3,1,2,40,40,40,1
Style: Sign,DejaVu Sans,60,&H0000FFFF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,3,1,8,40,40,40,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:02.00,0:00:08.00,Default,,0,0,0,,English subtitle one (styled ASS)
Dialogue: 0,0:00:12.00,0:00:30.00,Default,,0,0,0,,{\an8\c&H00FFFF&}Opening line with {\b1}bold{\b0} and {\i1}italic{\i0}
Dialogue: 0,0:00:42.00,0:00:60.00,Default,,0,0,0,,Part A subtitle
Dialogue: 0,0:00:05.00,0:00:25.00,Sign,,0,0,0,,SIGN
ASS
cat >"$tmp/subs2.srt" <<'SRT'
1
00:00:03,000 --> 00:00:09,000
Second track: plain SRT subtitle

2
00:00:45,000 --> 00:00:70,000
Second track: part A
SRT
sed -i 's/00:00:70,000/00:01:10,000/' "$tmp/subs2.srt"
cat >"$tmp/chapters.txt" <<'META'
;FFMETADATA1
[CHAPTER]
TIMEBASE=1/1000
START=0
END=10000
title=Prologue
[CHAPTER]
TIMEBASE=1/1000
START=10000
END=40000
title=Opening
[CHAPTER]
TIMEBASE=1/1000
START=40000
END=90000
title=Part A
META

ffmpeg -v error -y \
    -f lavfi -i "testsrc2=size=854x480:rate=24:duration=90" \
    -f lavfi -i "sine=frequency=440:duration=90" \
    -f lavfi -i "sine=frequency=880:duration=90" \
    -i "$tmp/subs.ass" -i "$tmp/subs2.srt" -i "$tmp/chapters.txt" \
    -map 0:v -map 1:a -map 2:a -map 3 -map 4 -map_metadata 5 -map_chapters 5 \
    -c:v libx264 -preset veryfast -crf 38 -pix_fmt yuv420p -g 48 -c:a aac -b:a 64k -c:s copy \
    -metadata:s:a:0 language=eng -metadata:s:a:0 title="Tone A" \
    -metadata:s:a:1 language=jpn -metadata:s:a:1 title="Tone B" \
    -metadata:s:s:0 language=eng -metadata:s:s:0 title="English (ASS, embedded font)" \
    -metadata:s:s:1 language=spa -metadata:s:s:1 title="Plain SRT" \
    -attach "$FONT" -metadata:s:t mimetype=application/x-truetype-font \
    "$tmp/demo.mkv"

for n in 01 02 03; do
    cp "$tmp/demo.mkv" "$OUT/demo/[OSGroup] Demo Show - $n [480p].mkv"
done
cp "$tmp/demo.mkv" "$OUT/demo-tracks.mkv"
ls -l "$OUT" "$OUT/demo"
