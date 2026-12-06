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

    // 配置の更新後も、遅延しているworkはそのwork自身の順序で取り出す。
    AUDIO_CHANNEL_TYPE layout[] = {ACT_FRONT, ACT_FRONT, ACT_BACK, ACT_BACK};
    UCHAR layoutIndices[] = {0, 1, 0, 1};
    streamInfo.numChannels = 4;
    streamInfo.pChannelType = layout;
    streamInfo.pChannelIndices = layoutIndices;
    const auto previous = android::getAacOutputChannelOrder(streamInfo);
    for (int i = 0; i < 4; ++i) {
        layout[i] = ACT_FRONT;
        layoutIndices[i] = i;
    }
    const auto current = android::getAacOutputChannelOrder(streamInfo);
    std::array<INT_PCM, 4> oldPcm{100, 200, 300, 400};
    auto newPcm = oldPcm;
    previous.apply(oldPcm.data(), oldPcm.size(), streamInfo.numChannels);
    current.apply(newPcm.data(), newPcm.size(), streamInfo.numChannels);
    assert(previous.mask == 0xcc);
    assert(current.mask == 0x30c);
    assert((oldPcm == std::array<INT_PCM, 4>{100, 200, 300, 400}));
    assert((newPcm == std::array<INT_PCM, 4>{300, 400, 100, 200}));
}
