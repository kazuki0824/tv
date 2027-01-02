pub mod abi;
pub mod explicit_scan;
pub mod tune_mapping;

pub use abi::*;
pub use explicit_scan::dvb_scan_requests;
pub use tune_mapping::{
    delivery_system, normalized_tune_request_from_common, tune_property_pairs,
    DvbTunePropertyPairs, DvbTuneRequest,
};

/// 選局nodeと同じDVB adapter・frontend番号に対応するDVR nodeを導出する。
pub fn dvr_path_for_frontend_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    if !maleicacid_tuner_hal2_common::device_node_path_has_valid_bytes(path) {
        return None;
    }
    let parent = path.parent()?;
    let index = path.file_name()?.to_str()?.strip_prefix("frontend")?;
    if parent.as_os_str().is_empty()
        || index.is_empty()
        || !index.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let index = index.parse::<u32>().ok()?;
    Some(parent.join(format!("dvr{index}")))
}

#[cfg(any(test, feature = "test-px4-session"))]
mod test_adapter;
#[cfg(any(test, feature = "test-px4-session"))]
pub use test_adapter::DvbTestAdapter;
