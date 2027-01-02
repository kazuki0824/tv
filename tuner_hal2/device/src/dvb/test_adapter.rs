// 回帰試験で実際のreader openと別adapterのidentityを検査するための試験fixture。
pub struct DvbTestAdapter(std::path::PathBuf);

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

impl Drop for DvbTestAdapter {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            if error.kind() != std::io::ErrorKind::NotFound {
                use std::io::Write;
                // 試験後片付けの診断出力失敗をpanicへ変換しない。
                let _diagnostic_result = writeln!(
                    std::io::stderr(),
                    "DVB test fixture cleanup failed: {error}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DvbTestAdapter;

    #[test]
    fn drop_handles_removed_fixture_and_failed_cleanup_without_panic() {
        for replace_with_file in [false, true] {
            let adapter = DvbTestAdapter::new("/dev/null");
            let directory = adapter.0.clone();
            std::fs::remove_dir_all(&directory).unwrap();
            if replace_with_file {
                std::fs::write(&directory, []).unwrap();
            }
            // stderrへの書込みが失敗してもDropからpanicしない。
            drop(adapter);
            if replace_with_file {
                assert!(directory.is_file());
                std::fs::remove_file(&directory).unwrap();
            } else {
                assert!(!directory.exists());
            }
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn drop_survives_stderr_write_failure() {
        // 実際に標準エラー出力がENOSPCになる子プロセスで、後片付けの診断失敗を検査する。
        let module = module_path!().split_once("::").unwrap().1;
        let test_name =
            format!("{module}::drop_handles_removed_fixture_and_failed_cleanup_without_panic");
        let full = std::fs::File::options()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test_name, "--nocapture"])
            .stderr(std::process::Stdio::from(full))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "{stdout}");
    }
}
