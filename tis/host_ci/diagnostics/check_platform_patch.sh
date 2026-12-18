#!/usr/bin/env bash
# 固定したplatform sourceへのpatch適用、Mixerの二重音声、AACのPCM順をホストで検証する。
set -euo pipefail
if (( $# > 1 )) || [[ -n "${1:-}" && "$1" != "--skip-aac-decode" ]]; then
    echo "usage: $0 [--skip-aac-decode]" >&2
    exit 2
fi
repo=$(pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
revision=c2d9d7b479e84a27c09468a41e39d7c6c58ae748
aac=media/codec2/components/aac
for path in media/libstagefright/MediaSync.cpp media/libstagefright/include/media/stagefright/MediaSync.h \
            "$aac/Android.bp" media/codec2/fuzzer/Android.bp "$aac/C2SoftAacDec.cpp" "$aac/C2SoftAacDec.h" \
            "$aac/DrcPresModeWrap.cpp" "$aac/DrcPresModeWrap.h" \
            include/private/media/AudioTrackShared.h media/libaudioclient/AudioTrackShared.cpp \
            media/libaudioprocessing/include/media/BufferProviders.h \
            media/libaudioprocessing/BufferProviders.cpp \
            services/audioflinger/IAfTrack.h services/audioflinger/PlaybackTracks.h \
            services/audioflinger/Threads.cpp services/audioflinger/Tracks.cpp; do
    mkdir -p "$work/$(dirname "$path")"
    curl --fail --location --retry 2 "https://raw.githubusercontent.com/LineageOS/android_frameworks_av/$revision/$path" -o "$work/$path"
done
git -C "$work" init -q
git -C "$work" add .
git -C "$work" -c user.name=CI -c user.email=ci@example.invalid commit -qm baseline
patch_dir="$repo/tis/platform_patches/lineage-22.1"
git -C "$work" apply --check "$patch_dir/frameworks_av_mediasync_diagnostics.patch"
git -C "$work" apply "$patch_dir/frameworks_av_mediasync_first_output.patch"
git -C "$work" apply --check "$patch_dir/frameworks_av_mediasync_diagnostics.patch"
git -C "$work" apply "$patch_dir/frameworks_av_mediasync_diagnostics.patch"
git -C "$work" apply --check "$patch_dir/frameworks_av_pcm_mixer_dual_mono.patch"
git -C "$work" apply "$patch_dir/frameworks_av_pcm_mixer_dual_mono.patch"
git -C "$work" diff --check

python3 - "$work" <<'PY'
from pathlib import Path
import sys

root = Path(sys.argv[1])
audioprocessing = root / "media/libaudioprocessing"
providers = (audioprocessing / "include/media/BufferProviders.h").read_text()
implementation = (audioprocessing / "BufferProviders.cpp").read_text()
tracks = (root / "services/audioflinger/Tracks.cpp").read_text()


def between(source, first, last):
    start = source.index(first)
    return source[start:source.index(last, start)]


# 固定ソースから検査対象の宣言・定義だけをコンパイルし、Android境界はテスト側で供給する。
parts = [
    between(providers, "class PassthruBufferProvider", "// DownmixerBufferProvider"),
    between(implementation, "CopyBufferProvider::CopyBufferProvider", "DownmixerBufferProvider::"),
    between(tracks, "class DualMonoBufferProvider", "using ::android::aidl_utils"),
    between(tracks, "Track::~Track()", "status_t Track::initCheck()"),
    between(tracks, "status_t Track::getNextBuffer(", "// TODO: compensate for time shift"),
    between(tracks, "status_t Track::getDualMonoMode(", "status_t Track::getAudioDescriptionMixLevel("),
]
for name, source in zip(("providers", "copy", "dual_mono", "track_destructor", "track_buffer", "track_mixer"), parts):
    (root / (name + ".inc")).write_text(source)
PY
"${CXX:-c++}" -std=c++17 -Wall -Wextra -Werror -I "$work" \
    "$repo/tis/host_ci/diagnostics/test_dual_mono_buffer_provider.cpp" -o "$work/test_dual_mono_buffer_provider"
"$work/test_dual_mono_buffer_provider"

fdk_revision=52095a61ef8bda4beb5eb1861ff81c117681c9c9
curl --fail --location --retry 2 \
    "https://codeload.github.com/LineageOS/android_external_aac/tar.gz/$fdk_revision" \
    --output "$work/fdk.tar.gz"
mkdir -p "$work/fdk"
tar -xzf "$work/fdk.tar.gz" -C "$work/fdk" --strip-components=1
"${CXX:-c++}" -std=c++17 -Wall -Wextra -Werror \
    -I "$work/$aac" -I "$work/fdk/libAACdec/include" -I "$work/fdk/libSYS/include" \
    "$repo/tis/host_ci/diagnostics/test_aac_output_channel_order.cpp" -o "$work/test_aac_output_channel_order"
"$work/test_aac_output_channel_order"

if [[ "${1:-}" == "--skip-aac-decode" ]]; then
    echo "AAC実復号の入力に変更なし: 実復号のみ省略"
else
    python3 "$repo/tis/host_ci/diagnostics/codec2_aac/run.py" "$work" "$work/fdk" "$work"
fi
