#include <cassert>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <optional>
#include <set>
#include <sstream>
#include <string_view>
#include <tuple>

#include "aacenc_lib.h"
#include "aacdecoder_lib.h"

static int flushDecodeFailures = 0;
static unsigned flushDecodeCalls = 0;

static AAC_DECODER_ERROR decodeFrameWithFlushFailure(
        HANDLE_AACDECODER decoder, INT_PCM* pcm, INT size, UINT flags) {
    if ((flags & AACDEC_FLUSH) != 0) {
        ++flushDecodeCalls;
        if (flushDecodeFailures > 0) {
            --flushDecodeFailures;
            return AAC_DEC_UNKNOWN;
        }
    }
    return aacDecoder_DecodeFrame(decoder, pcm, size, flags);
}

#define aacDecoder_DecodeFrame decodeFrameWithFlushFailure
#include "decoder.cpp"
#undef aacDecoder_DecodeFrame
using namespace android;
using Bytes = std::vector<uint8_t>;
constexpr std::array<int, 3> stereo48{48000, 2, 0xC};
struct Encoded {
    Bytes asc;
    std::vector<Bytes> frames;
    int channels, rate, adtsChannels, adtsRate;
};
static void need(bool ok, const char* message) {
    if (!ok)
        throw std::runtime_error(message);
}
struct EldEncoding {
    int sbrRatio = -1;
    int frameSamples = 0;
    bool surround = true;
};
static Encoded encode(int aot, int channels, int rate, int signaling = 2, int frequencyOffset = 0,
                      EldEncoding eld = {}, std::optional<int> pulseFrame = std::nullopt,
                      int metadataMode = 0, int programRefDb = 0, bool drcGainProbe = false,
                      unsigned pulseSamples = 0) {
    HANDLE_AACENCODER encoder = nullptr;
    need(aacEncOpen(&encoder, 0, channels) == AACENC_OK, "encoder open");
    auto set = [&](AACENC_PARAM p, unsigned v) {
        need(aacEncoder_SetParam(encoder, p, v) == AACENC_OK, "encoder parameter");
    };
    set(AACENC_AOT, aot);
    set(AACENC_SAMPLERATE, rate);
    const bool eldV2 = aot == AOT_ER_AAC_ELD && channels == 2 && eld.surround;
    set(AACENC_CHANNELMODE, eldV2 ? static_cast<int>(MODE_212) : channels);
    set(AACENC_CHANNELORDER, 1);
    set(AACENC_BITRATE, aot == 29 ? 32000 : (eldV2 ? 64000 : 48000 * channels));
    if (eldV2 || eld.frameSamples > 0) {
        set(AACENC_GRANULE_LENGTH, eld.frameSamples > 0 ? eld.frameSamples : 512);
    }
    if (aot == AOT_ER_AAC_ELD && (eldV2 || eld.sbrRatio >= 0)) {
        set(AACENC_SBR_MODE, eld.sbrRatio > 0);
        if (eld.sbrRatio > 0) set(AACENC_SBR_RATIO, eld.sbrRatio);
    }
    set(AACENC_TRANSMUX, 0);
    set(AACENC_SIGNALING_MODE, signaling);
    if (metadataMode != 0) set(AACENC_METADATA_MODE, metadataMode);
    AACENC_MetaData metadata{};
    metadata.drc_profile = drcGainProbe ? AACENC_METADATA_DRC_FILMSTANDARD : AACENC_METADATA_DRC_NONE;
    metadata.comp_profile = AACENC_METADATA_DRC_NONE;
    if (drcGainProbe) {
        metadata.drc_TargetRefLevel = -31 * 65536;
        metadata.comp_TargetRefLevel = -23 * 65536;
    }
    metadata.prog_ref_level_present = 1;
    metadata.prog_ref_level = programRefDb * 65536;
    need(aacEncEncode(encoder, nullptr, nullptr, nullptr, nullptr) == AACENC_OK, "encoder init");
    AACENC_InfoStruct info{};
    need(aacEncInfo(encoder, &info) == AACENC_OK, "encoder info");
    Encoded out{
        {info.confBuf, info.confBuf + info.confSize}, {}, channels, rate, aot == 29 ? 1 : channels,
        (aot == 5 || aot == 29) ? rate / 2 : rate};
    for (int frame = 0; frame < 40; frame++) {
        // 44.1 kHzへの切替に時刻のわかる無音区間を入れる。
        const bool quiet = rate == 44100 && (frame == 13 || frame == 14 || frame == 17 || frame == 18);
        int amplitude = quiet ? 0 : 5000;
        if (pulseFrame) amplitude = frame == *pulseFrame ? 8000 : 0;
        // 軽圧縮で増幅と減衰をそれぞれ適用する区間を作る。
        if (drcGainProbe) amplitude = frame < 12 ? 100 : 25000;
        std::vector<INT_PCM> pcm(info.frameLength * channels);
        for (unsigned i = 0; i < info.frameLength; i++)
            for (int c = 0; c < channels; c++)
                pcm[i * channels + c] = static_cast<INT_PCM>(
                    (pulseSamples && pulseFrame && i >= pulseSamples ? 0 : amplitude) * std::sin(2 * 3.141592653589793 * (300 + frequencyOffset + 220 * c) *
                                    (frame * info.frameLength + i) / rate));
        UCHAR encoded[8192];
        void* input[] = {pcm.data(), &metadata};
        void* output = encoded;
        int inIds[] = {IN_AUDIO_DATA, IN_METADATA_SETUP};
        int inSizes[] = {static_cast<int>(pcm.size() * sizeof(INT_PCM)), sizeof(metadata)};
        int inElements[] = {sizeof(INT_PCM), sizeof(metadata)};
        int outId = OUT_BITSTREAM_DATA, outSize = sizeof(encoded), outElement = 1;
        AACENC_BufDesc in{metadataMode == 0 ? 1 : 2, input, inIds, inSizes, inElements},
            sink{1, &output, &outId, &outSize, &outElement};
        AACENC_InArgs args{};
        args.numInSamples = pcm.size();
        AACENC_OutArgs result{};
        need(aacEncEncode(encoder, &in, &sink, &args, &result) == AACENC_OK, "encode frame");
        if (result.numOutBytes > 0)
            out.frames.emplace_back(encoded, encoded + result.numOutBytes);
    }
    aacEncClose(&encoder);
    return out;
}
static Bytes hex(const char* s) {
    Bytes b;
    while (*s) {
        unsigned v;
        std::sscanf(s, "%2x", &v);
        b.push_back(v);
        s += 2;
    }
    return b;
}
static Bytes adts(const Bytes& raw, int channels, int rate) {
    int index = getSamplingRateIndex(rate, 4);
    need(index < 13, "ADTS sampling frequency");
    unsigned n = raw.size() + 7;
    Bytes b{0xff,
            0xf1,
            static_cast<uint8_t>(0x40 | (index << 2) | (channels >> 2)),
            static_cast<uint8_t>((channels << 6) | (n >> 11)),
            static_cast<uint8_t>(n >> 3),
            static_cast<uint8_t>((n << 5) | 0x1f),
            0xfc};
    b.insert(b.end(), raw.begin(), raw.end());
    return b;
}
// 独立符号化したSCE/CPEの音を保ち、ENDとタグだけを一つのAUに合わせる。
static Encoded combined(const Bytes& config, std::initializer_list<const Encoded*> sources) {
    const auto& first = **sources.begin();
    Encoded out{config, {}, 0, first.rate, 0, first.rate};
    for (const auto* source : sources) out.channels += source->channels;
    for (size_t i = 0; i < first.frames.size(); ++i) {
        std::vector<int> bits;
        std::array<int, 2> nextTag{};
        for (const auto* source : sources) {
            const auto start = bits.size();
            for (const auto byte : source->frames.at(i))
                for (int bit = 7; bit >= 0; --bit) bits.push_back((byte >> bit) & 1);
            while (bits.size() > start && bits.back() == 0) bits.pop_back();
            const int kind = source->channels - 1;
            need(bits.size() >= start + 10 && bits[bits.size() - 2] && bits[bits.size() - 3], "raw ID_END");
            need(bits[start] == 0 && bits[start + 1] == 0 && bits[start + 2] == kind, "raw SCE/CPE");
            bits.resize(bits.size() - 3);
            const int tag = nextTag.at(kind)++;
            for (int k = 0; k < 4; ++k) bits[start + 3 + k] = (tag >> (3 - k)) & 1;
        }
        bits.insert(bits.end(), {1, 1, 1});
        Bytes raw((bits.size() + 7) / 8);
        for (size_t j = 0; j < bits.size(); ++j) raw[j / 8] |= bits[j] << (7 - j % 8);
        out.frames.push_back(std::move(raw));
    }
    return out;
}
struct Session {
    std::shared_ptr<C2SoftAacDec::IntfImpl> intf = std::make_shared<C2SoftAacDec::IntfImpl>();
    C2SoftAacDec decoder{"test", 0, intf};
    std::shared_ptr<C2BlockPool> pool = std::make_shared<C2BlockPool>();
    std::map<uint64_t, std::unique_ptr<C2Work>> works;
    std::map<uint64_t, std::array<int, 3>> formats;
    std::map<uint64_t, c2_status_t> expectedResults;
    std::set<uint64_t> completedFrames;
    std::array<int, 3> deliveredFormat{};
    std::optional<uint64_t> lastPcmTimestamp;
    bool deliveredEos = false;
    uint64_t next = 0;
    bool flushPending = false;
    explicit Session(int limit = 8, bool adts = false, bool resetBeforeStart = false, bool heavyCompression = true) {
        intf->maxChannels = limit;
        intf->adts = adts;
        intf->heavyCompression = heavyCompression;
        decoder.completed = [&](uint64_t frame, const auto& fill) {
            const auto pending = works.find(frame);
            if (pending == works.end()) return;  // SimpleC2Component::finishは保留キューにないworkを無視する。
            need(completedFrames.count(frame) == 0, "work completed twice");
            need(pending->second->workletsProcessed == 0, "completed work overwritten");
            fill(pending->second);
            recordCompletion(frame);
        };
        if (resetBeforeStart) decoder.onReset();
        need(decoder.onInit() == C2_OK, "decoder init");
    }
    void recordCompletion(uint64_t frame) {
        need(completedFrames.insert(frame).second, "work completed twice");
        const auto& work = works.at(frame);
        need(work->workletsProcessed == 1, "incomplete work delivered");
        auto expected = expectedResults.extract(frame);
        need(!expected.empty(), "work completed without a submitted expectation");
        const auto& input = work->input;
        const auto& output = work->worklets.front()->output;
        const bool config = (input.flags & C2FrameData::FLAG_CODEC_CONFIG) != 0;
        if (work->result != expected.mapped()) {
            throw std::runtime_error("unexpected final status for work " + std::to_string(frame) +
                                     ": " + std::to_string(work->result));
        }
        if (work->result == C2_OK) {
            const auto eos = C2FrameData::FLAG_END_OF_STREAM;
            need((output.flags & eos) == (input.flags & eos), "work returned incorrect EOS");
            const auto timestamp = output.ordinal.timestamp.peeku();
            if (!output.buffers.empty() || (output.flags & eos)) {
                need(output.ordinal.frameIndex.peeku() == frame, "work returned another frame index");
                need(timestamp == input.ordinal.timestamp.peeku(), "work returned another PTS");
            }
            if (!output.buffers.empty()) {
                need(output.buffers.size() == 1, "PCM work returned multiple buffers");
                need(output.buffers.front()->data().linearBlocks().size() == 1,
                     "PCM work returned a buffer without exactly one linear block");
                // listenerに届く順は形式変更をまたいで連続し、EOSより後にPCMを返さない。
                need(!deliveredEos, "PCM work completed after EOS");
                need(!lastPcmTimestamp || *lastPcmTimestamp < timestamp, "PCM works completed out of timestamp order");
                lastPcmTimestamp = timestamp;
            }
            if (output.flags & eos) deliveredEos = true;
        }
        if (config) need(output.buffers.empty(), "CSD work returned audio");
        // 通常は実際に返却された形式通知をクライアントと同じ順で適用する。
        for (const auto& parameter : output.configUpdate) {
            if (parameter->kind == C2Param::RATE)
                deliveredFormat[0] = parameter->value;
            if (parameter->kind == C2Param::COUNT)
                deliveredFormat[1] = parameter->value;
            if (parameter->kind == C2Param::MASK)
                deliveredFormat[2] = parameter->value;
        }
        formats.emplace(frame, deliveredFormat);
    }
    void applyPendingFlush() {
        if (flushPending) {
            flushPending = false;
            // SimpleC2Componentは次のworkまたはdrainマーカーを処理する前に内部flushを実行する。
            (void)decoder.onFlush_sm();
        }
    }
    c2_status_t drain(uint32_t mode = SimpleC2Component::DRAIN_COMPONENT_WITH_EOS) {
        applyPendingFlush();
        return decoder.drain(mode, pool);
    }
    uint64_t send(const Bytes& bytes, unsigned flags = 0, c2_status_t expected = C2_OK) {
        applyPendingFlush();
        auto w = std::make_unique<C2Work>();
        uint64_t id = next++;
        w->input.flags = flags;
        w->input.ordinal.frameIndex = id;
        w->input.ordinal.timestamp = 1000000 + id * 40000;
        if (!bytes.empty()) {
            auto block = std::make_shared<C2LinearBlock>(bytes.size());
            std::copy(bytes.begin(), bytes.end(), block->storage->begin());
            w->input.buffers.push_back(createLinearBuffer(block, 0, bytes.size()));
        }
        expectedResults.emplace(id, expected);
        decoder.process(w, pool);
        const bool completed = w->workletsProcessed == 1;
        works.emplace(id, std::move(w));
        if (completed) recordCompletion(id);
        return id;
    }
    uint64_t frame(const Encoded& e, int index, bool eos = false) {
        return send(intf->adts ? adts(e.frames.at(index), e.adtsChannels, e.adtsRate) : e.frames.at(index),
                    eos ? C2FrameData::FLAG_END_OF_STREAM : 0);
    }
    void flushAndResume(const std::array<int, 3>& expectedFormat) {
        for (uint64_t frame : completedFrames) {
            const auto& output = works.at(frame)->worklets.front()->output;
            if (!output.buffers.empty())
                need(formats.at(frame) == expectedFormat, "PCM work returned wrong format before flush");
        }
        clearOutputs();
        flushPending = true;
        // CCodec::signalResumeは内部flushの戻り値を受け取らず、購読パラメーターを再照会する。
        deliveredFormat = {intf->sampleRate, intf->channels, intf->mask};
    }
    void clearOutputs() {
        works.clear();
        formats.clear();
        expectedResults.clear();
        completedFrames.clear();
        lastPcmTimestamp.reset();
        deliveredEos = false;
    }
    void save(const std::filesystem::path& dir, const std::string& name, bool completedOnly = false) {
        std::ofstream pcm(dir / (name + ".pcm"), std::ios::binary), meta(dir / (name + ".csv"));
        for (auto& [id, w] : works) {
            if (completedOnly && completedFrames.count(id) == 0) continue;
            if (w->input.flags & C2FrameData::FLAG_CODEC_CONFIG) {
                need(completedFrames.count(id) == 1, "CSD work did not complete before EOS or drain");
                continue;
            }
            auto& output = w->worklets.front()->output;
            size_t size = 0;
            for (auto& b : output.buffers)
                for (auto& block : b->data().linearBlocks()) {
                    auto v = block.map().get();
                    pcm.write(reinterpret_cast<const char*>(v.data()), v.capacity());
                    size += v.capacity();
                }
            auto f = formats.at(id);
            meta << id << ',' << w->input.ordinal.timestamp.peeku() << ','
                 << output.ordinal.timestamp.peeku() << ',' << f[0] << ',' << f[1] << ',' << f[2]
                 << ',' << size / 2 << ',' << w->workletsProcessed << '\n';
        }
    }
};
static void saveLowDelayCsdChanges(const std::filesystem::path& dir, bool comparisonOnly,
                                   const Encoded& eldV2, const Encoded& eldV2Sbr) {
    const auto saveTransition = [&](const std::string& label, const Encoded& from, const Encoded& to,
                                    int oldLimit, int newLimit, bool audioAfterChange) {
        for (const std::string_view end : {"eos", "drain", "flush"}) {
            // 固定版の切替対照は、新旧とも取得できるSBR解除の条件に絞る。
            if (comparisonOnly && (label != "eld_v2_switch_remove_sbr_8_8" || end != "eos")) continue;
            Session s(oldLimit);
            s.send(from.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 9; ++i) s.frame(from, i);
            s.intf->maxChannels = newLimit;
            s.send(to.asc, C2FrameData::FLAG_CODEC_CONFIG);
            if (end == "flush") s.flushAndResume(s.deliveredFormat);
            if (audioAfterChange || end == "flush") {
                for (int i = 9; i < 22; ++i) s.frame(to, i);
            }
            if (end == "drain") need(s.drain() == C2_OK, "drain after low-delay AAC change");
            else s.send({}, C2FrameData::FLAG_END_OF_STREAM);
            s.save(dir, label + "_" + std::string(end));
        }
    };
    const auto eldV2Sbr44 = encode(AOT_ER_AAC_ELD, 2, 44100, 2, 0, {2});
    const auto eldV2Sbr480 = encode(AOT_ER_AAC_ELD, 2, 48000, 2, 0, {2, 480});
    const auto eldSbr = encode(AOT_ER_AAC_ELD, 2, 48000, 2, 0, {1, 512, false});
    const auto eld = encode(AOT_ER_AAC_ELD, 2, 48000, 2, 0, {0, 512, false});
    const auto ld = encode(AOT_ER_AAC_LD, 2, 48000);
    if (comparisonOnly) {
        const auto saveControl = [&](const std::string& name, const Encoded& input, bool prefix) {
            for (int limit : {1, 2, 8}) {
                Session fixed(limit);
                fixed.send(input.asc, C2FrameData::FLAG_CODEC_CONFIG);
                const int stop = prefix ? 9 : 22;
                for (int i = prefix ? 0 : 9; i < stop; ++i) fixed.frame(input, i, i == stop - 1);
                fixed.save(dir, name + (prefix ? "_prefix" : "_fresh") + std::to_string(limit));
            }
        };
        saveControl("eld_v2", eldV2, true);
        saveControl("eld_v2", eldV2, false);
        saveControl("eld_v2_sbr", eldV2Sbr, true);
        saveControl("eld_v2_sbr", eldV2Sbr, false);
        saveControl("eld_v2_sbr44", eldV2Sbr44, true);
        saveControl("eld_v2_sbr480", eldV2Sbr480, false);
        saveControl("eld_single_rate", eldSbr, true);
        saveControl("eld_single_rate_to_eld", eld, false);
        saveControl("eld_single_rate_to_ld", ld, false);
    }
    for (const auto& [change, from, to] : std::vector<std::tuple<std::string, const Encoded*, const Encoded*>>{
             {"remove_sbr", &eldV2Sbr, &eldV2}, {"add_sbr", &eldV2, &eldV2Sbr},
             {"rate", &eldV2Sbr44, &eldV2Sbr}, {"length", &eldV2Sbr, &eldV2Sbr480}}) {
        for (const auto [oldLimit, newLimit] : {std::pair{8, 8}, std::pair{2, 1}, std::pair{1, 2}}) {
            const std::string label = "eld_v2_switch_" + change + "_" + std::to_string(oldLimit) + "_" +
                    std::to_string(newLimit);
            saveTransition(label, *from, *to, oldLimit, newLimit, true);
        }
    }
    for (const auto& [format, to] : {std::pair{"eld", &eld}, std::pair{"ld", &ld}}) {
        for (int limit : {1, 2, 8}) {
            const std::string label = std::string("eld_single_rate_to_") + format + "_" + std::to_string(limit);
            saveTransition(label, eldSbr, *to, limit, limit, false);
        }
    }
}

static void saveEldV2Return(const std::filesystem::path& dir, bool comparisonOnly, const Encoded& front,
                             const Encoded& eldV2, const Encoded& eldV2Sbr) {
    for (const auto& [format, eld] : {std::pair{"plain", &eldV2}, std::pair{"sbr", &eldV2Sbr}}) {
        for (int limit : {1, 2, 8}) {
            const auto label = "eld_v2_return_" + std::string(format) + "_" + std::to_string(limit);
            for (int between : {0, 1, 9}) {
                for (const std::string_view end : {"audio_eos", "empty_eos", "drain"}) {
                    // 無修正基準で復帰できた実例は、独立復号とは別に比較する。
                    if (comparisonOnly && (format != std::string_view("plain") || limit != 8 ||
                                           between != 9 || end != "empty_eos")) continue;
                    Session s(limit);
                    s.send(eld->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 9; ++i) s.frame(*eld, i);
                    s.send(front.asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < between; ++i) s.frame(front, i);
                    s.send(eld->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 9; i < 22; ++i) s.frame(*eld, i, i == 21 && end == "audio_eos");
                    if (end == "empty_eos") s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    if (end == "drain") need(s.drain() == C2_OK, "drain after returning to ELDv2");
                    s.save(dir, label + "_" + std::to_string(between) + "_" + std::string(end));
                }
            }
        }
    }
}

// PSの復号履歴と旧workの帰属は、同じASCの上限だけを変更しても維持する。
static void checkPsOutputLimit() {
    const auto ps = encode(29, 2, 48000, 2);
    const auto capture = [&](bool pulse, int limitAt, int returnAt) {
        Session session(2);
        session.send(ps.asc, C2FrameData::FLAG_CODEC_CONFIG);
        std::vector<uint64_t> ids;
        for (int i = 0; i < 30; ++i) {
            if (pulse && i == limitAt) session.intf->maxChannels = 1;
            if (pulse && i == returnAt) session.intf->maxChannels = 2;
            ids.push_back(session.frame(ps, i, i == 29));
        }
        std::vector<std::pair<std::array<int, 3>, std::vector<INT_PCM>>> output;
        for (auto id : ids) {
            need(session.completedFrames.count(id) == 1, "PS incomplete work");
            const auto& buffers = session.works.at(id)->worklets.front()->output.buffers;
            need(buffers.size() == 1, "PS missing PCM work");
            auto view = buffers.front()->data().linearBlocks().front().map().get();
            const auto* pcm = reinterpret_cast<const INT_PCM*>(view.data());
            output.emplace_back(session.formats.at(id), std::vector<INT_PCM>(pcm, pcm + view.capacity() / sizeof(INT_PCM)));
        }
        return output;
    };
    const auto steady = capture(false, 0, 0);
    for (auto [at, back] : {std::pair{1, 2}, std::pair{1, 9}, std::pair{9, 10}, std::pair{9, 15}}) {
        const auto changed = capture(true, at, back);
        for (int i = 0; i < 30; ++i) {
            if (i >= at && i < back) {
                need(changed[i].first[1] == 1 && changed[i].second.size() * 2 == steady[i].second.size(),
                     "PS cap did not return mono PCM for the requested work");
            } else {
                need(changed[i] == steady[i], "PS cap displaced stereo PCM or lost its channel separation");
            }
        }
        need(std::any_of(steady[back + 1].second.begin(), steady[back + 1].second.end(),
                         [](INT_PCM sample) { return sample > 128 || sample < -128; }),
             "PS stereo reference is silent");
        bool separated = false;
        const auto& pcm = steady[back + 1].second;
        for (size_t i = 0; i < pcm.size(); i += 2) {
            separated |= std::abs(static_cast<int>(pcm[i]) - pcm[i + 1]) > 128;
        }
        need(separated, "PS stereo reference lost separation");
    }
}

static void saveDrcAfterEldChange(const std::filesystem::path& dir, bool comparisonOnly,
                                  const Encoded& eldV2, const Encoded& eldV2Sbr) {
    for (int level : {17, 23, 29}) {
        for (int mode : {1, 2}) {
            const auto label = "eld_drc_" + std::to_string(level) + "_" + std::to_string(mode);
            std::optional<Encoded> regularLc;
            for (const std::string_view boundary : {"direct", "drain", "flush"}) {
                const bool light = level == 23 && mode == 1 && boundary == "direct";
                if (comparisonOnly && boundary == "flush") continue;
                if (comparisonOnly && boundary == "drain" && (level != 23 || mode != 1)) continue;
                if (!light && !regularLc) {
                    regularLc = encode(AOT_AAC_LC, 2, 48000, 2, 0, {}, std::nullopt, mode, -level);
                }
                const auto lightLc = light ? encode(AOT_AAC_LC, 2, 48000, 2, 0, {}, std::nullopt, mode, -level, true)
                                           : Encoded{};
                const auto& lc = light ? lightLc : *regularLc;
                Session s(8, false, false, /* heavyCompression */ !light);
                if (comparisonOnly) {
                    s.send(lc.asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 26; ++i) s.frame(lc, i);
                    s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    s.save(dir, label + (light ? "_fresh_light" : "_fresh"));
                    continue;
                }
                s.send(eldV2Sbr.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 9; ++i) s.frame(eldV2Sbr, i);
                s.send(eldV2.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 9; ++i) s.frame(eldV2, i);
                if (boundary == "drain") need(s.drain() == C2_OK, "drain before AAC-LC with DRC");
                if (boundary == "flush") {
                    s.save(dir, label + "_before_flush", true);
                    s.flushAndResume(stereo48);
                }
                s.send(lc.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 26; ++i) s.frame(lc, i);
                s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                s.save(dir, label + "_" + std::string(boundary));
            }
        }
    }
}

static void saveLowerPce(const std::filesystem::path& dir, const std::string& layout, const Encoded& encoded,
                         std::initializer_list<int> limits = {3, 4}) {
    for (int limit : limits) {
        for (bool useAdts : {false, true}) {
            for (int ending = 0; ending < 3; ++ending) {
                Session s(limit, useAdts);
                s.send(encoded.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int au = 0; au < 22; ++au) s.frame(encoded, au, au == 21 && ending == 0);
                if (ending == 1) s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                if (ending == 2) need(s.drain() == C2_OK, "drain PCE with lower back or side");
                s.save(dir, "pce_lower_" + layout + "_" + std::to_string(limit) +
                       (useAdts ? "_adts_" : "_raw_") + std::to_string(ending));
            }
        }
    }
}

static void savePceMixChanges(const std::filesystem::path& dir, const Encoded& frontTone, const Encoded& rearTone) {
    // 切替直後のworkには、境界より前に始まる音も含まれる。
    const auto front = encode(2, 2, 48000, 2, 0, {}, 7);
    const auto rear = encode(2, 2, 48000, 2, 440, {}, 7);
    const std::array placements{
        combined(hex("118004c40400211000"), {&front, &rear}),
        combined(hex("118004c44000211000"), {&front, &rear}),
        combined(hex("118004c80000211000"), {&front, &rear}),
        combined(hex("118004c40400211003ac20d3"), {&front, &rear}),
        combined(hex("118004c40400211003ac6014"), {&front, &rear}),
        combined(hex("118004c40400211003aca05a"), {&front, &rear}),
        combined(hex("118004c44000211003ac20d3"), {&front, &rear}),
        combined(hex("118004c44000211003ac6014"), {&front, &rear}),
        combined(hex("118004c44000211003aca05a"), {&front, &rear}),
    };
    for (size_t layout = 0; layout < placements.size(); ++layout) {
        const auto& first = placements[layout];
        for (bool useAdts : {false, true}) {
            auto name = "pce_mix_change_" + std::to_string(layout) + (useAdts ? "_adts" : "_raw");
            Session prefix(3, useAdts);
            prefix.send(first.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 9; ++i) prefix.frame(first, i, i == 8);
            prefix.save(dir, name + "_prefix");
            Session steady(3, useAdts);
            steady.send(first.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 22; ++i) steady.frame(first, i, i == 21);
            steady.save(dir, name + "_steady");
            for (size_t nextLayout = 0; nextLayout < placements.size(); ++nextLayout) {
                const auto& next = placements[nextLayout];
                Session switched(3, useAdts);
                switched.send(first.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 9; ++i) switched.frame(first, i);
                switched.send(next.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 9; i < 22; ++i) switched.frame(next, i, i == 21);
                switched.save(dir, name + "_to_" + std::to_string(nextLayout));
            }
        }
    }

    // 旧配置のPCMが残っている間に、次のASCが届く場合の各workを照合する。
    const std::array continuous{
        combined(placements[0].asc, {&frontTone, &rearTone}),
        combined(placements[1].asc, {&frontTone, &rearTone}),
        combined(placements[2].asc, {&frontTone, &rearTone}),
    };
    for (bool useAdts : {false, true}) {
        const std::string name = useAdts ? "pce_mix_adts" : "pce_mix_raw";
        for (size_t layout = 0; layout < continuous.size(); ++layout) {
            // rawのside/all_frontはcustom_pce_*_3と同じ入力・終端条件を使う。
            if (!useAdts && layout != 0) continue;
            const auto& input = continuous[layout];
            Session steady(3, useAdts);
            steady.send(input.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 22; ++i) steady.frame(input, i, i == 21);
            steady.save(dir, name + "_tone_" + std::to_string(layout));
        }
        Session rotating(3, useAdts);
        rotating.send(continuous[0].asc, C2FrameData::FLAG_CODEC_CONFIG);
        for (int i = 0; i < 22; ++i) {
            const auto& input = continuous[i < 9 ? 0 : (i - 8) % continuous.size()];
            if (i >= 9) rotating.send(input.asc, C2FrameData::FLAG_CODEC_CONFIG);
            rotating.frame(input, i, i == 21);
        }
        rotating.save(dir, name + "_rotating");
    }
}

using CapFrame = std::pair<std::array<int, 3>, std::vector<INT_PCM>>;

static std::vector<CapFrame> collectCapFrames(Session& session, const std::vector<uint64_t>& ids) {
    need(session.expectedResults.empty(), "AAC cap unreturned work");
    std::vector<CapFrame> output;
    for (uint64_t id : ids) {
        need(session.completedFrames.count(id) == 1, "AAC cap work missing");
        const auto& work = session.works.at(id);
        const auto& result = work->worklets.front()->output;
        need(work->workletsProcessed == 1 &&
             work->input.ordinal.timestamp.peeku() == result.ordinal.timestamp.peeku(),
             "AAC cap work timing changed");
        if (result.buffers.empty()) {
            output.emplace_back(session.formats.at(id), std::vector<INT_PCM>{});
        } else {
            need(result.buffers.size() == 1, "AAC cap unexpected buffer count");
            auto view = result.buffers.front()->data().linearBlocks().front().map().get();
            need(view.capacity() % sizeof(INT_PCM) == 0, "AAC cap PCM length not aligned to samples");
            const auto* pcm = reinterpret_cast<const INT_PCM*>(view.data());
            output.emplace_back(session.formats.at(id),
                    std::vector<INT_PCM>(pcm, pcm + view.capacity() / sizeof(INT_PCM)));
        }
    }
    return output;
}

static void checkFixedLimit(const std::vector<CapFrame>& frames, const Encoded& input, int limit) {
    const int width = limit < input.channels ? (limit == 1 ? 1 : 2) : input.channels;
    const int mask = width == 1 ? 0x4 : width == 2 ? 0xC : width == 4 ? 0x41C : 0xFC;
    const int samples = (input.rate == input.adtsRate ? 1024 : 2048) * width;
    for (const auto& frame : frames) {
        need(frame.first == std::array<int, 3>{input.rate, width, mask} &&
             frame.second.size() == static_cast<size_t>(samples), "AAC fixed cap geometry");
    }
}

// 同一のAACを復号中に出力上限だけを変更する。旧workを排出する目的で
// 復号履歴を失うと、短音が切替直後のworkから欠落する。
static void checkOutputLimitPulse() {
    constexpr int kBoundary = 9;
    constexpr int kWorks = 19;
    using Frame = CapFrame;
    const auto checkInput = [&](const Encoded& input, int low, bool returnAfterOne = false,
                                const Bytes& equivalentAsc = {}) {
        for (bool adts : {false, true}) {
            std::array<std::vector<Frame>, 2> equivalent;
            for (bool resend : {false, true}) {
                auto capture = [&](int oldLimit, int newLimit, bool returnLimit = false, bool equivalent = false) {
                    Session session(oldLimit, adts);
                    session.send(input.asc, C2FrameData::FLAG_CODEC_CONFIG);
                    std::vector<uint64_t> ids;
                    for (int i = 0; i < kWorks; ++i) {
                        if (i == kBoundary) {
                            session.intf->maxChannels = newLimit;
                            if (equivalent) session.send(equivalentAsc, C2FrameData::FLAG_CODEC_CONFIG);
                            else if (resend) session.send(input.asc, C2FrameData::FLAG_CODEC_CONFIG);
                        } else if (returnLimit && i == kBoundary + 1) {
                            session.intf->maxChannels = oldLimit;
                            if (resend) session.send(input.asc, C2FrameData::FLAG_CODEC_CONFIG);
                        }
                        ids.push_back(session.frame(input, i, i == kWorks - 1));
                    }
                    auto output = collectCapFrames(session, ids);
                    for (const auto& frame : output) need(!frame.second.empty(), "AAC cap pulse PCM missing");
                    return output;
                };
                const auto capped = capture(low, low);
                const auto native = capture(input.channels, input.channels);
                checkFixedLimit(capped, input, low);
                checkFixedLimit(native, input, input.channels);
                const auto hasPulse = [](const std::vector<Frame>& output) {
                    return std::any_of(output.begin(), output.end(), [](const Frame& work) {
                        return std::any_of(work.second.begin(), work.second.end(), [](INT_PCM sample) {
                            return sample > 128 || sample < -128;
                        });
                    });
                };
                need(hasPulse(capped) && hasPulse(native), "AAC cap pulse missing from standalone decode");
                for (int first : {low, input.channels}) {
                    const int next = first == low ? input.channels : low;
                    const auto switched = capture(first, next);
                    const auto &old = first == low ? capped : native;
                    const auto &now = first == low ? native : capped;
                    for (int i = 0; i < kWorks; ++i) {
                        const auto &ref = i < kBoundary ? old[i] : now[i];
                        need(switched[i] == ref, "AAC cap change lost or displaced PCM");
                    }
                    if (returnAfterOne) {
                        const auto returned = capture(first, next, true);
                        for (int i = 0; i < kWorks; ++i) {
                            need(returned[i] == (i == kBoundary ? now[i] : old[i]), "AAC cap return displaced PCM");
                        }
                    }
                    if (!equivalentAsc.empty()) {
                        auto& changed = equivalent[first == low ? 0 : 1];
                        if (!resend) changed = capture(first, next, false, true);
                        need(changed == switched, "equivalent ASC interrupted cap transition");
                    }
                }
            }
        }
    };
    for (int rate : {32000, 44100, 48000}) {
        for (int aot : {2, 5}) {
            for (int signaling : {0, 1, 2}) {
                if (aot == 2 && signaling != 2) continue;
                for (int channels : {4, 6}) {
                    const auto input = encode(aot, channels, rate, signaling, 0, {}, 7,
                                              0, 0, false, 192);
                    const Bytes equivalentAsc = rate == 48000 && aot == 2 && channels == 6
                            ? hex("17805dc030") : Bytes{};
                    checkInput(input, channels == 4 ? 3 : 2, false, equivalentAsc);
                }
            }
        }
    }
    // 通常ステレオと前方2 SCEの上限変更にも同じwork単位の対照を使う。
    const auto stereo = encode(2, 2, 48000, 2, 0, {}, 7, 0, 0, false, 192);
    const auto main = encode(2, 1, 48000, 2, 140, {}, 7, 0, 0, false, 192);
    const auto sub = encode(2, 1, 48000, 2, 800, {}, 7, 0, 0, false, 192);
    checkInput(encode(2, 4, 48000, 2, 0, {}, 7, 1, -31, false, 192), 3, true);
    checkInput(stereo, 1);
    checkInput(combined(hex("118004c80000001000"), {&main, &sub}), 1);
}

static void checkEmptyCapEos(Session& session) {
    const auto eos = session.send({}, C2FrameData::FLAG_END_OF_STREAM);
    need(session.completedFrames.count(eos) == 1 &&
         session.works.at(eos)->worklets.front()->output.buffers.empty(),
         "AAC cap empty EOS not completed or returned PCM");
}

static bool allPcmChannelsAudible(const CapFrame& frame, int excludedChannel = -1) {
    const int channels = frame.first[1];
    if (channels <= 0) return false;
    for (int ch = 0; ch < channels; ++ch) {
        if (ch == excludedChannel) continue;
        bool audible = false;
        for (size_t i = ch; i < frame.second.size(); i += channels) {
            const auto sample = frame.second[i];
            if (sample > 128 || sample < -128) {
                audible = true;
                break;
            }
        }
        if (!audible) return false;
    }
    return true;
}

static void checkContinuousFixedAudio(const std::vector<CapFrame>& frames, int damaged = -1) {
    for (int i = 2; i < static_cast<int>(frames.size()); ++i) {
        if (i == damaged) continue;
        // 固定6chのAndroid順では第4チャンネルがLFE。連続音源が通る残りの出力だけを確認する。
        const int lfe = frames[i].first[2] == 0xFC ? 3 : -1;
        need(allPcmChannelsAudible(frames[i], lfe), "AAC cap fixed control lost a channel");
    }
}

static void checkPceControl(const CapFrame& narrow, const CapFrame& wide, int wideMask, bool audible) {
    need(narrow.first == stereo48 && narrow.second.size() == 2048, "AAC cap fixed narrow PCE geometry");
    need(wide.first == std::array<int, 3>{48000, 4, wideMask} && wide.second.size() == 4096,
         "AAC cap fixed wide PCE geometry or channel mask");
    if (audible) {
        need(allPcmChannelsAudible(narrow) && allPcmChannelsAudible(wide), "AAC cap fixed PCE lost a channel");
    }
}

// 開始時の遅延補償、終端排出、破損AUでも、上限変更が旧workのPCMを変えない。
static void checkOutputLimitBoundaries(const Encoded& fixed, const Encoded& fixed6,
                                       const Encoded& implicit4, const Encoded& implicit6,
                                       const Encoded& front, const Encoded& rear, const Encoded& pce) {
    enum class Ending { AudioEos, EmptyEos, Drain };
    const auto checkPceControls = [](const std::vector<CapFrame>& narrow, const std::vector<CapFrame>& wide,
                                     int damaged = -1) {
        for (int i = 0; i < static_cast<int>(narrow.size()); ++i) {
            checkPceControl(narrow[i], wide[i], 0xCC, i >= 2 && i != damaged);
        }
    };
    auto capture = [](const Encoded& input, int oldLimit, int newLimit, int boundary,
                      int count, bool useAdts, bool resend, Ending ending, int damaged = -1,
                      const Bytes& equivalent = {}) {
        Session session(oldLimit, useAdts);
        session.send(input.asc, C2FrameData::FLAG_CODEC_CONFIG);
        std::vector<uint64_t> ids;
        for (int i = 0; i < count; ++i) {
            if (i == boundary) {
                session.intf->maxChannels = newLimit;
                if (resend) session.send(equivalent.empty() ? input.asc : equivalent, C2FrameData::FLAG_CODEC_CONFIG);
            }
            const bool eos = ending == Ending::AudioEos && i == count - 1;
            if (i == damaged) {
                auto raw = input.frames.at(i);
                raw.resize(raw.size() / 2);
                ids.push_back(session.send(useAdts ? adts(raw, input.adtsChannels, input.adtsRate) : raw,
                        eos ? C2FrameData::FLAG_END_OF_STREAM : 0));
            } else {
                ids.push_back(session.frame(input, i, eos));
            }
        }
        if (ending == Ending::EmptyEos) checkEmptyCapEos(session);
        if (ending == Ending::Drain) need(session.drain() == C2_OK, "AAC cap drain");
        return collectCapFrames(session, ids);
    };
    for (bool useAdts : {false, true}) {
        for (bool resend : {false, true}) {
            const auto narrow = capture(fixed, 3, 3, 1, 22, useAdts, resend, Ending::AudioEos);
            const auto native = capture(fixed, 4, 4, 1, 22, useAdts, resend, Ending::AudioEos);
            const auto switched = capture(fixed, 3, 4, 1, 22, useAdts, resend, Ending::AudioEos);
            checkFixedLimit(narrow, fixed, 3);
            checkFixedLimit(native, fixed, 4);
            checkContinuousFixedAudio(narrow);
            checkContinuousFixedAudio(native);
            for (int i = 0; i < 22; ++i) {
                need(switched[i] == (i == 0 ? narrow[i] : native[i]),
                     "AAC cap startup displaced PCM");
            }
            // 代替無音のAUでも旧FDK幅の残りを消費し、後続の正常workをずらさない。
            for (const auto& [input, low] : std::array{std::pair{&fixed, 3}, std::pair{&fixed6, 2},
                                                        std::pair{&implicit4, 3}, std::pair{&implicit6, 3}}) {
                for (int boundary : {1, 2, 9}) {
                    for (int damaged : {boundary, boundary + 1}) {
                        if (input->adtsRate != input->rate && (!resend || damaged != boundary)) continue;
                        const auto capped = capture(*input, low, low, boundary, 14,
                                useAdts, resend, Ending::AudioEos, damaged);
                        const auto native = capture(*input, input->channels, input->channels, boundary, 14,
                                useAdts, resend, Ending::AudioEos, damaged);
                        checkFixedLimit(capped, *input, low);
                        checkFixedLimit(native, *input, input->channels);
                        checkContinuousFixedAudio(capped, damaged);
                        checkContinuousFixedAudio(native, damaged);
                        for (int oldLimit : {low, input->channels}) {
                            const int newLimit = oldLimit == low ? input->channels : low;
                            const auto& previous = oldLimit == low ? capped : native;
                            const auto& steady = oldLimit == low ? native : capped;
                            const auto changed = capture(*input, oldLimit, newLimit, boundary, 14,
                                    useAdts, resend, Ending::AudioEos, damaged);
                            if (input->adtsRate != input->rate && resend) {
                                Bytes padded = input->asc;
                                padded.push_back(0);
                                const auto explicitFrequency = input->channels == 4 ? hex("17802ee020") : hex("17802ee030");
                                for (const auto& asc : {padded, explicitFrequency}) {
                                    const auto equivalent = capture(*input, oldLimit, newLimit, boundary, 14, useAdts, resend,
                                            Ending::AudioEos, damaged, asc);
                                    for (int i = 0; i < 14; ++i) {
                                        need(i == damaged ? equivalent[i].first == changed[i].first &&
                                             equivalent[i].second.size() == changed[i].second.size() : equivalent[i] == changed[i],
                                             "equivalent implicit ASC displaced damaged transition PCM");
                                    }
                                }
                            }
                            for (int i = 0; i < 14; ++i) {
                                if (i == damaged) {
                                    need(changed[i].first == steady[i].first && changed[i].second.size() == steady[i].second.size(),
                                         "AAC cap damaged AU changed format or PCM length");
                                    continue;
                                }
                                const auto& expected = i < boundary ? previous[i] : steady[i];
                                need(changed[i] == expected, "AAC cap damaged AU displaced normal fixed PCM");
                            }
                        }
                    }
                }
            }
            for (auto ending : {Ending::AudioEos, Ending::EmptyEos, Ending::Drain}) {
                const auto unchanged = capture(pce, 4, 4, 9, 10, useAdts, resend, ending);
                const auto narrow = capture(pce, 3, 3, 9, 10, useAdts, resend, ending);
                const auto changed = capture(pce, 4, 3, 9, 10, useAdts, resend, ending);
                checkPceControls(narrow, unchanged);
                for (int i = 0; i < 9; ++i) {
                    need(changed[i] == unchanged[i], "AAC cap terminal changed old PCE PCM");
                }
                need(changed[9] == narrow[9], "AAC cap terminal lost new PCE PCM");
            }
        }
    }
    const auto pceOther = combined(hex("118004c80000211000"), {&front, &rear});
    for (bool useAdts : {false, true}) {
        for (const auto* first : {&pce, &pceOther}) {
            const auto* next = first == &pce ? &pceOther : &pce;
            const auto captureLayout = [&](const Encoded& next, int initial, int middle, int layoutAt,
                                            int capAt, int returnAt, bool resend) {
                Session session(initial, useAdts);
                session.send(first->asc, C2FrameData::FLAG_CODEC_CONFIG);
                std::vector<uint64_t> ids;
                for (int i = 0; i < 22; ++i) {
                    if (i == layoutAt) session.send(next.asc, C2FrameData::FLAG_CODEC_CONFIG);
                    if (i == capAt) {
                        session.intf->maxChannels = middle;
                        if (resend) session.send(i < layoutAt ? first->asc : next.asc, C2FrameData::FLAG_CODEC_CONFIG);
                    }
                    if (i == returnAt) session.intf->maxChannels = initial;
                    ids.push_back(session.frame(i < layoutAt ? *first : next, i, i == 21));
                }
                return collectCapFrames(session, ids);
            };
            const int initialMask = first == &pce ? 0xCC : 0x30C;
            const int switchedMask = first == &pce ? 0x30C : 0xCC;
            const auto checkLayoutControls = [&](const std::vector<CapFrame>& narrow,
                                                 const std::vector<CapFrame>& wide, int layoutAt, int nextMask) {
                for (int i = 0; i < 22; ++i) {
                    checkPceControl(narrow[i], wide[i], i < layoutAt ? initialMask : nextMask, i >= 2);
                }
            };
            std::array<std::vector<CapFrame>, 2> fixed3, fixed4;
            for (const auto& [layoutAt, capAt] : std::array{std::pair{9, 9}, std::pair{9, 10}, std::pair{10, 9}}) {
                for (bool resend : {false, true}) {
                    std::vector<CapFrame> resend3, resend4;
                    auto& narrow = resend ? resend3 : fixed3[layoutAt - 9];
                    auto& wide = resend ? resend4 : fixed4[layoutAt - 9];
                    if (resend || narrow.empty()) {
                        narrow = captureLayout(*next, 3, 3, layoutAt, capAt, 15, resend);
                        wide = captureLayout(*next, 4, 4, layoutAt, capAt, 15, resend);
                        checkLayoutControls(narrow, wide, layoutAt, switchedMask);
                    }
                    for (int initial : {3, 4}) {
                        const auto changed = captureLayout(*next, initial, 7 - initial, layoutAt, capAt, 15, resend);
                        for (int i = 0; i < 22; ++i) {
                            int cap = i < capAt || i >= 15 ? initial : 7 - initial;
                            need(changed[i] == (cap == 3 ? narrow[i] : wide[i]),
                                 "AAC cap PCE layout displaced PCM");
                        }
                    }
                }
            }
            if (first != &pce) continue;
            const auto narrow = captureLayout(fixed, 3, 3, 10, 9, -1, false);
            const auto wide = captureLayout(fixed, 4, 4, 10, 9, -1, false);
            checkLayoutControls(narrow, wide, 10, 0x41C);
            for (int returnAt : {-1, 10}) {
                const auto changed = captureLayout(fixed, 3, 4, 10, 9, returnAt, false);
                for (int i = 0; i < 22; ++i) {
                    const auto& expected = i < 9 || (returnAt == 10 && i >= 10) ? narrow[i] : wide[i];
                    if (i == returnAt) {
                        // 固定3対照はASC変更時に排出するため、切替最初の補間波形だけは同一としない。
                        need(changed[i].first == expected.first && changed[i].second.size() == expected.second.size(),
                             "AAC cap PCE to fixed layout changed first new work geometry");
                        need(allPcmChannelsAudible(changed[i]),
                             "AAC cap PCE to fixed layout first new work lost a channel");
                        // 補間中は同じ波形を要求せず、左右の対応が逆側より近いことだけを確認する。
                        int64_t aligned = 0;
                        int64_t swapped = 0;
                        for (size_t sample = 0; sample < changed[i].second.size(); ++sample) {
                            const int value = changed[i].second[sample];
                            aligned += std::abs(value - expected.second[sample]);
                            swapped += std::abs(value - expected.second[sample ^ 1]);
                        }
                        need(aligned < swapped, "AAC cap PCE to fixed layout first new work lost stereo mapping");
                    } else {
                        need(changed[i] == expected, "AAC cap PCE to fixed layout displaced PCM");
                    }
                }
            }
        }
    }
    for (int damaged : {9, 10}) {
        const auto steady = capture(pce, 3, 3, 9, 22, false, false, Ending::AudioEos, damaged);
        const auto previous = capture(pce, 4, 4, 9, 22, false, false, Ending::AudioEos, damaged);
        const auto switched = capture(pce, 4, 3, 9, 22, false, false, Ending::AudioEos, damaged);
        checkPceControls(steady, previous, damaged);
        for (int i = 0; i < 22; ++i) {
            if (i == damaged) {
                need(!steady[i].second.empty() && switched[i].first == steady[i].first &&
                     switched[i].second.size() == steady[i].second.size(),
                     "AAC cap damaged PCE AU changed format or PCM length");
                continue;
            }
            const auto& expected = i < 9 ? previous[i] : steady[i];
            need(!expected.second.empty() && switched[i] == expected,
                 "AAC cap damaged AU displaced normal PCE PCM");
        }
    }
}

// 通常ELDのSBR履歴も上限のみの変更では切らない。
static void checkEldOutputLimitPulse() {
    constexpr int boundary = 9;
    constexpr int count = 18;
    for (int channels : {2, 3, 4, 6}) {
        for (int ratio : {1, 2}) {
            for (int length : {480, 512}) {
                const auto input = encode(AOT_ER_AAC_ELD, channels, 48000, 2, 0,
                                          {ratio, length, false}, 8, 0, 0, false, 192);
                for (int ending : {0, 1, 2}) {
                    const auto capture = [&](int oldLimit, int newLimit) {
                        Session session(oldLimit);
                        session.send(input.asc, C2FrameData::FLAG_CODEC_CONFIG);
                        std::vector<uint64_t> ids;
                        for (int i = 0; i < count; ++i) {
                            if (i == boundary) session.intf->maxChannels = newLimit;
                            ids.push_back(session.frame(input, i, ending == 0 && i == count - 1));
                        }
                        if (ending == 1) checkEmptyCapEos(session);
                        if (ending == 2) need(session.drain() == C2_OK, "ELD cap drain");
                        return collectCapFrames(session, ids);
                    };
                    const auto mono = capture(1, 1);
                    const auto stereo = capture(2, 2);
                    for (int width : {1, 2}) {
                        const auto& fixed = width == 1 ? mono : stereo;
                        bool hasPulse = false;
                        for (const auto& frame : fixed) {
                            need(frame.first == std::array<int, 3>{48000, width, width == 1 ? 0x4 : 0xC} &&
                                 frame.second.size() == static_cast<size_t>(length * ratio * width),
                                 "ELD fixed cap geometry");
                            hasPulse |= std::any_of(frame.second.begin(), frame.second.end(),
                                                   [](INT_PCM pcm) { return pcm > 128 || pcm < -128; });
                        }
                        need(hasPulse, "ELD fixed cap pulse missing");
                    }
                    for (int initial : {1, 2}) {
                        const auto changed = capture(initial, 3 - initial);
                        for (int i = 0; i < count; ++i) {
                            const auto& expected = ((i < boundary ? initial : 3 - initial) == 1 ? mono : stereo)[i];
                            need(!expected.second.empty() && changed[i] == expected,
                                 "ELD cap displaced PCM");
                        }
                    }
                }
            }
        }
    }
}

int main(int argc, char** argv) {
    try {
        const bool comparisonOnly = argc == 3 && std::string_view(argv[2]) == "--baseline";
        need(argc == 2 || comparisonOnly, "results directory and optional --baseline required");
        std::filesystem::path dir = argv[1];
        std::filesystem::create_directories(dir);
        const auto lc1 = encode(2, 1, 24000), lc2 = encode(2, 2, 24000);
        const auto front = encode(2, 2, 48000), rear1 = encode(2, 1, 48000, 2, 440),
                   rear2 = encode(2, 2, 48000, 2, 440);
        const auto pce3 = combined(hex("118004c40400200000"), {&front, &rear1});
        const auto pce4 = combined(hex("118004c40400211000"), {&front, &rear2});
        if (!comparisonOnly) {
            Session resetBeforeStart(8, false, true);
            resetBeforeStart.send(front.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 22; i++) resetBeforeStart.frame(front, i, i == 21);
            resetBeforeStart.save(dir, "front_reset_before_start");
        }
        const auto fixed3 = encode(2, 3, 48000), fixed4 = encode(2, 4, 48000);
        need(fixed3.asc.size() >= 2 && ((fixed3.asc[1] >> 3) & 0xf) == 3, "fixed 3ch ASC");
        need(fixed4.asc.size() >= 2 && ((fixed4.asc[1] >> 3) & 0xf) == 4, "fixed 4ch ASC");
        const auto he = encode(5, 2, 48000), ps = encode(29, 2, 48000),
                   implicitPs = encode(29, 2, 48000, 0);
        const auto monoHe = encode(5, 1, 48000);
        const auto eldV2 = encode(AOT_ER_AAC_ELD, 2, 48000);
        const auto eldV2Sbr = encode(AOT_ER_AAC_ELD, 2, 48000, 2, 0, {2});
        const std::vector<std::pair<std::string, const Encoded*>> fixtures{
            {"lc1", &lc1},
            {"lc2", &lc2},
            {"pce3", &pce3},
            {"pce4", &pce4},
            {"fixed3", &fixed3},
            {"fixed4", &fixed4},
            {"he", &he},
            {"ps", &ps},
            {"implicit_ps", &implicitPs},
            {"eld_v2", &eldV2},
            {"eld_v2_sbr", &eldV2Sbr},
            {"front", &front},
            {"rear1", &rear1},
            {"rear2", &rear2}};
        for (const auto& [name, e] : fixtures) {
            for (bool same : {false, true}) {
                if (comparisonOnly && same && e != &eldV2 && e != &eldV2Sbr) continue;
                Session s;
                s.send(e->asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 22; i++) {
                    if (same && i == 9)
                        s.send(e->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    s.frame(*e, i, i == 21);
                }
                s.save(dir, name + (same ? "_same" : "_normal"));
            }
        }
        // aac_elements.rsのcoded_spectra fixture: 個別符号化した主440Hz・副1100Hzの前方2 SCE。
        // TISが同じ入力から合成するASCで、通常CPEとは別に実C2の遅延リングとEOSまで通す。
        const auto dualSce = hex(
            "fff94c0014dffc0108328967a73cff7ffebfcfffa7f3492b833cf77372eb771cea94df91"
            "f29e749d8d9e7e69e79564aef9294b592c35588def5121a8b4ae88b10ce0bd848b245128"
            "c82608c84808ae80014a81000a02b400bd0ca1f993e3dfcfe97bf1e3fff57effffe7d9af"
            "1e78def5cc5e638e6eaa4b1487a21d612f4ebd695d72534a7354d78f5d208a0320b2d140"
            "4c69125222600924104c50009a62404000480b8b01c0");
        Session dual(8, true);
        dual.send(hex("118004c80000001000"), C2FrameData::FLAG_CODEC_CONFIG);
        for (int i = 0; i < 22; i++)
            dual.send(dualSce, i == 21 ? C2FrameData::FLAG_END_OF_STREAM : 0);
        dual.save(dir, "dual_sce");

        std::array<Encoded, 6> implicitHeInputs;
        for (int channels = 1; channels <= 6; ++channels) {
            implicitHeInputs[channels - 1] = encode(5, channels, 48000, 0);
            const auto& implicitHe = implicitHeInputs[channels - 1];
            const auto pce = channels == 2 ? hex("1300058400002000") : hex("1300058400000000");
            for (bool usePce : {false, true}) {
                if (usePce && channels > 2) continue;
                const auto& asc = usePce ? pce : implicitHe.asc;
                for (int limit : {1, 2, 8}) {
                    for (int ending = 0; ending < 3; ++ending) {
                        for (int resendAt : {0, 2, 3, 9}) {
                            if (comparisonOnly && resendAt != 0) continue;
                            if (!usePce && resendAt > 2 && (channels != 2 || limit != 2)) continue;
                            Session s(limit);
                            s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                            for (int i = 0; i < 15; ++i) {
                                if (resendAt != 0 && i == resendAt)
                                    s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                                s.frame(implicitHe, i, i == 14 && ending == 0);
                            }
                            if (ending == 1) s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                            if (ending == 2) need(s.drain() == C2_OK, "drain continued implicit HE");
                            const std::string prefix = usePce ? "implicit_he_pce_c" : "implicit_he_c";
                            s.save(dir, prefix + std::to_string(channels) + "_l" + std::to_string(limit) +
                                   "_e" + std::to_string(ending) + "_r" + std::to_string(resendAt));
                        }
                    }
                }
            }
        }

        // CSD直後の6 AUを同じ終端条件で送り、最後の遅延workまで取得する。
        auto finishSix = [](Session& s, const Encoded& next, int ending) {
            for (int au = 0; au < 6; ++au) s.frame(next, au, au == 5 && ending == 0);
            if (ending == 1) s.send({}, C2FrameData::FLAG_END_OF_STREAM);
            if (ending == 2) need(s.drain() == C2_OK, "drain after resuming AAC");
        };
        const auto hePulse = encode(5, 1, 48000, 0, 0, {}, 5);
        const auto psPulse = encode(29, 2, 48000, 0, 0, {}, 4);
        for (const auto* source : {&hePulse, &psPulse}) {
            for (bool usePce : {false, true}) {
                const auto asc = usePce ? hex("1300058400000000") : source->asc;
                for (bool useAdts : {false, true}) {
                    auto previous = *source;
                    auto next = lc1;
                    if (usePce) previous.adtsChannels = next.adtsChannels = 0;
                    const std::string family = source == &hePulse ? "he" : "ps";
                    const auto name = "implicit_lc_raise_" + family + (usePce ? "_pce" : "") +
                            (useAdts ? "_adts" : "");
                    if (comparisonOnly) {
                        Session old(1, useAdts);
                        old.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                        for (int au = 0; au < 9; ++au) old.frame(previous, au);
                        need(old.drain() == C2_OK, "drain old AAC pulse independently");
                        old.save(dir, name + "_before");
                        // HEとPSはこの独立LC区間でASC・入力・操作が同じ。
                        if (source != &hePulse) continue;
                        for (int ending = 0; ending < 3; ++ending) {
                            Session resumed(1, useAdts);
                            resumed.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                            finishSix(resumed, next, ending);
                            resumed.save(dir, name + "_lc_" + std::to_string(ending));
                        }
                    } else {
                        for (int limit = 2; limit <= 8; ++limit) {
                            for (int ending = 0; ending < 3; ++ending) {
                                Session s(1, useAdts);
                                s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                                for (int au = 0; au < 9; ++au) s.frame(previous, au);
                                s.intf->maxChannels = limit;
                                s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                                finishSix(s, next, ending);
                                s.save(dir, name + "_" + std::to_string(limit) + "_" + std::to_string(ending));
                            }
                        }
                    }
                }
            }
        }

        for (int kind = 0; kind <= 6; ++kind) {
            const bool psSource = kind == 0;
            const int channels = psSource ? 1 : kind;
            const auto& implicit = psSource ? implicitPs : implicitHeInputs[channels - 1];
            auto lc = channels == 1 ? lc1 : channels == 2 ? lc2 : encode(2, channels, 24000);
            lc.frames.front().resize(lc.frames.front().size() / 2);
            for (bool usePce : {false, true}) {
                if (usePce && channels > 2) continue;
                const auto asc = usePce ? (channels == 2 ? hex("1300058400002000") : hex("1300058400000000"))
                                        : implicit.asc;
                auto previous = implicit;
                lc.adtsChannels = usePce ? 0 : channels;
                if (usePce) previous.adtsChannels = 0;
                for (bool useAdts : {false, true}) {
                    for (int limit : {1, 2, 8}) {
                        for (int ending = 0; ending < 3; ++ending) {
                            Session s(limit, useAdts);
                            s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                            for (int au = 0; au < 9; ++au) s.frame(previous, au);
                            s.flushAndResume(s.deliveredFormat);
                            s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                            finishSix(s, lc, ending);
                            const auto name = "implicit_lc_flush_" + std::to_string(kind) + (usePce ? "_pce" : "") +
                                    (useAdts ? "_adts" : "") + "_" + std::to_string(limit) + "_" + std::to_string(ending);
                            s.save(dir, name);
                        }
                        for (int damaged : {1, 2}) {
                            auto next = lc;
                            if (damaged == 2) next.frames[1].resize(next.frames[1].size() / 2);
                            Session s(limit, useAdts);
                            s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                            for (int au = 0; au < 9; ++au) s.frame(previous, au);
                            need(s.drain(SimpleC2Component::DRAIN_COMPONENT_NO_EOS) == C2_OK,
                                 "non-EOS drain before repeated AAC CSD");
                            s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                            finishSix(s, next, 0);
                            const auto name = "implicit_lc_drain_" + std::to_string(kind) + (usePce ? "_pce" : "") +
                                    (useAdts ? "_adts" : "") + "_" + std::to_string(limit) + "_" + std::to_string(damaged);
                            s.save(dir, name);
                        }
                    }
                }
            }
        }

        // 固定構成と等価な、24 kHzコアのPCE表記。
        const std::array<Bytes, 6> sameLayoutPce{
            hex("1300058400000000"), hex("1300058400002000"), hex("130005880000010000"),
            hex("13000588040001008000"), hex("13000588040001088000"), hex("13000588050001088000"),
        };
        for (int kind = 0; kind <= 6; ++kind) {
            const int channels = std::max(kind, 1);
            const auto& implicit = kind == 0 ? implicitPs : implicitHeInputs[channels - 1];
            const auto& pce = sameLayoutPce[channels - 1];
            for (bool usePce : {false, true}) {
                if (usePce && channels > 2) continue;
                const auto& asc = usePce ? pce : implicit.asc;
                auto stream = implicit;
                if (usePce) stream.adtsChannels = 0;
                for (bool useAdts : {false, true}) {
                    for (int limit : {1, 2, 8}) {
                        for (int ending = 0; ending < 3; ++ending) {
                            for (int resend : {0, 1, 2, 3, 9}) {
                                if (comparisonOnly != (resend == 0)) continue;
                                Session s(limit, useAdts);
                                s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                                for (int au = 0; au < 9; ++au) s.frame(stream, au);
                                s.flushAndResume(s.deliveredFormat);
                                for (int au = 0; au < 13; ++au) {
                                    if (au == resend && resend != 0) s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                                    s.frame(stream, au + 9, au == 12 && ending == 0);
                                }
                                if (ending == 1) s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                                if (ending == 2) need(s.drain() == C2_OK, "drain after late HE CSD");
                                s.save(dir, "implicit_he_late_" + std::to_string(kind) + (usePce ? "_pce" : "") +
                                       (useAdts ? "_adts" : "") + "_" + std::to_string(limit) + "_" +
                                       std::to_string(ending) + "_" + std::to_string(resend));
                            }
                        }
                    }
                }
            }
            {
                auto padded = implicit.asc;
                padded.push_back(0);
                std::vector<std::pair<Bytes, Bytes>> equivalents{{implicit.asc, pce}, {pce, implicit.asc},
                                                                 {implicit.asc, padded}};
                if (channels <= 2) {
                    const auto numbered = hex(channels == 2 ? "17802ee010" : "17802ee008");
                    auto comment = pce;
                    comment.back() = 1;
                    comment.push_back('a');
                    auto another = comment;
                    another.back() = 'b';
                    auto tagged = pce;
                    tagged.at(2) |= 0x10;
                    equivalents.insert(equivalents.end(), {{implicit.asc, numbered}, {numbered, implicit.asc},
                            {pce, comment}, {comment, pce}, {comment, another}, {pce, tagged}});
                }
                for (int limit : {1, 2, 8}) {
                    for (int ending = 0; ending < 3; ++ending) {
                        for (size_t index = 0; index < equivalents.size(); ++index) {
                            if (comparisonOnly && (kind != 0 || index != 0)) continue;
                            const auto& [first, next] = equivalents[index];
                            Session s(limit);
                            s.send(first, C2FrameData::FLAG_CODEC_CONFIG);
                            for (int au = 0; au < 15; ++au) {
                                if (!comparisonOnly && au == 2) s.send(next, C2FrameData::FLAG_CODEC_CONFIG);
                                s.frame(implicit, au, au == 14 && ending == 0);
                            }
                            if (ending == 1) s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                            if (ending == 2) need(s.drain() == C2_OK, "drain after equivalent HE ASC");
                            s.save(dir, "implicit_he_equivalent_" + std::to_string(kind) + "_" +
                                   std::to_string(limit) + "_" + std::to_string(ending) + "_" +
                                   (comparisonOnly ? "ref" : std::to_string(index)));
                        }
                    }
                }
            }
        }

        if (!comparisonOnly) {
            const auto& he2 = implicitHeInputs[1];
            const auto& he3 = implicitHeInputs[2];
            const auto& he4 = implicitHeInputs[3];
            for (const auto& [source, pce, oldLimit, newLimit] :
                 std::vector<std::tuple<const Encoded*, bool, int, int>>{
                     {&he2, true, 8, 1}, {&he3, false, 2, 8}, {&he4, false, 8, 1}, {&he4, false, 8, 2}}) {
                auto stream = *source;
                if (pce) {
                    stream.asc = sameLayoutPce[stream.channels - 1];
                    stream.adtsChannels = 0;
                }
                for (bool useAdts : {false, true}) {
                    for (int count : {1, 2}) {
                        for (bool changeLimit : {false, true}) {
                            if (!changeLimit && stream.channels == 4 && newLimit == 2) continue;
                            Session s(oldLimit, useAdts);
                            s.send(stream.asc, C2FrameData::FLAG_CODEC_CONFIG);
                            for (int au = 0; au < 9; ++au) s.frame(stream, au);
                            s.intf->maxChannels = changeLimit ? newLimit : oldLimit;
                            s.send(stream.asc, C2FrameData::FLAG_CODEC_CONFIG);
                            auto damaged = stream;
                            for (int au = 9; au < 9 + count; ++au)
                                damaged.frames[au].resize(damaged.frames[au].size() / 2);
                            for (int au = 9; au < 15; ++au) s.frame(damaged, au);
                            s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                            s.save(dir, "implicit_bad_new_limit_" + std::to_string(stream.channels) + "_" +
                                   std::to_string(newLimit) + "_" + std::to_string(count) + (useAdts ? "_adts" : "") +
                                   (changeLimit ? "" : "_fixed"));
                        }
                    }
                }
            }
        }

        const auto& implicitHeMono = implicitHeInputs[0];
        const auto& implicitHeStereo = implicitHeInputs[1];
        const std::array<const Encoded*, 3> implicitStreams{&implicitPs, &implicitHeMono, &implicitHeStereo};
        const std::array<const Encoded*, 3> explicitStreams{&ps, &monoHe, &he};
        for (size_t kind = 0; kind < implicitStreams.size(); ++kind) {
            auto stream = *implicitStreams[kind];
            const bool stereoCore = kind == 2;
            const auto oldCsd = hex(stereoCore ? "1300058400002000" : "1300058400000000");
            const auto newCsd = hex(stereoCore ? "1300058400002200" : "1300058400000200");
            stream.adtsChannels = 0;
            for (bool useAdts : {false, true}) {
                for (int limit : {1, 2, 8}) {
                    for (bool drainBeforeFlush : {false, true}) {
                        // 固定版でCSV/PCMが一致する対照はraw・drainなしを共用する。
                        if (comparisonOnly && (limit == 1 || kind == 1) &&
                            (useAdts || drainBeforeFlush || (kind == 1 && limit == 8))) continue;
                        Session s(limit, useAdts);
                        s.send(oldCsd, C2FrameData::FLAG_CODEC_CONFIG);
                        for (int au = 0; au < 9; ++au) s.frame(stream, au);
                        s.send(newCsd, C2FrameData::FLAG_CODEC_CONFIG);
                        if (drainBeforeFlush) {
                            need(s.drain() == C2_OK, "drain after PCE before flush");
                            need(s.expectedResults.empty(), "unreturned work after PCE drain before flush");
                        }
                        s.flushAndResume(s.deliveredFormat);
                        for (int au = 9; au < 22; ++au) {
                            auto payload = stream.frames.at(au);
                            need((payload.front() & 0x1E) == 0, "unexpected original channel element tag");
                            payload.front() |= 2; // CPE/SCEのタグを0から1に変える。
                            s.send(useAdts ? adts(payload, 0, stream.adtsRate) : payload);
                        }
                        s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                        s.save(dir, "pce_accepted_before_flush_" + std::to_string(kind) + "_" +
                               std::to_string(limit) + (useAdts ? "_adts" : "_raw") +
                               (drainBeforeFlush ? "_drain" : ""));
                    }
                }
            }
        }
        const auto bottomBack = combined(hex("118004c40400200003ac20d3"), {&front, &rear1});
        const auto lowerRear = encode(2, 1, 48000, 2, 660);
        const auto lowerFront = encode(2, 1, 48000);
        const auto lowerMiddle = encode(2, 2, 48000, 2, 220);
        const auto bottomBack4 = combined(hex("118004c8040001008003ac080b"), {&lowerFront, &lowerMiddle, &lowerRear});
        const auto splitFront = combined(hex("118004c8040000110003ac187b"), {&lowerFront, &rear1, &lowerRear});
        for (const auto& [layout, source] : std::array<std::pair<const char*, const Encoded*>, 3>{{
                     {"3", &bottomBack}, {"4", &bottomBack4}, {"3_split_front", &splitFront}}}) {
            for (bool useAdts : {false, true}) {
                for (int limit : {1, 2, 3}) {
                    if (limit == 3 && (comparisonOnly || source->channels != 4)) continue;
                    for (int ending = 0; ending < 3; ++ending) {
                        // split frontの固定版では搬送と音声EOS/drainで出力が一致する。
                        if (comparisonOnly && std::string_view(layout) == "3_split_front" &&
                            (useAdts || ending == 2)) continue;
                        Session s(limit, useAdts);
                        s.send(source->asc, C2FrameData::FLAG_CODEC_CONFIG);
                        for (int au = 0; au < 22; ++au) s.frame(*source, au, au == 21 && ending == 0);
                        if (ending == 1) s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                        if (ending == 2) need(s.drain() == C2_OK, "drain PCE with lower rear channel");
                        s.save(dir, std::string("pce_bottom_back_") + layout + "_" + std::to_string(limit) +
                               (useAdts ? "_adts_" : "_raw_") + std::to_string(ending));
                    }
                }
            }
        }
        if (comparisonOnly) {
            for (size_t i = 0; i < implicitStreams.size(); ++i) {
                for (int limit = 1; limit <= 8; ++limit) {
                    Session old(limit);
                    old.send(implicitStreams[i]->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int au = 0; au < 9; ++au) old.frame(*implicitStreams[i], au);
                    need(old.drain() == C2_OK, "drain fixed implicit HE");
                    old.save(dir, "implicit_extension_prefix_" + std::to_string(i) + "_" + std::to_string(limit));

                    Session resumed(limit);
                    resumed.send(explicitStreams[i]->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int au = 0; au < 13; ++au) resumed.frame(*explicitStreams[i], au);
                    resumed.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    resumed.save(dir, "explicit_extension_resume_" + std::to_string(i) + "_" + std::to_string(limit));
                }
            }
        }
        if (!comparisonOnly) {
            const auto original = hex("118004c80000001000");
            Bytes shifted(dualSce.begin() + 7, dualSce.end());
            shifted.front() = 0x05; // 最初のSCEの要素タグを0から2へ変更。
            auto updatePce = hex("a0990000008200");
            updatePce.insert(updatePce.end(), shifted.begin(), shifted.end());
            for (int limit = 1; limit <= 8; ++limit) {
                const int width = std::min(limit, 2);
                for (const std::string_view boundary : {"direct", "flush", "drain"}) {
                    Session s(limit, true);
                    s.send(original, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 3; ++i) s.send(dualSce);
                    s.send(adts(updatePce, 0, 48000));
                    for (int i = 4; i < 9; ++i) s.send(adts(shifted, 0, 48000));
                    const auto fixture = "dual_sce_restore_" + std::string(boundary) + std::to_string(limit);
                    if (boundary == "flush") {
                        s.save(dir, fixture + "_before", true);
                        s.flushAndResume({48000, width, width == 1 ? 0x4 : 0xC});
                    }
                    if (boundary == "drain") need(s.drain() == C2_OK, "drain before restoring ASC tags");
                    s.send(original, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 16; ++i) s.send(dualSce);
                    s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    s.save(dir, fixture);
                }
            }

            for (const auto* implicit : {&implicitHeMono, &implicitHeStereo}) {
                const bool stereo = implicit->channels == 2;
                const auto asc = stereo ? hex("1300058400002000") : hex("1300058400000000");
                const auto inBandPce = stereo ? hex("a0b08000048000") : hex("a0b08000008000");
                for (int limit : {1, 2, 8}) {
                    Session s(limit);
                    s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 15; ++i) {
                        if (i == 9) s.send(asc, C2FrameData::FLAG_CODEC_CONFIG);
                        if (i < 3 || i >= 9) {
                            s.frame(*implicit, i);
                            continue;
                        }
                        Bytes shifted = implicit->frames.at(i);
                        shifted.front() = (shifted.front() & 0xE1) | 0x04;  // タグ0を2に変更。
                        if (i == 3) shifted.insert(shifted.begin(), inBandPce.begin(), inBandPce.end());
                        s.send(shifted);
                    }
                    s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    s.save(dir, "implicit_he_pce_tag_c" + std::to_string(implicit->channels) +
                           "_l" + std::to_string(limit));
                }
            }

            for (size_t from = 0; from < implicitStreams.size(); ++from) {
                const auto& implicit = *implicitStreams[from];
                for (int oldLimit = 1; oldLimit <= 8; ++oldLimit) {
                    const auto source = std::to_string(from) + "_" + std::to_string(oldLimit);
                    Session control(oldLimit);
                    control.send(implicit.asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 9; ++i) control.frame(implicit, i);
                    need(control.drain() == C2_OK, "drain standalone implicit HE");
                    control.save(dir, "implicit_extension_prefix_" + source);
                    for (size_t to = 0; to < explicitStreams.size(); ++to) {
                        if ((from == 2) != (to == 2)) continue;
                        const auto& explicitStream = *explicitStreams[to];
                        for (int newLimit = 1; newLimit <= 8; ++newLimit) {
                            if ((oldLimit == 1) != (newLimit == 1)) continue;
                            for (const std::string_view operation : {"eos", "drain", "flush"}) {
                                Session s(oldLimit);
                                s.send(implicit.asc, C2FrameData::FLAG_CODEC_CONFIG);
                                for (int i = 0; i < 9; ++i) s.frame(implicit, i);
                                s.intf->maxChannels = newLimit;
                                s.send(explicitStream.asc, C2FrameData::FLAG_CODEC_CONFIG);
                                const auto name = "implicit_to_explicit_" + source + "_" + std::to_string(to) +
                                        "_" + std::to_string(newLimit) + "_" + std::string(operation);
                                if (operation == "flush") {
                                    s.save(dir, name + "_before");
                                    const int width = std::min(2, oldLimit);
                                    s.flushAndResume({48000, width, width == 1 ? 0x4 : 0xC});
                                    for (int i = 0; i < 13; ++i) s.frame(explicitStream, i);
                                }
                                if (operation == "drain") {
                                    need(s.drain() == C2_OK, "drain after implicit to explicit CSD");
                                } else {
                                    s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                                }
                                s.save(dir, name);
                            }
                        }
                    }
                }
            }
            for (const auto& [name, extended, plain] :
                 std::vector<std::tuple<std::string, const Encoded*, const Encoded*>>{
                     {"ps", &implicitPs, &lc1}, {"he_mono", &implicitHeMono, &lc1},
                     {"he_stereo", &implicitHeStereo, &lc2}}) {
                need(extended->asc == plain->asc, "implicit SBR uses the LC core ASC");
                for (const std::string_view boundary : {"direct", "flush", "drain"}) {
                    Session s(2);
                    s.send(extended->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 9; ++i) s.frame(*extended, i);
                    const auto fixture = "implicit_" + name + "_to_lc_" + std::string(boundary);
                    if (boundary == "flush") {
                        s.save(dir, fixture + "_before", true);
                        s.flushAndResume(stereo48);
                    }
                    if (boundary == "drain") need(s.drain() == C2_OK, "drain before restoring the LC core");
                    s.send(plain->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 16; ++i) s.frame(*plain, i);
                    s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    s.save(dir, fixture);
                }
            }
        }

        // flushで旧workを返した後も、受理済みのASCで次の入力を処理できる。
        for (bool failOnce : {false, true}) {
            Session flushed;
            flushed.send(ps.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 9; i++) flushed.frame(ps, i);
            if (!failOnce) flushed.send(ps.asc, C2FrameData::FLAG_CODEC_CONFIG);
            flushDecodeFailures = failOnce ? 1 : 0;
            flushed.flushAndResume(stereo48);
            for (int i = 9; i < 22; i++) flushed.frame(ps, i, i == 21);
            need(flushDecodeFailures == 0, "flush failure was not injected");
            flushed.save(dir, failOnce ? "ps_flush_fault" : "ps_flush");
        }

        for (const auto& [name, encoded] : std::vector<std::pair<std::string, const Encoded*>>{
                 {"lc", &front}, {"ps", &ps}}) {
            for (int failures : {0, 1, 2}) {
                Session flushed;
                flushed.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 9; i++) {
                    if (i == 7) flushed.pool->failures = failures;
                    // i == 7からの確保失敗は、その時点で返す遅延出力ID 6から発生する。
                    const auto expected = i >= 5 && i < 5 + failures ? C2_NO_MEMORY : C2_OK;
                    flushed.send(encoded->frames.at(i), 0, expected);
                }
                const auto failedWorks = std::count_if(flushed.works.begin(), flushed.works.end(),
                        [](const auto& entry) { return entry.second->result == C2_NO_MEMORY; });
                need(flushed.pool->failures == 0 && failedWorks == failures, "allocation failure work count");
                const auto fixture = name + "_pool_" + std::to_string(failures);
                std::ofstream flushStats(dir / (fixture + ".flush"));
                if (failures < 2) {
                    // 既に返したID 7のPCM電力を、固定版の同じworkと比較するために保存する。
                    const auto& recovered = *flushed.works.at(7);
                    const auto& buffers = recovered.worklets.front()->output.buffers;
                    need(recovered.workletsProcessed == 1 && recovered.result == C2_OK && buffers.size() == 1,
                         "allocation recovery PCM before flush");
                    auto view = buffers.front()->data().linearBlocks().front().map().get();
                    const size_t samples = name == "lc" ? 2048 : 4096;
                    need(view.error() == C2_OK && view.capacity() == samples * sizeof(int16_t),
                         "allocation recovery PCM length before flush");
                    uint64_t energy = 0;
                    for (size_t offset = 0; offset < view.capacity(); offset += sizeof(int16_t)) {
                        int16_t sample;
                        std::memcpy(&sample, view.data() + offset, sizeof(sample));
                        energy += sample * sample;
                    }
                    flushStats << energy << '\n';
                }
                const auto beforeFlush = flushDecodeCalls;
                flushed.flushAndResume(stereo48);
                flushed.frame(*encoded, 9);
                flushStats << flushDecodeCalls - beforeFlush << '\n';
                for (int i = 10; i < 22; i++) flushed.frame(*encoded, i, i == 21);
                flushed.save(dir, fixture);
            }
        }
        auto saveCsdChange = [&](const std::string& name, const Encoded& first, const Encoded& second,
                                 int limit = 8, int nextLimit = 0) {
            Session switched(limit);
            switched.send(first.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 9; i++) switched.frame(first, i);
            if (nextLimit > 0) switched.intf->maxChannels = nextLimit;
            switched.send(second.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 9; i < 22; i++) switched.frame(second, i, i == 21);
            switched.save(dir, name);
        };
        for (const auto& [name, other] : std::vector<std::pair<std::string, const Encoded*>>{
                 {"mono_he", &monoHe}, {"ps", &ps}}) {
            saveCsdChange(name + "_from_he", he, *other);
            saveCsdChange(name + "_to_he", *other, he);
        }
        const auto fixed4_44100 = encode(2, 4, 44100), front44100 = encode(2, 2, 44100);
        saveCsdChange("fixed4_rate_up", fixed4_44100, fixed4);
        saveCsdChange("fixed4_rate_down", fixed4, fixed4_44100);
        if (!comparisonOnly) {
            savePceMixChanges(dir, front, rear2);
            Session prefix(2);
            prefix.send(front.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 9; ++i) prefix.frame(front, i, i == 8);
            prefix.save(dir, "front_csd_prefix2");
            auto feedSwitch = [&](const std::string& name, const Encoded& first, const Encoded& second,
                                  int limit, int nextLimit) {
                Session s(limit);
                s.send(first.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 9; ++i) s.frame(first, i);
                s.intf->maxChannels = nextLimit;
                s.send(second.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 9; i < 22; ++i) s.frame(second, i);
                s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                s.save(dir, name + std::to_string(limit) + "-" + std::to_string(nextLimit));
            };
            for (int limit = 2; limit <= 8; ++limit) {
                feedSwitch("lc_rate_limit", front, front44100, limit, 1);
                feedSwitch("lc_rate_limit", front, front44100, 1, limit);
                if (limit >= 3) feedSwitch("pce3_to_front_limit", pce3, front, 2, limit);
            }
            for (const auto& [name, encoded, next] :
                 std::vector<std::tuple<std::string, const Encoded*, const Encoded*>>{
                     {"lc_rate", &front, &front44100}, {"pce3_to_front", &pce3, &front},
                     {"front_to_pce4", &front, &pce4}}) {
                for (const std::string_view ending : {"eos", "drain", "resume"}) {
                    Session s(2);
                    s.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 9; ++i) s.frame(*encoded, i);
                    s.send(next->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    if (ending == "drain") {
                        need(s.drain() == C2_OK, "drain after CSD without a new AU");
                    } else {
                        if (ending == "resume") {
                            s.flushAndResume(stereo48);
                            for (int i = 9; i < 22; ++i) s.frame(*next, i);
                        }
                        s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    }
                    s.save(dir, name + "_csd_" + std::string(ending));
                }
            }
            for (int limit = 2; limit <= 8; ++limit) {
                for (int nextLimit : {1, limit}) {
                    for (const std::string_view ending : {"audio", "eos", "drain"}) {
                        for (bool resend : {false, true}) {
                            // 上限維持・再送なしのdrainは単独PSのprefixと同じ。
                            if (!resend && nextLimit == limit && ending == "drain") continue;
                            Session s(limit);
                            s.send(implicitPs.asc, C2FrameData::FLAG_CODEC_CONFIG);
                            for (int i = 0; i < 9; ++i) s.frame(implicitPs, i);
                            s.intf->maxChannels = nextLimit;
                            if (resend) s.send(implicitPs.asc, C2FrameData::FLAG_CODEC_CONFIG);
                            if (ending == "drain") {
                                need(s.drain() == C2_OK, "drain after resending implicit PS CSD");
                            } else {
                                if (ending == "audio") {
                                    for (int i = 9; i < 22; ++i) s.frame(implicitPs, i);
                                }
                                s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                            }
                            s.save(dir, "implicit_ps_resend" + std::to_string(limit) + "-" +
                                   std::to_string(nextLimit) + "_" + std::string(ending) + (resend ? "_csd" : ""));
                        }
                    }
                }
            }
        }
        auto saveLimitChange = [&](const std::string& name, const Encoded& encoded, int old, int next,
                                   bool resendCsd = false) {
            Session limited(old);
            limited.send(encoded.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 22; i++) {
                if (i == 9) {
                    limited.intf->maxChannels = next;
                    if (resendCsd) limited.send(encoded.asc, C2FrameData::FLAG_CODEC_CONFIG);
                }
                limited.frame(encoded, i, i == 21);
            }
            limited.save(dir, name + "_limit" + std::to_string(old) + "-" + std::to_string(next) +
                         (resendCsd ? "_csd" : ""));
        };
        auto saveFixedLimit = [&](const std::string& name, const Encoded& encoded, int limit,
                                  int start, int end) {
            Session fixed(limit);
            fixed.send(encoded.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = start; i < end; i++) fixed.frame(encoded, i, i == end - 1);
            fixed.save(dir, name);
        };
        if (comparisonOnly) {
            saveFixedLimit("front_mono", front, 1, 0, 22);
            for (int limit : {1, 2}) {
                const auto suffix = std::to_string(limit);
                saveFixedLimit("front44100_steady" + suffix, front44100, limit, 0, 22);
            }
        }
        auto savePrefix = [&](const std::string& name, const Encoded& encoded, int limit) {
            saveFixedLimit(name + "_prefix" + std::to_string(limit), encoded, limit, 0, 9);
        };
        for (const auto& [name, encoded] : std::vector<std::pair<std::string, const Encoded*>>{
                 {"eld_v2", &eldV2}, {"eld_v2_sbr", &eldV2Sbr}}) {
            for (bool resendCsd : {false, true}) {
                saveLimitChange(name, *encoded, 1, 2, resendCsd);
                saveLimitChange(name, *encoded, 2, 1, resendCsd);
            }
            Session endsBeforeLimit(2);
            endsBeforeLimit.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 9; i++) endsBeforeLimit.frame(*encoded, i);
            endsBeforeLimit.intf->maxChannels = 1;
            endsBeforeLimit.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
            endsBeforeLimit.send({}, C2FrameData::FLAG_END_OF_STREAM);
            endsBeforeLimit.save(dir, name + "_limit_pending_eos");
            if (comparisonOnly) {
                saveFixedLimit(name + "_mono", *encoded, 1, 0, 22);
            }
        }
        saveLowDelayCsdChanges(dir, comparisonOnly, eldV2, eldV2Sbr);
        saveEldV2Return(dir, comparisonOnly, front, eldV2, eldV2Sbr);
        if (!comparisonOnly) checkPsOutputLimit();
        saveDrcAfterEldChange(dir, comparisonOnly, eldV2, eldV2Sbr);
        saveCsdChange("eld_v2_to_lc3", eldV2Sbr, fixed3, 1, 2);
        saveCsdChange("lc1_to_lc2", rear1, front, 1, 2);
        for (const auto& [name, encoded] : std::vector<std::pair<std::string, const Encoded*>>{
                 {"eld_v2", &eldV2}, {"eld_v2_sbr", &eldV2Sbr}}) {
            for (bool alternate : {false, true}) {
                Session switched(2);
                switched.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 22; i++) {
                    switched.intf->maxChannels = alternate ? (i % 2 == 0 ? 2 : 1) :
                            (i >= 9 && i < 14 ? 1 : 2);
                    switched.frame(*encoded, i, i == 21);
                }
                if (!alternate) {
                    std::vector<std::pair<uint64_t, int>> channelUpdates;
                    for (const auto& [id, work] : switched.works) {
                        for (const auto& update : work->worklets.front()->output.configUpdate) {
                            if (update->kind == C2Param::COUNT) {
                                channelUpdates.emplace_back(id, update->value);
                            }
                        }
                    }
                    // CSDはwork 0。公開幅が変わる音声workだけが幅を通知する。
                    const std::vector<std::pair<uint64_t, int>> expected{{1, 2}, {10, 1}, {15, 2}};
                    need(channelUpdates == expected, "ELDv2 channel count notified without a format change");
                }
                switched.save(dir, name + (alternate ? "_alternate_limits" : "_return_limit"));
            }
        }
        const auto fixed6 = encode(2, 6, 48000);
        saveCsdChange("fixed3_to_fixed4_limit2", fixed3, fixed4, 2);
        saveCsdChange("fixed6_to_fixed3_limit1", fixed6, fixed3, 1);
        for (const auto& [name, aot] : std::vector<std::pair<std::string, int>>{{"ld", 23}, {"eld", 39}}) {
            const auto lowDelay = encode(aot, 1, 48000);
            saveCsdChange("fixed3_to_" + name, fixed3, lowDelay, 2);
            if (comparisonOnly) saveFixedLimit(name + "_continuation", lowDelay, 2, 9, 22);
        }
        for (const auto& [name, encoded] : std::vector<std::pair<std::string, const Encoded*>>{
                 {"ps", &ps}, {"implicit_ps", &implicitPs}, {"mono_he", &monoHe}}) {
            for (int limit : {2, 6, 8}) {
                for (int termination = 0; termination < 3; ++termination) {
                    Session s(1);
                    s.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
                    for (int i = 0; i < 22; ++i) s.frame(*encoded, i);
                    s.intf->maxChannels = limit;
                    const auto empty = termination != 0 ? std::optional{s.send({})} : std::nullopt;
                    if (termination == 2) {
                        need(s.drain() == C2_OK, "drain after empty work and limit update");
                        const auto id = empty.value();
                        if (!comparisonOnly) {
                            const auto& work = *s.works.at(id);
                            const auto& output = work.worklets.front()->output;
                            need(s.completedFrames.count(id) == 1 && work.workletsProcessed == 1 &&
                                 work.result == C2_OK && output.buffers.empty() &&
                                 (output.flags & C2FrameData::FLAG_END_OF_STREAM) == 0,
                                 "empty work did not complete without PCM or EOS before drain comparison");
                        }
                        // 固定版とのPCM比較には、空入力より前に送った22個のAUを使う。
                        s.works.erase(id);
                    } else {
                        s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    }
                    s.save(dir, name + "_empty_limit" + std::to_string(limit) + "_" + std::to_string(termination));
                }
            }
        }
        if (!comparisonOnly) {
            for (bool adts : {false, true}) {
                Session s(2, adts);
                s.send(pce4.asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 22; ++i) s.frame(pce4, i, i == 21);
                s.save(dir, adts ? "pce4_steady2_adts" : "pce4_steady2");
            }
            for (int limit : {1, 2, 3}) {
                for (bool useAdts : {false, true}) {
                    Session s(limit, useAdts);
                    s.send(pce4.asc, C2FrameData::FLAG_CODEC_CONFIG);
                    Bytes first = pce4.frames.front();
                    first.resize(first.size() / 2);
                    s.send(useAdts ? adts(first, 0, pce4.rate) : first);
                    for (int i = 1; i < 22; ++i) s.frame(pce4, i);
                    s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                    s.save(dir, "pce4_bad_first" + std::to_string(limit) + (useAdts ? "_adts" : ""));
                }
            }
            const auto& frontLeft = lowerFront;
            const auto frontRight = encode(2, 1, 48000, 2, 220);
            const auto& backRight = lowerRear;
            const std::vector<std::pair<std::string, Encoded>> customPces{
                {"sce_cpe", combined(hex("118004c8040000180000"), {&frontLeft, &frontRight, &rear2})},
                {"cpe_sce", combined(hex("118004c4080020008000"), {&front, &rear1, &backRight})},
                {"all_sce", combined(hex("118004c8080000110c00"), {&frontLeft, &frontRight, &rear1, &backRight})},
                {"all_front", combined(hex("118004c80000211000"), {&front, &rear2})},
                {"side", combined(hex("118004c44000211000"), {&front, &rear2})},
                {"center_back", combined(hex("118004c40400010000"), {&frontLeft, &rear2})},
            };
            for (const auto& [name, encoded] : customPces) {
                for (int limit : {1, 2, 3, 8}) {
                    saveFixedLimit("custom_pce_" + name + "_" + std::to_string(limit), encoded, limit, 0, 22);
                }
            }
            const auto higherFront = encode(2, 1, 48000, 2, 880);
            for (const auto& [layout, asc] : std::vector<std::pair<std::string, Bytes>>{
                     {"top_back", hex("118004c8040020008003ac1043")},
                     {"top_bottom", hex("118004c8040020008003ac187b")},
                     {"bottom_bottom", hex("118004c8040020008003ac28eb")}}) {
                const auto height = combined(asc, {&front, &rear1, &backRight});
                const auto shiftedHeight = combined(asc, {&front, &higherFront, &backRight});
                for (int limit : {3, 4}) {
                    for (int ending = 0; ending < 3; ++ending) {
                        for (bool useAdts : {false, true}) {
                            if (layout == "top_back" && useAdts) continue;
                            for (const auto* stream : {&height, &shiftedHeight}) {
                                Session s(limit, useAdts);
                                s.send(stream->asc, C2FrameData::FLAG_CODEC_CONFIG);
                                for (int au = 0; au < 22; ++au) s.frame(*stream, au, au == 21 && ending == 0);
                                if (ending == 1) s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                                if (ending == 2) need(s.drain() == C2_OK, "drain PCE with front height");
                                const std::string prefix = layout == "top_back" ? "pce_height_" :
                                        "pce_height_" + layout + (useAdts ? "_adts_" : "_raw_");
                                s.save(dir, prefix + std::to_string(limit) + "_" + std::to_string(ending) +
                                       (stream == &height ? "_740" : "_1180"));
                            }
                        }
                    }
                }
            }
            for (const auto& [layout, asc] : std::vector<std::pair<std::string, Bytes>>{
                     {"cpe_top", hex("118004c8040001008003ac58bc")},
                     {"cpe_bottom", hex("118004c8040001008003aca862")}}) {
                saveLowerPce(dir, layout, combined(asc, {&frontLeft, &lowerMiddle, &backRight}));
                saveLowerPce(dir, layout + "_shift", combined(asc, {&higherFront, &lowerMiddle, &backRight}));
            }
            for (const auto& [layout, asc] : std::vector<std::pair<std::string, Bytes>>{
                     {"sce_top", hex("118004cc040000110c03ac5696")},
                     {"sce_bottom", hex("118004cc040000110c03acaa6c")}}) {
                saveLowerPce(dir, layout, combined(asc, {&frontLeft, &frontRight, &rear1, &backRight}));
                saveLowerPce(dir, layout + "_shift", combined(asc, {&higherFront, &frontRight, &rear1, &backRight}));
            }
            for (const auto& [layout, asc] : std::vector<std::pair<std::string, Bytes>>{
                     {"back_pair", hex("118004c40400211003ac20d3")},
                     {"side_pair", hex("118004c44000211003ac20d3")}}) {
                for (const auto& [height, code] : std::array<std::pair<const char*, Bytes>, 3>{{
                         {"normal", hex("20d3")}, {"top", hex("6014")}, {"bottom", hex("a05a")}}}) {
                    auto positioned = asc;
                    std::copy(code.begin(), code.end(), positioned.end() - code.size());
                    saveLowerPce(dir, layout + "_" + height, combined(positioned, {&front, &rear2}));
                }
            }
            for (const auto& [layout, asc] : std::vector<std::pair<std::string, Bytes>>{
                     {"back_3_top", hex("118004c40400010003ac6014")},
                     {"back_3_bottom", hex("118004c40400010003aca05a")},
                     {"side_3_top", hex("118004c44000010003ac6014")},
                     {"side_3_bottom", hex("118004c44000010003aca05a")}}) {
                saveLowerPce(dir, layout, combined(asc, {&frontLeft, &lowerMiddle}), {1, 2, 3});
            }
            for (const auto& [layout, asc] : std::vector<std::pair<std::string, Bytes>>{
                     {"mixed_back_floor_last", hex("118004c4080020008003ac080b")},
                     {"mixed_back_floor_first", hex("118004c4080020008003ac20d3")}}) {
                saveLowerPce(dir, layout, combined(asc, {&front, &rear1, &backRight}), {1, 2, 3, 4});
            }
            const auto allBack = combined(hex("118004c00800211000"), {&front, &rear2});
            const auto allSide = combined(hex("118004c08000211000"), {&front, &rear2});
            for (const auto& [name, pce] : std::vector<std::pair<std::string, const Encoded*>>{
                     {"back", &allBack}, {"side", &allSide}}) {
                for (int limit : {1, 2, 3}) {
                    for (const std::string_view boundary : {"raise", "flush", "stereo"}) {
                        Session s(limit);
                        s.send(pce->asc, C2FrameData::FLAG_CODEC_CONFIG);
                        for (int i = 0; i < 9; ++i) s.frame(*pce, i);
                        const auto fixture = "pce_no_mask_" + name + "_" + std::string(boundary) +
                                std::to_string(limit);
                        if (boundary == "stereo") {
                            s.send(front.asc, C2FrameData::FLAG_CODEC_CONFIG);
                        } else {
                            if (boundary == "flush") {
                                s.save(dir, fixture + "_before", true);
                                const int width = std::min(limit, 2);
                                s.flushAndResume({48000, width, width == 1 ? 0x4 : 0xC});
                            }
                            s.intf->maxChannels = 8;
                        }
                        const auto& next = boundary == "stereo" ? front : *pce;
                        for (int i = 9; i < 22; ++i) s.frame(next, i);
                        s.send({}, C2FrameData::FLAG_END_OF_STREAM);
                        s.save(dir, fixture);
                    }
                }
            }
            for (const auto& [name, encoded] : std::vector<std::pair<std::string, const Encoded*>>{
                     {"pce3", &pce3}, {"pce4", &pce4}, {"fixed3", &fixed3}, {"fixed4", &fixed4}}) {
                for (int previous : {2, 8}) {
                    for (int limit : {3, 4, 5, 7}) {
                        Session s(previous);
                        s.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
                        for (int i = 0; i < 10; ++i) s.frame(*encoded, i, i == 9);
                        need(s.expectedResults.empty(), "unreturned audio work before stop after EOS");
                        need(s.formats.at(10)[1] == (previous == 2 ? 2 : encoded->channels),
                             "old output cap before stop");
                        need(s.decoder.onStop() == C2_OK, "stop before output limit change");
                        s.clearOutputs();
                        s.intf->maxChannels = limit;
                        s.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
                        for (int i = 0; i < 22; ++i) s.frame(*encoded, i, i == 21);
                        s.save(dir, name + "_restart" + std::to_string(previous) + "-" + std::to_string(limit));
                    }
                }
            }
        }
        for (const auto& [name, e] : std::vector<std::pair<std::string, const Encoded*>>{
                 {"pce3", &pce3}, {"pce4", &pce4}, {"ps", &ps}}) {
            for (auto limits :
                 {std::pair{8, 2}, std::pair{2, 8}, std::pair{8, 1}, std::pair{1, 8}}) {
                // PSの同幅切替は、パッチ版の通常復号を対照にする。
                if (comparisonOnly && name == "ps" && limits.first != 1 && limits.second != 1) continue;
                // 2/2 PCEの縮退PCMは独立した前後音源との比較で検査する。
                if (comparisonOnly && name == "pce4" && limits.second < 8) continue;
                saveLimitChange(name, *e, limits.first, limits.second);
            }
            if (name != "ps") {
                if (comparisonOnly) {
                    if (name == "pce3") {
                        for (int limit : {1, 2}) {
                            saveFixedLimit(name + "_steady" + std::to_string(limit), *e, limit, 0, 22);
                        }
                    }
                } else {
                    for (int limit : {1, 2, 8}) savePrefix(name, *e, limit);
                }
            }
        }

        if (comparisonOnly) {
            savePrefix("ps", ps, 1);
            savePrefix("ps", ps, 8);
            savePrefix("he", he, 8);
            savePrefix("mono_he", monoHe, 8);
            savePrefix("fixed6", fixed6, 1);
            saveFixedLimit("mono_he_normal", monoHe, 8, 0, 22);
            saveFixedLimit("fixed4_44100_normal", fixed4_44100, 8, 0, 22);
            saveFixedLimit("fixed3_steady1", fixed3, 1, 0, 22);
            saveFixedLimit("fixed3_steady2", fixed3, 2, 0, 22);
            saveFixedLimit("fixed4_steady2", fixed4, 2, 0, 22);
            // 配置変更済みの4ch再開時のPCMを、独立した前後2chで照合する。
            for (const auto& [name, encoded] : std::vector<std::pair<std::string, const Encoded*>>{
                     {"front_flush", &front}, {"rear2_flush", &rear2}}) {
                Session flushed;
                flushed.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
                for (int i = 0; i < 10; i++) flushed.frame(*encoded, i);
                flushed.flushAndResume(stereo48);
                for (int i = 10; i < 22; i++) flushed.frame(*encoded, i, i == 21);
                flushed.save(dir, name);
            }
            return 0;
        }

        for (const auto& [name, encoded] : std::vector<std::pair<std::string, const Encoded*>>{
                 {"fixed3", &fixed3}, {"fixed4", &fixed4}}) {
            Session failedMap;
            failedMap.send(encoded->asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 22; i++) {
                if (i == 7) failedMap.pool->mapFailures = 1;
                // マップ失敗も、i == 7で返す遅延出力ID 6に属する。
                failedMap.send(encoded->frames.at(i), i == 21 ? C2FrameData::FLAG_END_OF_STREAM : 0,
                               i == 5 ? C2_CORRUPTED : C2_OK);
            }
            const auto failures = std::count_if(failedMap.works.begin(), failedMap.works.end(),
                    [](const auto& entry) { return entry.second->result == C2_CORRUPTED; });
            need(failedMap.pool->mapFailures == 0 && failures == 1, "mapping failure work count");
            failedMap.save(dir, name + "_map_failure");
        }

        for (bool checkHook : {true, false}) {
            Session failedFlush;
            failedFlush.send(ps.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 9; i++) failedFlush.frame(ps, i);
            flushDecodeFailures = 2;
            if (checkHook) {
                need(failedFlush.decoder.onFlush_sm() == C2_CORRUPTED, "unrecoverable internal flush reported success");
            } else {
                failedFlush.flushAndResume(stereo48);
                need(failedFlush.deliveredFormat == stereo48, "resume format query");
                const auto resumedWork = failedFlush.send(ps.frames.at(9), 0, C2_CORRUPTED);
                need(failedFlush.completedFrames.count(resumedWork) == 1, "work did not complete after failed flush");
            }
            need(flushDecodeFailures == 0, "flush retry did not reach FDK");
        }

        for (const auto& [name, e] : std::vector<std::pair<std::string, const Encoded*>>{
                 {"pce3", &pce3}, {"pce4", &pce4}, {"fixed3", &fixed3}, {"fixed4", &fixed4},
                 {"he", &he}, {"ps", &ps}}) {
            Session s(8, true);
            s.send(e->asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 22; i++) s.frame(*e, i, i == 21);
            s.save(dir, name + "_adts");
        }

        // 同じ4chでも前後から前方へ配置が変わる。旧workには旧順を適用する。
        Session layout;
        layout.send(pce4.asc, C2FrameData::FLAG_CODEC_CONFIG);
        for (int i = 0; i < 22; i++) {
            if (i == 9)
                layout.send(hex("118004c80000211000"), C2FrameData::FLAG_CODEC_CONFIG);
            layout.frame(pce4, i, i == 21);
        }
        layout.save(dir, "layout4");

        Session flushedLayout;
        flushedLayout.send(pce4.asc, C2FrameData::FLAG_CODEC_CONFIG);
        for (int i = 0; i < 9; i++) flushedLayout.frame(pce4, i);
        flushedLayout.send(hex("118004c80000211000"), C2FrameData::FLAG_CODEC_CONFIG);
        const auto newLayoutWork = flushedLayout.frame(pce4, 9);
        need(flushedLayout.completedFrames.count(newLayoutWork) == 0 &&
             flushedLayout.deliveredFormat[2] == 0xCC, "new layout was already notified");
        flushedLayout.flushAndResume({48000, 4, 0xCC});
        need(flushedLayout.deliveredFormat[2] == 0x30C, "resume did not publish the queried layout");
        for (int i = 10; i < 22; i++) flushedLayout.frame(pce4, i, i == 21);
        flushedLayout.save(dir, "layout4_flush");
        // 空EOSと明示drainでも同じPCMを全workへ返す。
        for (bool drain : {false, true}) {
            Session s;
            s.send(pce4.asc, C2FrameData::FLAG_CODEC_CONFIG);
            for (int i = 0; i < 22; i++) s.frame(pce4, i);
            if (drain)
                need(s.drain() == C2_OK, "explicit drain");
            else
                s.send({}, C2FrameData::FLAG_END_OF_STREAM);
            s.save(dir, drain ? "pce4_drain" : "pce4_empty_eos");
        }
        Session flushedDrain;
        flushedDrain.send(front.asc, C2FrameData::FLAG_CODEC_CONFIG);
        for (int i = 0; i < 9; i++) flushedDrain.frame(front, i);
        flushedDrain.flushAndResume(stereo48);
        need(flushedDrain.drain() == C2_OK && flushedDrain.completedFrames.empty(),
             "drain after flush completed discarded works");
        checkOutputLimitPulse();
        checkOutputLimitBoundaries(fixed4, fixed6, implicitHeInputs[3], implicitHeInputs[5], front, rear2, pce4);
        checkEldOutputLimitPulse();
        std::cout << "Host AAC cases completed\n";
    } catch (const std::exception& e) {
        std::cerr << e.what() << '\n';
        return 1;
    }
}
