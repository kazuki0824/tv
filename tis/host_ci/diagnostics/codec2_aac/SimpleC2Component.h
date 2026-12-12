#pragma once

// Androidのバッファ・パラメーター・work完了境界だけをホスト上で置き換える。
// AAC復号とC2のprocess・リング・drain・flushは固定した実ソースを使う。
#include <inttypes.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <functional>
#include <iostream>
#include <list>
#include <map>
#include <memory>
#include <numeric>
#include <stdexcept>
#include <vector>

#define ALOGV(...) ((void)0)
#define ALOGD(...) ((void)0)
#define ALOGI(...) ((void)0)
#define ALOGW(...) ((void)0)
#define ALOGE(...) std::fprintf(stderr, __VA_ARGS__)
#define __ANDROID_API_S__ 31
#define __unused __attribute__((unused))
#define C2_DO_NOT_COPY(T) \
    T(const T&) = delete; \
    T& operator=(const T&) = delete
using status_t = int;
using c2_status_t = int;
using c2_node_id_t = unsigned;
using C2FloatValue = float;
constexpr int OK = 0, UNKNOWN_ERROR = -1, C2_OK = 0, C2_CORRUPTED = 1, C2_NO_MEMORY = 2,
              C2_OMITTED = 3;
constexpr int C2_MAY_BLOCK = 0;
inline int android_get_device_api_level() {
    return 35;
}
inline void hexdump(const void*, size_t) {}
namespace android {
struct c2_cntr64_t {
    uint64_t value = 0;
    c2_cntr64_t(uint64_t v = 0) : value(v) {}
    uint64_t peeku() const {
        return value;
    }
    bool operator==(const c2_cntr64_t& b) const {
        return value == b.value;
    }
};
struct C2Param {
    enum Kind { RATE, COUNT, MASK, LOUDNESS, OTHER };
    Kind kind;
    double value;
    C2Param(Kind k = OTHER, double v = 0) : kind(k), value(v) {}
    virtual ~C2Param() = default;
    template <class T>
    static std::unique_ptr<C2Param> Copy(const T& p) {
        return std::make_unique<T>(p);
    }
};
template <C2Param::Kind K>
struct Param : C2Param {
    Param(unsigned, double v) : C2Param(K, v) {}
    explicit Param(double v) : C2Param(K, v) {}
};
struct C2StreamSampleRateInfo {
    using output = Param<C2Param::RATE>;
};
struct C2StreamChannelCountInfo {
    using output = Param<C2Param::COUNT>;
};
struct C2StreamChannelMaskInfo {
    using output = Param<C2Param::MASK>;
};
struct C2StreamDrcOutputLoudnessTuning {
    using output = Param<C2Param::LOUDNESS>;
};
struct C2PortActualDelayTuning {
    using output = Param<C2Param::OTHER>;
};
#define HOST_INPUT_PARAM(name)               \
    struct name {                            \
        using input = Param<C2Param::OTHER>; \
    }
HOST_INPUT_PARAM(C2StreamDrcAttenuationFactorTuning);
HOST_INPUT_PARAM(C2StreamDrcBoostFactorTuning);
HOST_INPUT_PARAM(C2StreamDrcCompressionModeTuning);
HOST_INPUT_PARAM(C2StreamDrcEncodedTargetLevelTuning);
HOST_INPUT_PARAM(C2StreamDrcAlbumModeTuning);
HOST_INPUT_PARAM(C2StreamDrcTargetReferenceLevelTuning);
HOST_INPUT_PARAM(C2StreamDrcEffectTypeTuning);
HOST_INPUT_PARAM(C2StreamMaxChannelCountInfo);
#undef HOST_INPUT_PARAM
struct C2SettingResult {};
struct C2Config {
    using drc_compression_mode_t = int;
    using drc_album_mode_t = int;
    using drc_effect_type_t = int;
};
class C2ReadView {
   protected:
    std::shared_ptr<std::vector<uint8_t>> storage = std::make_shared<std::vector<uint8_t>>();
    size_t start = 0, size = 0;

   public:
    C2ReadView() = default;
    C2ReadView(std::shared_ptr<std::vector<uint8_t>> data, size_t first, size_t length)
        : storage(data), start(first), size(length) {}
    const uint8_t* data() const {
        return storage->data() + start;
    }
    size_t capacity() const {
        return size;
    }
};
class C2WriteView : public C2ReadView {
    c2_status_t mapStatus;

   public:
    C2WriteView(std::shared_ptr<std::vector<uint8_t>> data, size_t first, size_t length,
                c2_status_t status)
        : C2ReadView(data, first, length), mapStatus(status) {}
    c2_status_t error() const {
        return mapStatus;
    }
    uint8_t* data() {
        return mapStatus == C2_OK ? storage->data() + start : nullptr;
    }
};
template <class T>
struct HostMapping {
    T value;
    T get() {
        return value;
    }
};
class C2LinearBlock {
   public:
    std::shared_ptr<std::vector<uint8_t>> storage;
    size_t start = 0, size = 0;
    c2_status_t mapStatus = C2_OK;
    explicit C2LinearBlock(size_t count)
        : storage(std::make_shared<std::vector<uint8_t>>(count)), size(count) {}
    C2LinearBlock(std::shared_ptr<std::vector<uint8_t>> data, size_t first, size_t count)
        : storage(data), start(first), size(count) {}
    HostMapping<C2WriteView> map() {
        return {C2WriteView(storage, start, size, mapStatus)};
    }
    uint32_t capacity() const {
        return size;
    }
};
class C2Buffer {
    std::vector<C2LinearBlock> blocks;

   public:
    explicit C2Buffer(C2LinearBlock block) {
        blocks.push_back(std::move(block));
    }
    C2Buffer& data() {
        return *this;
    }
    std::vector<C2LinearBlock>& linearBlocks() {
        return blocks;
    }
};
inline std::shared_ptr<C2Buffer> createLinearBuffer(const std::shared_ptr<C2LinearBlock>& block,
                                                    size_t start, size_t size) {
    return std::make_shared<C2Buffer>(C2LinearBlock(block->storage, start, size));
}
struct C2MemoryUsage {
    enum { CPU_READ = 1, CPU_WRITE = 2 };
    int read, write;
};
class C2BlockPool {
   public:
    int failures = 0;
    int mapFailures = 0;
    c2_status_t fetchLinearBlock(size_t size, C2MemoryUsage,
                                 std::shared_ptr<C2LinearBlock>* block) {
        if (failures > 0) {
            --failures;
            return C2_NO_MEMORY;
        }
        *block = std::make_shared<C2LinearBlock>(size);
        if (mapFailures > 0) {
            --mapFailures;
            (*block)->mapStatus = C2_CORRUPTED;
        }
        return C2_OK;
    }
};
struct C2FrameData {
    enum { FLAG_END_OF_STREAM = 1, FLAG_CODEC_CONFIG = 2 };
    unsigned flags = 0;
    struct Ordinal {
        c2_cntr64_t frameIndex, timestamp;
    } ordinal;
    std::vector<std::shared_ptr<C2Buffer>> buffers;
    std::vector<std::unique_ptr<C2Param>> configUpdate;
};
struct C2Worklet {
    C2FrameData output;
};
struct C2Work {
    c2_status_t result = C2_OK;
    unsigned workletsProcessed = 0;
    C2FrameData input;
    std::vector<std::unique_ptr<C2Worklet>> worklets;
    C2Work() {
        worklets.push_back(std::make_unique<C2Worklet>());
    }
};
template <class T>
struct SimpleInterface {
    SimpleInterface(const char*, c2_node_id_t, const std::shared_ptr<T>&) {}
};
class SimpleC2Component {
   public:
    enum {
        NO_DRAIN = 0,
        DRAIN_CHAIN = 1,
        DRAIN_COMPONENT_WITH_EOS = 2,
        DRAIN_COMPONENT_NO_EOS = 3
    };
    C2ReadView mDummyReadView;
    std::function<void(uint64_t, const std::function<void(const std::unique_ptr<C2Work>&)>&)>
        completed;
    template <class T>
    explicit SimpleC2Component(const std::shared_ptr<T>&) {}
    virtual ~SimpleC2Component() = default;
    virtual c2_status_t onInit() = 0;
    virtual c2_status_t onStop() = 0;
    virtual void onReset() = 0;
    virtual void onRelease() = 0;
    virtual c2_status_t onFlush_sm() = 0;
    virtual void process(const std::unique_ptr<C2Work>&, const std::shared_ptr<C2BlockPool>&) = 0;
    virtual c2_status_t drain(uint32_t, const std::shared_ptr<C2BlockPool>&) = 0;
    void finish(uint64_t frame, const std::function<void(const std::unique_ptr<C2Work>&)>& fn) {
        completed(frame, fn);
    }
};
}  // namespace android
