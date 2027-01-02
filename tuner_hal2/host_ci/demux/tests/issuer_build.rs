#![cfg(all(test, issuer_probe = "issuer_build"))]

// 本体の兄弟モジュールからの操作を検査するため、同じクレートでコンパイルする。
include!("../../../demux/src/lib.rs");

mod issuer_privacy_probe {
    use crate::{
        FilterCallbackAdmission, FilterCallbackEvent, FilterCallbackOrder, FilterCallbackPermit,
        FilterCallbackStart, FilterStatusEvent,
    };

    fn forbidden_admission() {
        let _ = FilterCallbackAdmission {
            delivery_generation: 1,
            start_id: Some(1),
            order: 1,
            revision: 0,
            media_terminal: None,
            // コンパイル による型検査専用で、関数は実行されない。
            inner: unreachable!(),
        };
    }

    fn forbidden_order() {
        let _ = FilterCallbackOrder {
            filter_id: 1,
            event: FilterCallbackEvent::Status(FilterStatusEvent::DataReady),
            // コンパイル による型検査専用で、関数は実行されない。
            key: unreachable!(),
        };
    }

    fn forbidden_start() {
        let _ = FilterCallbackStart {
            generation: 1,
            sequence: 1,
            revision: 0,
            filter_id: 1,
            start_id: 1,
            // コンパイル による型検査専用で、関数は実行されない。
            gate: unreachable!(),
        };
    }

    fn forbidden_permit() {
        let _ = FilterCallbackPermit {
            delivery_generation: 1,
            start_id: Some(1),
            order: 1,
            revision: 0,
            media_terminal: None,
            // コンパイル による型検査専用で、関数は実行されない。
            kind: unreachable!(),
            started: true,
            committed: false,
            // コンパイル による型検査専用で、関数は実行されない。
            inner: unreachable!(),
        };
    }
}
