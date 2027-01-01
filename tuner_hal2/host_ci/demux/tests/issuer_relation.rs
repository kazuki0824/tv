#![cfg(all(test, issuer_probe = "issuer_relation"))]

// 同一クレートのruntime内にある兄弟モジュールから検査する。
include!("../../../demux/src/lib.rs");
