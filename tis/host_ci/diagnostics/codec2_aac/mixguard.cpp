// 固定版FDKの内部配置を構文検査で確認する。リンクには含めない。
#include <cstddef>
#include <type_traits>
#include "AacOutputTransition.h"
#include "pcmdmx_lib.cpp"
static_assert(sizeof(PCM_DMX_INSTANCE) == android::AacOutputTransition::kMixerSize);
static_assert(std::is_trivially_copyable<PCM_DMX_INSTANCE>::value);
static_assert(sizeof(DMX_BS_META_DATA) == android::AacOutputTransition::kMetadataSize);
static_assert(offsetof(PCM_DMX_INSTANCE, bsMetaData) == 0);
static_assert(offsetof(PCM_DMX_INSTANCE, userParams) == 40);
