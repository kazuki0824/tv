use std::collections::BTreeMap;

use crate::playback_consume_txn::required_playback_processing_bytes;
use maleicacid_tuner_hal2_common::{HalError, HalInternalKind, HalInvalidArgumentKind};
use maleicacid_tuner_hal2_demux::{DvrKind, FilterOpenType, MAX_PES_BUFFER_BYTES};

const MIB: usize = 1024 * 1024;
const DEMUX_FILTER_MAIN_TYPE_TS: i32 = 1;

// ライブは初期7、PMT 1、追加M/L-EIT 2、ECM/EMM各1。EPGは各々初期4、対象PMT 3、追加M/L-EIT 2。
const PRODUCT_SECTION_FILTERS: i32 = 12 + 9 + 9;
const EXTRA_SECTION_FILTERS: usize = (PRODUCT_SECTION_FILTERS - 16) as usize;
const FMQ_BYTES_PER_UNIT: usize = 4 * MIB;
const CLEANUP_SLOTS_PER_OBJECT: usize = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublicDemuxCapability {
    pub id: i32,
    pub filter_types: i32,
}

impl PublicDemuxCapability {
    pub const fn ts(id: i32) -> Self {
        Self {
            id,
            filter_types: DEMUX_FILTER_MAIN_TYPE_TS,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CapabilitySnapshot {
    pub public_demuxes: [Option<PublicDemuxCapability>; 8],
    pub num_record: i32,
    pub num_playback: i32,
    pub num_ts_filter: i32,
    pub num_section_filter: i32,
    pub num_audio_filter: i32,
    pub num_video_filter: i32,
    pub num_pes_filter: i32,
    pub num_pcr_filter: i32,
    pub filter_pending_event_capacity_per_filter: usize,
    pub fmq_runtime_budget_bytes: usize,
    pub pes_max_bytes_per_filter: usize,
    pub pes_runtime_budget_bytes: usize,
    pub playback_processing_budget_bytes: usize,
    pub cleanup_reaper_capacity: usize,
    pub cleanup_retry_schedule_ms: [u64; 4],
    pub cleanup_terminal_deadline_ms: u64,
    pub worker_io_deadline_ms: u64,
    pub worker_reaper_deadline_ms: u64,
}

impl CapabilitySnapshot {
    pub const fn product_default() -> Self {
        Self {
            public_demuxes: [
                Some(PublicDemuxCapability::ts(1)),
                Some(PublicDemuxCapability::ts(2)),
                Some(PublicDemuxCapability::ts(3)),
                Some(PublicDemuxCapability::ts(4)),
                Some(PublicDemuxCapability::ts(5)),
                Some(PublicDemuxCapability::ts(6)),
                Some(PublicDemuxCapability::ts(7)),
                Some(PublicDemuxCapability::ts(8)),
            ],
            num_record: 8,
            num_playback: 8,
            num_ts_filter: 32,
            num_section_filter: PRODUCT_SECTION_FILTERS,
            // TS audio は producer 側の frame/sample 関連付けにより、PTS header が
            // 疎な PES でも event-associated timestamp を確定できる。
            num_audio_filter: 1,
            // 製品対象の MPEG-2 / AVC / HEVC video PES は ARIB profile 上 PTS を明示する。
            num_video_filter: 1,
            num_pes_filter: 4,
            num_pcr_filter: 4,
            filter_pending_event_capacity_per_filter: 64,
            fmq_runtime_budget_bytes: 288 * MIB + EXTRA_SECTION_FILTERS * FMQ_BYTES_PER_UNIT,
            pes_max_bytes_per_filter: MAX_PES_BUFFER_BYTES,
            // 固定PES予算はTsPes専用。AV payloadは実割当の成否で扱う。
            pes_runtime_budget_bytes: 4 * MIB,
            // 実processing bufferは1 DVRにつき最大256 TSパケット分（256 × 188バイト）。実行時ledgerと同じ算定式を使う。
            playback_processing_budget_bytes: 8 * required_playback_processing_bytes(usize::MAX),
            cleanup_reaper_capacity: 176 + EXTRA_SECTION_FILTERS * CLEANUP_SLOTS_PER_OBJECT,
            cleanup_retry_schedule_ms: [0, 10, 100, 1_000],
            cleanup_terminal_deadline_ms: 30_000,
            worker_io_deadline_ms: 2_000,
            worker_reaper_deadline_ms: 10_000,
        }
    }

    pub(crate) fn compose_for_frontends(
        frontend_ids: &[i32],
    ) -> Result<(Self, Vec<i32>), HalError> {
        let mut snapshot = Self::product_default();
        let mut ids = frontend_ids.to_vec();
        ids.sort_unstable();
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "能力候補のfrontend IDが重複しています",
            ));
        }

        // 全種別が後片付け枠を2つずつ使う。製品上限ではこれが最初に尽きる共有資源。
        let object_limit = snapshot.cleanup_reaper_capacity / CLEANUP_SLOTS_PER_OBJECT;
        ids.truncate(object_limit);
        let mut remaining = i32::try_from(object_limit - ids.len())
            .map_err(|_| HalError::CapabilitySelectionFailed("製品の公開個数が範囲外です"))?;
        let demux_count = remaining.min(snapshot.public_demuxes()?.len() as i32);
        remaining -= demux_count;
        snapshot.public_demuxes[demux_count as usize..].fill(None);

        // 同じDemuxに属するPES、Playback、Recordは、それぞれDemux 1個につき1個まで。
        snapshot.num_pes_filter = snapshot.num_pes_filter.min(demux_count);
        snapshot.num_playback = snapshot.num_playback.min(demux_count);
        snapshot.num_record = snapshot.num_record.min(demux_count);
        for count in [
            &mut snapshot.num_ts_filter,
            &mut snapshot.num_section_filter,
            &mut snapshot.num_pcr_filter,
            &mut snapshot.num_pes_filter,
            &mut snapshot.num_audio_filter,
            &mut snapshot.num_video_filter,
            &mut snapshot.num_playback,
            &mut snapshot.num_record,
        ] {
            *count = if demux_count > 0 {
                remaining.min(*count)
            } else {
                0
            };
            remaining -= *count;
        }

        // TSが最優先なので、選択数0なら他のFilterも0となる。
        if snapshot.num_ts_filter == 0 {
            snapshot.filter_pending_event_capacity_per_filter = 0;
            for demux in snapshot.public_demuxes.iter_mut().flatten() {
                demux.filter_types = 0;
            }
        }
        if snapshot.num_pes_filter == 0 {
            snapshot.pes_max_bytes_per_filter = 0;
        }
        let fmq_units = snapshot.num_ts_filter
            + snapshot.num_section_filter
            + 2 * snapshot.num_pes_filter
            + snapshot.num_playback
            + snapshot.num_record;
        let fmq_bytes = fmq_units as usize * FMQ_BYTES_PER_UNIT;
        let pes_bytes = snapshot.num_pes_filter as usize * snapshot.pes_max_bytes_per_filter;
        let playback_bytes =
            snapshot.num_playback as usize * required_playback_processing_bytes(usize::MAX);
        if fmq_bytes > snapshot.fmq_runtime_budget_bytes
            || pes_bytes > snapshot.pes_runtime_budget_bytes
            || playback_bytes > snapshot.playback_processing_budget_bytes
        {
            return Err(HalError::CapabilitySelectionFailed(
                "製品のbyte予算を超過しています",
            ));
        }
        snapshot.fmq_runtime_budget_bytes = fmq_bytes;
        snapshot.pes_runtime_budget_bytes = pes_bytes;
        snapshot.playback_processing_budget_bytes = playback_bytes;
        snapshot.cleanup_reaper_capacity =
            CLEANUP_SLOTS_PER_OBJECT * (object_limit - remaining as usize);
        snapshot
            .validate_dependency_closures()
            .map_err(|_| HalError::CapabilitySelectionFailed("能力閉包の横断検査に失敗しました"))?;
        Ok((snapshot, ids))
    }

    pub const fn filter_capacity(self, open_type: FilterOpenType) -> i32 {
        match open_type {
            FilterOpenType::TsUndefined | FilterOpenType::TsRaw | FilterOpenType::TsRecord => {
                self.num_ts_filter
            }
            FilterOpenType::TsSection => self.num_section_filter,
            FilterOpenType::TsAudio => self.num_audio_filter,
            FilterOpenType::TsVideo => self.num_video_filter,
            FilterOpenType::TsPes => self.num_pes_filter,
            FilterOpenType::TsPcr => self.num_pcr_filter,
        }
    }

    pub fn public_demuxes(&self) -> Result<Vec<PublicDemuxCapability>, HalError> {
        let first_empty = match self.public_demuxes.iter().position(Option::is_none) {
            Some(index) => index,
            None => self.public_demuxes.len(),
        };
        if self.public_demuxes[first_empty..]
            .iter()
            .any(Option::is_some)
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "published demux capability map contains a hole",
            ));
        }
        Ok(self.public_demuxes[..first_empty]
            .iter()
            .filter_map(|entry| *entry)
            .collect())
    }

    pub fn public_demux_ids(&self) -> Result<Vec<i32>, HalError> {
        self.public_demuxes().map(|entries| {
            entries
                .into_iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>()
        })
    }

    pub fn public_demux_filter_types(&self, demux_id: i32) -> Result<Option<i32>, HalError> {
        self.public_demuxes().map(|entries| {
            entries
                .into_iter()
                .find(|entry| entry.id == demux_id)
                .map(|entry| entry.filter_types)
        })
    }

    pub fn public_demux_filter_caps(&self) -> Result<i32, HalError> {
        self.public_demuxes().map(|entries| {
            entries
                .into_iter()
                .fold(0, |caps, entry| caps | entry.filter_types)
        })
    }

    pub fn validate_dependency_closures(self) -> Result<(), HalError> {
        let public_demuxes = self.public_demuxes()?;
        if public_demuxes.iter().any(|entry| {
            entry.id < 0
                || entry.filter_types < 0
                || (entry.filter_types & !DEMUX_FILTER_MAIN_TYPE_TS) != 0
        }) || public_demuxes
            .windows(2)
            .any(|entries| entries[0].id >= entries[1].id)
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                concat!(
                    "published demux capabilities must have sorted unique ids and supported ",
                    "filter bits",
                ),
            ));
        }
        let has_published_ts_filter = [
            self.num_ts_filter,
            self.num_section_filter,
            self.num_audio_filter,
            self.num_video_filter,
            self.num_pes_filter,
            self.num_pcr_filter,
        ]
        .into_iter()
        .any(|count| count > 0);
        let has_demux_dependent_capability =
            has_published_ts_filter || self.num_record > 0 || self.num_playback > 0;
        if public_demuxes.is_empty() && has_demux_dependent_capability {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "filter or DVR capability cannot be published without a demux",
            ));
        }
        if public_demuxes.iter().any(|entry| {
            ((entry.filter_types & DEMUX_FILTER_MAIN_TYPE_TS) != 0) != has_published_ts_filter
        }) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "published demux filter types disagree with the filter capability closure",
            ));
        }
        let published_filter_count = [
            self.num_ts_filter,
            self.num_section_filter,
            self.num_audio_filter,
            self.num_video_filter,
            self.num_pes_filter,
            self.num_pcr_filter,
        ]
        .into_iter()
        .try_fold(0usize, |total, count| {
            usize::try_from(count)
                .ok()
                .and_then(|count| total.checked_add(count))
        })
        .ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "published filter capability count is invalid",
            )
        })?;
        if published_filter_count == 0 {
            if self.filter_pending_event_capacity_per_filter != 0 {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "suppressed filter capability must not reserve pending event entries",
                ));
            }
        } else if self.filter_pending_event_capacity_per_filter == 0
            || self
                .filter_pending_event_capacity_per_filter
                .checked_mul(published_filter_count)
                .is_none()
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "pending filter event capability closure is not finite",
            ));
        }
        let pes_assembler_filter_count = usize::try_from(self.num_pes_filter).map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "PES assembler filter capability count is invalid",
            )
        })?;
        if pes_assembler_filter_count == 0 {
            if self.pes_max_bytes_per_filter != 0 || self.pes_runtime_budget_bytes != 0 {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "suppressed PES assembler capability must not reserve PES byte budgets",
                ));
            }
        } else {
            let minimum_pes_runtime = self
                .pes_max_bytes_per_filter
                .checked_mul(pes_assembler_filter_count)
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "PES runtime capability closure overflow",
                    )
                })?;
            if self.pes_max_bytes_per_filter == 0
                || self.pes_runtime_budget_bytes < minimum_pes_runtime
            {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "PES runtime budget does not close all advertised PES assembler leases",
                ));
            }
        }
        // 受付枠は未完groupの上限。公開中objectの同時上限からは導出しない。
        if self.cleanup_reaper_capacity == 0
            || self.cleanup_retry_schedule_ms != [0, 10, 100, 1_000]
            || self.cleanup_terminal_deadline_ms != 30_000
            || self.worker_io_deadline_ms != 2_000
            || self.worker_reaper_deadline_ms != 10_000
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "cleanup admission capacity or deadline is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ByteClaim {
    fmq: usize,
    pes: usize,
    playback_processing: usize,
}

#[derive(Debug, Default)]
pub(crate) struct CapacityLedger {
    filter_claims: BTreeMap<i32, ByteClaim>,
    dvr_claims: BTreeMap<i32, ByteClaim>,
    fmq_used: usize,
    pes_used: usize,
    playback_processing_used: usize,
}

impl CapacityLedger {
    fn reserve_total(used: usize, amount: usize, limit: usize) -> Result<usize, HalError> {
        let next = used.checked_add(amount).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "capacity ledger byte counter overflow",
            )
        })?;
        if next > limit {
            return Err(HalError::unsupported_detail(
                "capacity ledger",
                "capability snapshot byte budget is exhausted",
            ));
        }
        Ok(next)
    }

    fn request_bytes(buffer_size: i32, resource: &'static str) -> Result<usize, HalError> {
        usize::try_from(buffer_size)
            .ok()
            .filter(|size| *size > 0)
            .ok_or_else(|| {
                HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    format!("{resource} buffer size must be positive"),
                )
            })
    }

    pub(crate) fn reserve_filter(
        &mut self,
        snapshot: CapabilitySnapshot,
        filter_id: i32,
        open_type: FilterOpenType,
        buffer_size: i32,
    ) -> Result<(), HalError> {
        if self.filter_claims.contains_key(&filter_id) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "filter capacity claim already exists",
            ));
        }
        let requested_buffer_size = Self::request_bytes(buffer_size, "filter")?;
        let fmq = if open_type.has_filter_fmq() {
            requested_buffer_size
        } else {
            0
        };
        let pes = if open_type == FilterOpenType::TsPes {
            snapshot.pes_max_bytes_per_filter
        } else {
            0
        };
        let next_fmq = Self::reserve_total(self.fmq_used, fmq, snapshot.fmq_runtime_budget_bytes)?;
        let next_pes = Self::reserve_total(self.pes_used, pes, snapshot.pes_runtime_budget_bytes)?;
        self.filter_claims.insert(
            filter_id,
            ByteClaim {
                fmq,
                pes,
                playback_processing: 0,
            },
        );
        self.fmq_used = next_fmq;
        self.pes_used = next_pes;
        Ok(())
    }

    pub(crate) fn release_filter(&mut self, filter_id: i32) -> Result<(), HalError> {
        let claim = self.filter_claims.get(&filter_id).copied().ok_or_else(|| {
            HalError::cleanup_failed(
                "filter capacity release",
                "filter capacity claim is missing",
            )
        })?;
        let next_fmq = self.fmq_used.checked_sub(claim.fmq).ok_or_else(|| {
            HalError::internal(HalInternalKind::InvariantViolation, "FMQ ledger underflow")
        })?;
        let next_pes = self.pes_used.checked_sub(claim.pes).ok_or_else(|| {
            HalError::internal(HalInternalKind::InvariantViolation, "PES ledger underflow")
        })?;
        self.filter_claims.remove(&filter_id);
        self.fmq_used = next_fmq;
        self.pes_used = next_pes;
        Ok(())
    }

    pub(crate) fn reserve_dvr(
        &mut self,
        snapshot: CapabilitySnapshot,
        dvr_id: i32,
        buffer_size: i32,
    ) -> Result<(), HalError> {
        if self.dvr_claims.contains_key(&dvr_id) {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "DVR capacity claim already exists",
            ));
        }
        let fmq = Self::request_bytes(buffer_size, "DVR")?;
        let next_fmq = Self::reserve_total(self.fmq_used, fmq, snapshot.fmq_runtime_budget_bytes)?;
        self.dvr_claims.insert(
            dvr_id,
            ByteClaim {
                fmq,
                pes: 0,
                playback_processing: 0,
            },
        );
        self.fmq_used = next_fmq;
        Ok(())
    }

    pub(crate) fn reserve_playback_processing(
        &mut self,
        snapshot: CapabilitySnapshot,
        dvr_id: i32,
        kind: DvrKind,
        buffer_size: i32,
    ) -> Result<bool, HalError> {
        if kind != DvrKind::Playback {
            return Ok(false);
        }
        let queue_capacity = Self::request_bytes(buffer_size, "playback processing")?;
        let amount = required_playback_processing_bytes(queue_capacity);
        let claim = self.dvr_claims.get_mut(&dvr_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "DVR capacity claim is missing during configure",
            )
        })?;
        if claim.playback_processing != 0 {
            return Ok(false);
        }
        let next = self
            .playback_processing_used
            .checked_add(amount)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "playback processing capacity counter overflow",
                )
            })?;
        if next > snapshot.playback_processing_budget_bytes {
            return Err(HalError::out_of_memory(
                "playback processing budget",
                "playback processing capacity is exhausted",
            ));
        }
        claim.playback_processing = amount;
        self.playback_processing_used = next;
        Ok(true)
    }

    pub(crate) fn rollback_playback_processing(&mut self, dvr_id: i32) -> Result<(), HalError> {
        let claim = self.dvr_claims.get_mut(&dvr_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "DVR capacity claim is missing during configure rollback",
            )
        })?;
        let amount = std::mem::take(&mut claim.playback_processing);
        self.playback_processing_used = self
            .playback_processing_used
            .checked_sub(amount)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "playback processing ledger underflow",
                )
            })?;
        Ok(())
    }

    pub(crate) fn release_dvr(&mut self, dvr_id: i32) -> Result<(), HalError> {
        let claim = self.dvr_claims.remove(&dvr_id).ok_or_else(|| {
            HalError::cleanup_failed("DVR capacity release", "DVR capacity claim is missing")
        })?;
        self.fmq_used = self.fmq_used.checked_sub(claim.fmq).ok_or_else(|| {
            HalError::internal(HalInternalKind::InvariantViolation, "FMQ ledger underflow")
        })?;
        self.playback_processing_used = self
            .playback_processing_used
            .checked_sub(claim.playback_processing)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "playback processing ledger underflow",
                )
            })?;
        Ok(())
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_cleanup_shortage_preserves_unrelated_capabilities() {
        let (snapshot, ids) =
            CapabilitySnapshot::compose_for_frontends(&[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            (snapshot.num_ts_filter, snapshot.num_section_filter),
            (32, 30)
        );
        assert_eq!(
            (
                snapshot.num_audio_filter,
                snapshot.num_video_filter,
                snapshot.num_pes_filter
            ),
            (1, 1, 4)
        );
        assert_eq!((snapshot.num_playback, snapshot.num_record), (8, 6));
        assert_eq!(snapshot.cleanup_reaper_capacity, 204);
        snapshot.validate_dependency_closures().unwrap();
    }

    #[test]
    fn declared_product_profiles_fit_the_shared_cleanup_budget() {
        for (frontend_count, expected_record, fmq_mib, reaper) in [
            (0, 8, 344, 192),
            (1, 8, 344, 194),
            (2, 8, 344, 196),
            (3, 8, 344, 198),
            (4, 8, 344, 200),
            (5, 8, 344, 202),
            (6, 8, 344, 204),
            (7, 7, 340, 204),
            (8, 6, 336, 204),
        ] {
            let frontend_ids = (1..=frontend_count).rev().collect::<Vec<_>>();
            let (snapshot, selected) =
                CapabilitySnapshot::compose_for_frontends(&frontend_ids).unwrap();
            assert_eq!(selected, (1..=frontend_count).collect::<Vec<_>>());
            assert_eq!(
                snapshot.public_demux_ids().unwrap(),
                (1..=8).collect::<Vec<_>>()
            );
            assert_eq!(snapshot.public_demux_filter_caps().unwrap(), 1);
            assert_eq!(
                (
                    snapshot.num_ts_filter,
                    snapshot.num_section_filter,
                    snapshot.num_pcr_filter
                ),
                (32, 30, 4)
            );
            assert_eq!(
                (
                    snapshot.num_pes_filter,
                    snapshot.num_audio_filter,
                    snapshot.num_video_filter
                ),
                (4, 1, 1)
            );
            assert_eq!(
                (snapshot.num_playback, snapshot.num_record),
                (8, expected_record)
            );
            assert_eq!(snapshot.fmq_runtime_budget_bytes, fmq_mib * MIB);
            assert_eq!(snapshot.pes_runtime_budget_bytes, 4 * MIB);
            assert_eq!(snapshot.playback_processing_budget_bytes, 385_024);
            assert_eq!(snapshot.cleanup_reaper_capacity, reaper);
        }
    }

    #[test]
    fn exhausted_object_budget_keeps_only_the_highest_priority_capabilities() {
        let ids = (1..=101).collect::<Vec<_>>();
        let (snapshot, selected) = CapabilitySnapshot::compose_for_frontends(&ids).unwrap();
        assert_eq!(selected, ids);
        assert_eq!(snapshot.public_demux_ids().unwrap(), vec![1]);
        assert_eq!(snapshot.public_demux_filter_caps().unwrap(), 0);
        assert_eq!((snapshot.num_playback, snapshot.num_record), (0, 0));
        assert_eq!(snapshot.fmq_runtime_budget_bytes, 0);
        assert_eq!(snapshot.cleanup_reaper_capacity, 204);
        assert!(CapabilitySnapshot::compose_for_frontends(&[1, 1]).is_err());
    }

    #[test]
    fn absent_frontend_does_not_suppress_demux_and_dvr() {
        let (snapshot, ids) = CapabilitySnapshot::compose_for_frontends(&[]).unwrap();
        assert!(ids.is_empty());
        assert_eq!((snapshot.num_playback, snapshot.num_record), (8, 8));
        assert_eq!(snapshot.fmq_runtime_budget_bytes, 344 * MIB);
        snapshot.validate_dependency_closures().unwrap();
    }

    #[test]
    fn demux_dependent_capability_requires_a_published_demux() {
        let mut snapshot = CapabilitySnapshot::product_default();
        snapshot.public_demuxes = [None; 8];
        assert!(snapshot.validate_dependency_closures().is_err());
    }

    #[test]
    fn suppressed_pes_assembler_capability_requires_zero_pes_budgets() {
        let mut snapshot = CapabilitySnapshot::product_default();
        snapshot.num_pes_filter = 0;
        snapshot.num_audio_filter = 0;
        snapshot.num_video_filter = 0;
        assert!(snapshot.validate_dependency_closures().is_err());

        snapshot.pes_max_bytes_per_filter = 0;
        snapshot.pes_runtime_budget_bytes = 0;
        assert!(snapshot.validate_dependency_closures().is_ok());
    }

    #[test]
    fn pending_event_capacity_tracks_published_filter_capability() {
        let mut snapshot = CapabilitySnapshot::product_default();
        snapshot.filter_pending_event_capacity_per_filter = 0;
        assert!(snapshot.validate_dependency_closures().is_err());

        snapshot.num_ts_filter = 0;
        snapshot.num_section_filter = 0;
        snapshot.num_audio_filter = 0;
        snapshot.num_video_filter = 0;
        snapshot.num_pes_filter = 0;
        snapshot.num_pcr_filter = 0;
        snapshot.pes_max_bytes_per_filter = 0;
        snapshot.pes_runtime_budget_bytes = 0;
        snapshot.num_record = 0;
        snapshot.num_playback = 0;
        snapshot.public_demuxes = [None; 8];
        assert!(snapshot.validate_dependency_closures().is_ok());
    }

    #[test]
    fn failed_reservation_does_not_consume_budget() {
        let snapshot = CapabilitySnapshot {
            fmq_runtime_budget_bytes: 1024,
            ..CapabilitySnapshot::product_default()
        };
        let mut ledger = CapacityLedger::default();
        assert!(ledger
            .reserve_filter(snapshot, 1, FilterOpenType::TsRaw, 2048)
            .is_err());
        ledger
            .reserve_filter(snapshot, 1, FilterOpenType::TsRaw, 1024)
            .expect("failed reservation must leave budget unchanged");
        ledger.release_filter(1).expect("release succeeds");
    }

    #[test]
    fn record_filter_claims_filter_fmq_bytes_while_payloadless_filter_does_not() {
        let snapshot = CapabilitySnapshot {
            fmq_runtime_budget_bytes: 4096,
            ..CapabilitySnapshot::product_default()
        };
        let mut ledger = CapacityLedger::default();
        ledger
            .reserve_filter(snapshot, 1, FilterOpenType::TsPcr, 4096)
            .unwrap();
        ledger.release_filter(1).unwrap();
        ledger
            .reserve_filter(snapshot, 2, FilterOpenType::TsRecord, 4096)
            .unwrap();
        assert!(ledger
            .reserve_filter(snapshot, 3, FilterOpenType::TsRaw, 1)
            .is_err());
        ledger.release_filter(2).unwrap();
        ledger
            .reserve_filter(snapshot, 3, FilterOpenType::TsRaw, 4096)
            .unwrap();
        ledger.release_filter(3).unwrap();
    }

    #[test]
    fn playback_processing_is_reserved_once_and_released_with_dvr() {
        let snapshot = CapabilitySnapshot::product_default();
        let mut ledger = CapacityLedger::default();
        ledger.reserve_dvr(snapshot, 7, 4096).unwrap();
        ledger
            .reserve_playback_processing(snapshot, 7, DvrKind::Playback, 4096)
            .unwrap();
        ledger
            .reserve_playback_processing(snapshot, 7, DvrKind::Playback, 4096)
            .unwrap();
        ledger.release_dvr(7).unwrap();
    }

    #[test]
    fn product_playback_selection_claim_matches_maximum_runtime_buffer() {
        let bytes_per_dvr = required_playback_processing_bytes(usize::MAX);
        let expected = bytes_per_dvr * 8;
        let requested = CapabilitySnapshot::product_default();
        assert_eq!(bytes_per_dvr, 48_128);
        assert_eq!(requested.playback_processing_budget_bytes, expected);
        let (selected, _) = CapabilitySnapshot::compose_for_frontends(&[]).unwrap();
        assert_eq!(selected.num_playback, 8);
        assert_eq!(selected.playback_processing_budget_bytes, expected);
        let mut ledger = CapacityLedger::default();
        for id in 1..=8 {
            ledger.reserve_dvr(selected, id, 4 * MIB as i32).unwrap();
            ledger
                .reserve_playback_processing(selected, id, DvrKind::Playback, 4 * MIB as i32)
                .unwrap();
        }
        assert_eq!(ledger.playback_processing_used, expected);
        for id in 1..=8 {
            ledger.release_dvr(id).unwrap();
        }
        assert_eq!(ledger.playback_processing_used, 0);
    }

    #[test]
    fn playback_processing_claim_matches_bounded_allocation() {
        let queue_capacity = 4 * MIB;
        let processing_bytes = required_playback_processing_bytes(queue_capacity);
        let snapshot = CapabilitySnapshot {
            playback_processing_budget_bytes: processing_bytes,
            ..CapabilitySnapshot::product_default()
        };
        let mut ledger = CapacityLedger::default();
        ledger
            .reserve_dvr(snapshot, 7, queue_capacity as i32)
            .unwrap();
        ledger
            .reserve_dvr(snapshot, 8, queue_capacity as i32)
            .unwrap();
        assert!(ledger
            .reserve_playback_processing(snapshot, 7, DvrKind::Playback, queue_capacity as i32)
            .is_ok());
        assert!(ledger
            .reserve_playback_processing(snapshot, 8, DvrKind::Playback, queue_capacity as i32)
            .is_err());
        ledger.release_dvr(7).unwrap();
        assert!(ledger
            .reserve_playback_processing(snapshot, 8, DvrKind::Playback, queue_capacity as i32)
            .is_ok());
        ledger.release_dvr(8).unwrap();
    }

    #[test]
    fn av_filters_do_not_claim_the_ts_pes_budget() {
        let snapshot = CapabilitySnapshot {
            pes_runtime_budget_bytes: MAX_PES_BUFFER_BYTES,
            ..CapabilitySnapshot::product_default()
        };
        let mut ledger = CapacityLedger::default();
        ledger
            .reserve_filter(snapshot, 1, FilterOpenType::TsPes, 4096)
            .unwrap();
        ledger
            .reserve_filter(snapshot, 2, FilterOpenType::TsAudio, 4096)
            .unwrap();
        ledger
            .reserve_filter(snapshot, 3, FilterOpenType::TsVideo, 4096)
            .unwrap();
        assert!(ledger
            .reserve_filter(snapshot, 4, FilterOpenType::TsPes, 4096)
            .is_err());
        ledger.release_filter(1).unwrap();
        ledger
            .reserve_filter(snapshot, 4, FilterOpenType::TsPes, 4096)
            .unwrap();
        for id in [2, 3, 4] {
            ledger.release_filter(id).unwrap();
        }
    }

    #[test]
    fn av_filter_open_does_not_preclaim_payload_budget() {
        let snapshot = CapabilitySnapshot {
            num_audio_filter: 0,
            num_video_filter: 1,
            ..CapabilitySnapshot::product_default()
        };
        let mut ledger = CapacityLedger::default();
        ledger
            .reserve_filter(snapshot, 1, FilterOpenType::TsVideo, 4096)
            .unwrap();
        ledger.release_filter(1).unwrap();
        ledger
            .reserve_filter(snapshot, 2, FilterOpenType::TsVideo, 4096)
            .unwrap();
        ledger.release_filter(2).unwrap();
    }

    #[test]
    fn product_snapshot_closes_audio_and_video_av_dependencies() {
        let snapshot = CapabilitySnapshot::product_default();
        assert_eq!(snapshot.num_audio_filter, 1);
        assert_eq!(snapshot.num_video_filter, 1);
        assert_eq!(snapshot.num_pes_filter, 4);
        assert!(snapshot.pes_runtime_budget_bytes >= snapshot.pes_max_bytes_per_filter * 4);
        snapshot
            .validate_dependency_closures()
            .expect("product capabilities must close their actual resource claims");
    }
}
