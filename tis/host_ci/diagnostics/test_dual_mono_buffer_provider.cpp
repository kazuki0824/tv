#include <algorithm>
#include <array>
#include <cassert>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <memory>
#include <mutex>

#define ALOGV(...) ((void)0)
#define ALOGD_IF(...) ((void)0)
#define ALOG_ASSERT(condition) assert(condition)
#define LOG_ALWAYS_FATAL_IF(condition, ...) assert(!(condition))

namespace android {

using status_t = int;
constexpr status_t OK = 0;
constexpr status_t NO_ERROR = OK;
constexpr status_t BAD_VALUE = -22;
constexpr status_t INVALID_OPERATION = -38;
namespace audio_utils {
using lock_guard = std::lock_guard<std::mutex>;
}
enum audio_format_t { AUDIO_FORMAT_PCM_16_BIT, AUDIO_FORMAT_PCM_FLOAT };
enum audio_dual_mono_mode_t {
    AUDIO_DUAL_MONO_MODE_OFF,
    AUDIO_DUAL_MONO_MODE_LL,
    AUDIO_DUAL_MONO_MODE_RR,
    AUDIO_DUAL_MONO_MODE_LR,
};

size_t audio_bytes_per_frame(size_t channels, audio_format_t format) {
    return channels * (format == AUDIO_FORMAT_PCM_16_BIT ? sizeof(int16_t) : sizeof(float));
}

int32_t android_atomic_acquire_load(const int32_t* value) { return *value; }

class AudioBufferProvider {
public:
    struct Buffer { void* raw = nullptr; size_t frameCount = 0; };
    virtual ~AudioBufferProvider() = default;
    virtual status_t getNextBuffer(Buffer*) = 0;
    virtual void releaseBuffer(Buffer*) = 0;
};

#include "providers.inc"
#include "copy.inc"
#include "dual_mono.inc"

// Binder/共有PCM境界だけを置換する。世代を記録する取得・返却・Mixer接続は実Trackの定義。
struct ServerProxy {
    struct Buffer { size_t mFrameCount; void* mRaw; int32_t mFlushGeneration; };
    void* samples = nullptr;
    int32_t generation = 0;
    status_t obtainBuffer(Buffer* buffer) {
        buffer->mRaw = samples;
        buffer->mFlushGeneration = generation;
        return OK;
    }
    void tallyUnderrunFrames(size_t) {}
};

class TrackBase : public AudioBufferProvider {
public:
    void releaseBuffer(Buffer* buffer) override {
        releasedFrames += buffer->frameCount;
        if (releasedOnDestruction != nullptr) *releasedOnDestruction = releasedFrames;
        *buffer = {};
    }
    size_t releasedFrames = 0;
    size_t* releasedOnDestruction = nullptr;
};

template <class T>
using sp = std::shared_ptr<T>;

struct IAfThreadBase : std::enable_shared_from_this<IAfThreadBase> {
    enum { MIXER };
    int type() const { return MIXER; }
    sp<IAfThreadBase> asIAfPlaybackThread() { return shared_from_this(); }
    std::mutex& mutex() { return threadMutex; }
    struct Stream {
        status_t getDualMonoMode(audio_dual_mono_mode_t*) const { return INVALID_OPERATION; }
        status_t setDualMonoMode(audio_dual_mono_mode_t) { return INVALID_OPERATION; }
    } stream;
    struct Output { Stream* stream; } output{&stream};
    Output* getOutput_l() { return &output; }
    std::mutex threadMutex;
};

class Track : public TrackBase {
public:
    explicit Track(audio_format_t format) :
            mDualMonoBufferProvider(std::make_unique<DualMonoBufferProvider>(format)) {}
    ~Track() override;
    status_t getNextBuffer(Buffer*) override;
    void releaseBuffer(Buffer*) override;
    status_t getDualMonoMode(audio_dual_mono_mode_t*) const;
    status_t setDualMonoMode(audio_dual_mono_mode_t);
    AudioBufferProvider* dualMonoBufferProvider_l();
    bool isDualMonoFlushPending_l() const;
    void resetDualMonoBufferProvider_l();

    ServerProxy proxy;
    struct { struct { struct { int32_t mFlush = 0; } mStreaming; } u; } cblk;
    bool mDualMonoFlushPending = false;
    size_t interceptedFrames = 0;

private:
    AudioBufferProvider* asExtendedAudioBufferProvider() { return this; }
    bool isStopping() const { return false; }
    bool isStopped() const { return false; }
    bool isPaused() const { return false; }
    bool isOffloaded() const { return false; }
    bool isOffloadedOrDirect() const { return false; }
    struct ThreadHandle {
        sp<IAfThreadBase> thread = std::make_shared<IAfThreadBase>();
        sp<IAfThreadBase> promote() const { return thread; }
    } mThread;
    audio_dual_mono_mode_t mDualMonoMode = AUDIO_DUAL_MONO_MODE_OFF;
    void interceptBuffer(const Buffer& buffer) {
        assert(teePatchesAlive);
        interceptedFrames += buffer.frameCount;
    }
    ServerProxy* mServerProxy = &proxy;
    ServerProxy* mAudioTrackServerProxy = &proxy;
    decltype(cblk)* mCblk = &cblk;
    struct {
        bool operator!=(int) const { return false; }
        void clear() {}
    } mSharedBuffer;
    bool teePatchesAlive = true;
    std::unique_ptr<DualMonoBufferProvider> mDualMonoBufferProvider;
    int32_t mDualMonoBorrowedFlush = 0;
    // 実Trackのtee patchとlockもproviderより後に宣言され、先にメンバーの寿命を終える。
    struct TeePatchesLifetime {
        bool& alive;
        ~TeePatchesLifetime() { alive = false; }
    } teePatchesLifetime{teePatchesAlive};
};

#include "track_destructor.inc"
#include "track_buffer.inc"
#include "track_mixer.inc"

template <typename Sample>
void checkModes(audio_format_t format,
                const std::array<Sample, 4>& source,
                const std::array<std::array<Sample, 4>, 4>& expected) {
    Track track(format);
    auto input = source;
    track.proxy.samples = input.data();
    constexpr audio_dual_mono_mode_t modes[] = {
        AUDIO_DUAL_MONO_MODE_OFF, AUDIO_DUAL_MONO_MODE_LL,
        AUDIO_DUAL_MONO_MODE_RR, AUDIO_DUAL_MONO_MODE_LR,
    };
    size_t released = 0;
    for (size_t index = 0; index < expected.size(); ++index) {
        assert(track.setDualMonoMode(modes[index]) == NO_ERROR);
        audio_dual_mono_mode_t mode = AUDIO_DUAL_MONO_MODE_OFF;
        assert(track.getDualMonoMode(&mode) == NO_ERROR && mode == modes[index]);
        auto* provider = track.dualMonoBufferProvider_l();
        AudioBufferProvider::Buffer buffer{nullptr, 2};
        assert(provider->getNextBuffer(&buffer) == OK && buffer.frameCount == 2);
        assert((buffer.raw == input.data()) == (modes[index] == AUDIO_DUAL_MONO_MODE_OFF));
        assert(std::equal(expected[index].begin(), expected[index].end(), static_cast<Sample*>(buffer.raw)));
        assert(input == source);
        provider->releaseBuffer(&buffer);
        released += 2;
        assert(track.releasedFrames == released && track.interceptedFrames == released);
    }
}

void checkModeChangesDuringBorrow() {
    Track track(AUDIO_FORMAT_PCM_16_BIT);
    std::array<int16_t, 6> samples = {1, 2, 3, 4, 5, 6};
    track.proxy.samples = samples.data();
    auto* provider = track.dualMonoBufferProvider_l();
    AudioBufferProvider::Buffer buffer{nullptr, 2};
    assert(provider->getNextBuffer(&buffer) == OK && buffer.raw == samples.data());

    assert(track.setDualMonoMode(AUDIO_DUAL_MONO_MODE_LL) == NO_ERROR);
    assert(provider == track.dualMonoBufferProvider_l());
    buffer.frameCount = 1;
    provider->releaseBuffer(&buffer);
    assert(track.releasedFrames == 1);
    track.proxy.samples = samples.data() + 2;

    buffer = {nullptr, 2};
    assert(provider->getNextBuffer(&buffer) == OK && static_cast<int16_t*>(buffer.raw)[0] == 3);
    buffer.frameCount = 1;
    provider->releaseBuffer(&buffer);
    assert(track.releasedFrames == 1);

    assert(track.setDualMonoMode(AUDIO_DUAL_MONO_MODE_RR) == NO_ERROR);
    assert(provider == track.dualMonoBufferProvider_l());
    buffer = {nullptr, 1};
    assert(provider->getNextBuffer(&buffer) == OK && static_cast<int16_t*>(buffer.raw)[0] == 6);
    assert(track.setDualMonoMode(AUDIO_DUAL_MONO_MODE_OFF) == NO_ERROR);
    assert(provider == track.dualMonoBufferProvider_l());
    buffer.frameCount = 0;
    provider->releaseBuffer(&buffer);
    assert(track.releasedFrames == 1);

    buffer = {nullptr, 1};
    assert(provider->getNextBuffer(&buffer) == OK && buffer.raw == samples.data() + 4);
    provider->releaseBuffer(&buffer);
    assert(track.releasedFrames == 3);
}

void checkFlush() {
    Track track(AUDIO_FORMAT_PCM_16_BIT);
    std::array<int16_t, 4> before = {1, 2, 3, 4};
    std::array<int16_t, 4> after = {5, 6, 7, 8};
    track.proxy.samples = before.data();
    track.cblk.u.mStreaming.mFlush = track.proxy.generation = 1;
    assert(track.setDualMonoMode(AUDIO_DUAL_MONO_MODE_LL) == NO_ERROR);
    auto* provider = track.dualMonoBufferProvider_l();
    AudioBufferProvider::Buffer buffer{nullptr, 2};
    assert(provider->getNextBuffer(&buffer) == OK);
    buffer.frameCount = 1;
    provider->releaseBuffer(&buffer);

    // 同一世代は借用を維持し、flush後の古い借用だけが新しい先頭位置を進めず失効する。
    track.mDualMonoFlushPending = true;
    track.resetDualMonoBufferProvider_l();
    assert(!track.isDualMonoFlushPending_l());
    assert(track.releasedFrames == 0);
    buffer = {nullptr, 1};
    assert(provider->getNextBuffer(&buffer) == OK && static_cast<int16_t*>(buffer.raw)[0] == 3);
    buffer.frameCount = 0;
    provider->releaseBuffer(&buffer);
    track.cblk.u.mStreaming.mFlush = ++track.proxy.generation;
    track.proxy.samples = after.data();
    track.mDualMonoFlushPending = true;
    track.resetDualMonoBufferProvider_l();
    assert(!track.isDualMonoFlushPending_l());
    assert(track.releasedFrames == 0 && track.interceptedFrames == 0);

    buffer = {nullptr, 2};
    assert(provider->getNextBuffer(&buffer) == OK && static_cast<int16_t*>(buffer.raw)[0] == 5);
    provider->releaseBuffer(&buffer);
    assert(track.releasedFrames == 2 && track.interceptedFrames == 2);
}

void checkTeardown() {
    std::array<int16_t, 4> input = {1, 2, 3, 4};
    size_t released = 0;
    {
        Track track(AUDIO_FORMAT_PCM_16_BIT);
        track.releasedOnDestruction = &released;
        track.proxy.samples = input.data();
        assert(track.setDualMonoMode(AUDIO_DUAL_MONO_MODE_LL) == NO_ERROR);
        auto* provider = track.dualMonoBufferProvider_l();
        AudioBufferProvider::Buffer buffer{nullptr, 2};
        assert(provider->getNextBuffer(&buffer) == OK);
        buffer.frameCount = 1;
        provider->releaseBuffer(&buffer);
        assert(released == 0);
    }
    assert(released == 2);
}

}  // namespace android

int main() {
    using namespace android;
    checkModes<int16_t>(AUDIO_FORMAT_PCM_16_BIT, {32767, 32765, -32768, 32765},
                        {{{32767, 32765, -32768, 32765}, {32767, 32767, -32768, -32768},
                          {32765, 32765, 32765, 32765}, {32766, 32766, -1, -1}}});
    checkModes<float>(AUDIO_FORMAT_PCM_FLOAT, {1.f, 0.5f, -1.f, 0.25f},
                      {{{1.f, 0.5f, -1.f, 0.25f}, {1.f, 1.f, -1.f, -1.f},
                        {0.5f, 0.5f, 0.25f, 0.25f}, {0.75f, 0.75f, -0.375f, -0.375f}}});
    checkModeChangesDuringBorrow();
    checkFlush();
    checkTeardown();
    std::cout << "Dual-mono Mixer host checks: PCM16/float OFF/LL/RR/LR, read-only input, Track flush/teardown\n";
}
