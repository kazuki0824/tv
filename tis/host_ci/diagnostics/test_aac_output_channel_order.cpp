#include <array>
#include <cassert>

#include "AacOutputChannelOrder.h"

int main() {
    // ASC 118004cc000000110003ac5498 を固定版FDKで復号したときの上方前3 SCE。
    // FDKは中央、左、右の順を返す。連続する2フレームの値で並べ替えを識別する。
    AUDIO_CHANNEL_TYPE types[] = {ACT_FRONT_TOP, ACT_FRONT_TOP, ACT_FRONT_TOP};
    UCHAR indices[] = {0, 1, 2};
    CStreamInfo streamInfo{};
    streamInfo.numChannels = 3;
    streamInfo.pChannelType = types;
    streamInfo.pChannelIndices = indices;

    std::array<INT_PCM, 6> pcm{440, 880, 1320, 441, 881, 1321};
    const auto order = android::getAacOutputChannelOrder(streamInfo);
    order.apply(pcm.data(), pcm.size(), streamInfo.numChannels);
    const std::array<INT_PCM, 6> expectedPcm{880, 440, 1320, 881, 441, 1321};
    assert(order.mask == 0x1c000);
    assert(pcm == expectedPcm);
}
