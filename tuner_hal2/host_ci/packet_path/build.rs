fn main() {
    // 独立packet-path試験のcrate rootはserviceのboot moduleを持たない。
    println!("cargo::rustc-check-cfg=cfg(packet_path_test_only)");
    println!("cargo::rustc-cfg=packet_path_test_only");
    println!("cargo::rerun-if-changed=build.rs");
}
