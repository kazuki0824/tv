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

// ホスト回帰で実際のreader openと別adapterのidentityを検査するための試験fixture。
#[cfg(any(test, feature = "test-px4-session"))]
pub struct DvbTestAdapter(std::path::PathBuf);

#[cfg(any(test, feature = "test-px4-session"))]
impl DvbTestAdapter {
    pub fn new(control_device: &str) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "tuner-dvb-adapter-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir(&directory).unwrap();
        let fixture = Self(directory);
        std::os::unix::fs::symlink(control_device, fixture.frontend_path()).unwrap();
        std::fs::write(fixture.dvr_path(), [0u8; 256]).unwrap();
        fixture
    }

    pub fn frontend_path(&self) -> std::path::PathBuf {
        self.0.join("frontend0")
    }

    pub fn dvr_path(&self) -> std::path::PathBuf {
        self.0.join("dvr0")
    }
}

#[cfg(any(test, feature = "test-px4-session"))]
impl Drop for DvbTestAdapter {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("DVB test fixture cleanup failed: {error}");
        }
    }
}
