#!/usr/bin/env bash
# 固定したplatform sourceへのpatch適用と、AACのPCM順をホストで検証する。
set -euo pipefail
repo=$(pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
revision=c2d9d7b479e84a27c09468a41e39d7c6c58ae748
aac=media/codec2/components/aac
for path in media/libstagefright/MediaSync.cpp media/libstagefright/include/media/stagefright/MediaSync.h \
            "$aac/C2SoftAacDec.cpp" "$aac/C2SoftAacDec.h" \
            "$aac/DrcPresModeWrap.cpp" "$aac/DrcPresModeWrap.h" \
            include/private/media/AudioTrackShared.h media/libaudioclient/AudioTrackShared.cpp \
            media/libaudioprocessing/include/media/BufferProviders.h \
            media/libaudioprocessing/tests/mixerops_tests.cpp \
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

python3 "$repo/tis/host_ci/diagnostics/codec2_aac/run.py" "$work" "$work/fdk" "$work"
