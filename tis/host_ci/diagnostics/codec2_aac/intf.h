// Androidのパラメーター格納を置き換える。work通知と再開時の照会は別に扱う。
class C2SoftAacDec::IntfImpl {
   public:
    int maxChannels = 8, sampleRate = 44100, channels = 1, mask = 0;
    bool adts = false;
    bool heavyCompression = true;
    bool isAdts() const {
        return adts;
    }
    int getDrcTargetRefLevel() const {
        return 64;
    }
    int getDrcEncTargetLevel() const {
        return -1;
    }
    int getDrcAttenuationFactor() const {
        return 127;
    }
    int getDrcBoostFactor() const {
        return 127;
    }
    int getDrcCompressMode() const {
        return heavyCompression ? 1 : 0;
    }
    int getDrcEffectType() const {
        return 3;
    }
    int getDrcAlbumMode() const {
        return 0;
    }
    unsigned getMaxChannelCount() const {
        return maxChannels;
    }
    unsigned getChannelMask() const {
        return mask;
    }
    int getDrcOutputLoudness() const {
        return -1;
    }
    c2_status_t config(std::initializer_list<C2Param*> params, int,
                       std::vector<std::unique_ptr<C2SettingResult>>*) {
        for (auto p : params) {
            if (p->kind == C2Param::RATE)
                sampleRate = p->value;
            if (p->kind == C2Param::COUNT)
                channels = p->value;
            if (p->kind == C2Param::MASK)
                mask = p->value;
        }
        return C2_OK;
    }
};
