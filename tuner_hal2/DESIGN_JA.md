# Tuner HAL2 実装構造設計

## 本書の責務

本書は、`tuner_hal2`における論理責務の分割、依存方向、AIDL境界とドメイン処理の接続、実装owner/anchorとの対応を定義する。

公開AIDLの状態、戻り値、能力値、資源寿命、確定点、巻き戻し、後片付け、ワーカー、キュー、section/PES/TS処理は`../TUNER_HAL_DESIGN_JA.md`を正とする。PSI/SI表固有の意味解釈は`../arib_si_engine_rs/DESIGN_JA.md`を正とする。本書はこれらの契約を再定義せず、`tuner_hal2`の論理責務へ対応付ける。

物理ファイル名、module名、type名、関数名はAOSP公開契約またはARIB規範ではない。ただし、`../TUNER_HAL_DESIGN_JA.md`の論理契約を実装へ一意に接続するため、実装owner/anchorと許可entry pointは、本書の`共通transaction / use-caseの規範実装アンカー`で追跡アンカーとして固定する。責務を変えないrename、split、mergeだけでは公開設計変更にならないが、同一変更でアンカーを更新し、移動前後に複数ownerを残してはならない。論理契約の状態、phase、確定点、rollback / cleanup、failure semanticsは本書へ再掲せず`../TUNER_HAL_DESIGN_JA.md`を参照する。

## 実TSホスト試験のHAL接続

TISのRobolectricから起動する試験専用実行器は、既存`host_ci/demux`のCargo packageに配置し、製品`demux/src/lib.rs`を直接linkする。`host_ci/common`の製品`TsPacketCompletionBuffer`へ入力ファイル全体を4093-byte単位で与え、返されたpacketを`ValidatedTsPacket::validate()`、`DemuxRuntime::push_validated_ts_packet_from_typed_request()`へ渡す。入力元は単一の`TsInputOrigin::frontend`世代とする。これは受信機器read後の処理境界への注入であり、driver ioctl、frontend tune、service runtime全体やAIDLサービスを実行した結果ではない。

フィルター生成・設定・開始には既存の`FilterRuntimeRegistrationRequest`、`FilterRuntimeConfigureRequest`、`FilterRuntimeOperationRequest`を使う。入力前にfixtureの参照表にある9組のPID／table IDへTS sectionフィルターを作り、raw=false、CRC検査あり、repeatありにする。これは固定受信条件の試験であり、PAT解析による動的フィルター起動の証明にしない。PID／table ID以外の期待サービス情報をHAL実行器へ渡さず、意味解析はTIS側の既存SI解析器に任せる。

ホストで置換するものは既存`host_ci/fmq`のメモリ内キューとOS接続部分だけとする。PID選択、section組立、CRC判定、repeat、キューへの書込み、`PipelineGeneratedEvent::SectionPayloadReady`生成とコールバック配送票の発行・受理・確定は製品処理を使う。section配送票のFilter ID・通知長・ヘッダー情報を同じ入力の観測結果と件数・順序も含めて突き合わせ、配送票の確認済みpayloadだけを出力する。各フィルターの容量は65536 byteとし、全入力後にフィルターと対応するホストキューのbyte列を、そのフィルターのevent payload連結と照合してから出力を成功扱いする。登録順序とfilter IDの対応は実行器が保持し、別フィルターのキューとの比較を防ぐ。メモリ内キューの一致を実FMQ共有メモリ／EventFlagの検証と呼ばない。

file末尾では`TsPacketCompletionBuffer::drain_for_boundary()`を使用し、未排出の完全packetも同じ入口へ渡す。残ったbyte数を終了報告へ記録し、短いpacketをゼロ埋めしない。元データを切り詰めたり、繰り返し再生によって末尾と先頭を連結したりしない。停止・解放は既存のtyped操作と所有者に従う。新たな製品用owner、公開テストAPI、環境変数による製品の入力切替、TS／SI parserのコピーを作らない。

試験本体、期待値、受信順序、失敗判定は`../tis/DESIGN_JA.md`の「実TSによるホスト結合試験」を参照する。この接続設計は既存の製品共通部品の責務・状態・公開契約を変更しない。

同じfixtureを用いるAVC AU/PTSのhost回帰は、既存`demux/src/av/video_timestamp.rs::captured_transport_frames_have_individual_timestamps`を製品parserの正規試験として使用し、TIS側の同workflowから明示実行する。CI接続と入力同一性検査は`../tis/DESIGN_JA.md`の「同一実TSによるAVC AU・PTSホスト回帰」を参照する。AVC解析本体、試験の期待値、`#[ignore]`属性は変更せず、SI section用実行器へAVC責務を追加しない。

HEVC TSのAV配送・初回投入回帰では、同じ実行器の試験専用モードでfixtureのPMTに対応するTsVideo filter（HEVC stream type）を追加する。製品demuxのAV配送処理で発行した配送票と観測済みMediaの対応を件数・順序も含めて照合し、配送票のevent-local backingのdescriptorからoffset/length/PTSを取得し、既存handle/data ID解放APIを通す。ホストでのみdma-buf allocatorをmemfdに置換する。section用の検査はそのまま維持する。AVとsectionの期待値、TISへの入力と投入順の検査は`../tis/DESIGN_JA.md`の「HEVC TSによるAV配送・初回投入のホスト結合試験」を正とする。製品の状態・配送契約・公開API・AV parserは追加・変更しない。

## VTS device agentの実装責務境界

`maleicacid_tuner_hal2_vts_agent`はhost側VTS profile CLIからだけ使用するtest-onlyのdevice-side bridgeとする。通常productのTuner HAL runtime責務へ組み込まず、公開`android.hardware.tv.tuner.ITuner/default`へ接続して一時的な`IFrontend` / `IDemux` / `IFilter`を所有する。起動時はfrontend callback登録後にdemuxを開いて`setFrontendDataSource()`を完了し、最初のsection要求でTS `SECTION` filterをopen/configure/startしてから1回だけtuneし、`DEMOD_LOCK`確認後にFMQから完成済みsection payloadを取得してhostへ返す。以後のsection要求は同じtune generationを維持する。

1つのfrequency候補は1つのagent processかつ1つのtune generationで解決し、そのsessionを保持したままPAT、PATから選択されたPMT、SDT actualの各sectionをhostへ供給する。agentはPAT/PMT/SDTの意味解析、service選択、elementary PID選択、`VtsEnvironmentProfile`の解釈、HAL capabilityの変更を行ってはならない。

SIの構文・意味解析は`../arib_si_engine_rs/DESIGN_JA.md`を正本とし、host側`maleicacid_arib_si_engine_vts_host`はcanonical `libmaleicacid_arib_si_engine_core`へ接続する。device agent側に独立したPAT/PMT parser、section意味解析、service選択ロジックを持たせない。

C++はAIDL FMQ descriptorのimport/read境界だけに限定し、Binder/AIDL制御、frontend/demux/filter session lifetime、tune/LOCK確認はRustが所有する。agentのproduct/test imageへの配置、adb-push、除去、SELinux/linker policyに応じたtest image経路は`INTEGRATION.md`を正とし、本書では再定義しない。

## 責務の一方向参照

| 正本 | 所有する内容 | 他文書での扱い |
|---|---|---|
| `TUNER_HAL_DESIGN_JA.md` | AOSP公開契約、VTSと能力公開、TS伝送構文、Table ID別section長、公開状態、寿命、失敗時遷移、共通部品の論理契約 | `tuner_hal2`は実装責務へ接続するだけとし、同じ状態表を持たない |
| `arib_si_engine_rs/DESIGN_JA.md` | PSI/SI表固有の意味解析と意味オブジェクト | Tuner HAL公開状態または伝送長を定義しない |
| `tuner_hal2/DESIGN_JA.md` | 実装内の論理責務、依存方向、実装owner/anchor、許可entry point、禁止bypass | 公開契約の値・状態・phase・確定点・rollback/cleanup・failure semanticsを独自定義しない |
| `tuner_hal2/CODE_CONVENTION.md` | 実装規約、禁止構造、静的検査観点 | 状態遷移または戻り値を定義しない |

依存はAIDL境界からドメイン処理へ向かう。下位層がAIDL objectまたはBinder statusを保持してはならない。

```mermaid
flowchart TD
    A[AIDL境界] --> B[サービス調停]
    B --> C[ドメイントランザクション]
    C --> D[機器・demux・FMQ]
    C --> E[資源台帳]
```

## 論理コンポーネント

| 論理責務 | 入力 | 所有するもの | 所有しないもの |
|---|---|---|---|
| AIDL境界 | AIDL引数、callback、object handle | AIDL値の外形検証、typed requestへの変換、Binder statusへの変換 | ドメイン状態、backend、rollback方針 |
| サービス調停 | typed request、root/object識別子 | object所有関係、世代の再検証、操作の振り分け、単一lock snapshot | packet解析、driver固有I/O |
| ドメイントランザクション | 検証済みrequest、予約済み資源 | `../TUNER_HAL_DESIGN_JA.md`の同名transaction契約を実装ownerへ接続するtyped request/entry mapping | Binder表現、AIDL callback実体、確定点・補償・rollback・quarantine semanticsの独自定義 |
| 機器適合 | frontend/LNB要求 | device probe、driver固有設定、実状態の確認 | 公開能力の捏造、上位状態の直接変更 |
| demux処理 | 入力元とTS packet | demux / packet ingress componentから`PacketPipeline` / `StreamBoundaryTxn` / `FilterProducerDrainGate`のtyped entryへの実装mapping | 入力元generation、continuity、section/PES assembler、Filter delivery generationのmutation ownership、PSI/SI意味解析、公開object寿命 |
| FMQ・callback配送 | 確定済みpayload/event | FMQ / EventFlag / callback delivery componentからqueue・callbackのcanonical owner / typed entryへの実装mapping | queue/generation state、callback delivery outcomeのmutation ownership、backend状態の巻き戻し、worker制御失敗分類 |
| 資源台帳 | 予約・確定・解放要求 | object数、FMQ、PES、AV、DVR、descrambler、workerの使用権 | 公開能力値の独自算出 |
| 後片付け管理 | 閉鎖、所有者消滅、失敗した解放 | `../TUNER_HAL_DESIGN_JA.md`のcleanup契約を実装ownerへ接続するtyped cleanup entry mapping | 通常操作への復帰判断、未完手順・retry authority・quarantine semanticsの独自定義 |

### r52の復号鍵参照の責務

製品固定parameterと共有方式は`../開発規則.md`の「r52のMULTI2固定値と動的鍵状態」、CAS側のsession/token対応・Ks更新・失効は`../cas_plugin/DESIGN_JA.md`を正とする。Tuner側はtokenで内部鍵状態を参照してpacketを復号するconsumerであり、CAS側のECM処理やKs更新を所有しない。

公開状態・診断は`../TUNER_HAL_DESIGN_JA.md`の「診断可観測性の固定」、鍵状態の更新・参照寿命は`../cas_plugin/DESIGN_JA.md` §10～13、排他制御の実装規約は`CODE_CONVENTION.md`を参照する。対応する実装箇所を次に示す。

| 処理 | 実装箇所 |
|---|---|
| 製品の共有参照への結合と局所読取り | `descrambler/src/cas_key_resolver.rs::{ProductCasKeyResolver, ProductKeyReference}` |
| `setKeyToken()`の調停 | `service_runtime/src/descrambler_ops.rs::TunerServiceRuntime::set_descrambler_key_token_for_object`から`DescramblerKeyTxn`への接続 |
| 共有参照の結合・参照数管理とパケット用の局所取得結果 | `service_runtime/src/descrambler_key_table.rs::{DescramblerKeyTable, DescramblerPacketKeys}` |
| ライブ入力の鍵参照と配送 | `service_runtime/src/boot.rs::FrontendDemuxPacketSink` |
| Playback DVRの鍵参照と配送 | `service_runtime/src/boot/demux_filter_dvr_ops.rs::TunerServiceRuntime::consume_playback_dvr_for_object`から`PlaybackConsumeTxn`への接続 |

CAS側の更新・参照・失効と、Tuner再起動時の参照結合破棄の責任主体は`../cas_plugin/DESIGN_JA.md` §11.2を参照する。Tunerの参照cacheをCAS鍵状態の正本や復元元にせず、参照結合の喪失と鍵状態自体の喪失を区別する。

### px4 ISDB-T 保留選局の取り込み開始接続

PX4 ISDB-Tの`PTX_SET_CHANNEL EAGAIN`後の公開意味、終端期限、`LOCKED` / `NO_SIGNAL`、`PTX_START_STREAMING` / `PTX_STOP_STREAMING`の規範順序は`../TUNER_HAL_DESIGN_JA.md`の「px4_drv ロック 方針」を正とし、本節では再定義しない。

実装では`device/src/runtime/backend_worker.rs::FrontendBackendTuneExecutor`が`Px4ChannelApplyResult::PendingUnlocked`を保持し、`BackendTuneOps::defer_streaming_start_until_lock()`を通じて`device/src/runtime/tune_txn.rs::apply_backend_tune`内の通常の取り込み開始を延期する。延期された取り込みの開始済み状態は同じ機器オープン資源を所有する`FrontendBackendSession`に従属させ、別の永続所有者へ複製しない。

保留セッションの取り込み開始入口は`FrontendBackendSession::start_streaming_after_lock()`とし、正規のフロントエンド選局・走査ワーカーが確定したロックを確認した後だけ同入口へ接続する。後片付け側は同セッションの開始済み状態を参照して既存の停止・閉鎖入口へ接続し、保留専用の第二ワーカー、第二トランザクション、第二期限、別の取り込み状態所有者を追加しない。

PX4のlive選局は`service_runtime/src/frontend_worker_txn.rs`から、`device/src/runtime/live_pump.rs::FrontendLivePumpOwner::prepare()`、`BackendTuneOps::defer_streaming_start_until_lock()`、`FrontendBackendSession::start_streaming_after_lock()`、`PreparedFrontendLivePump::activate()`へ接続する。START前のbound Demuxの公開オブジェクト寿命とstream generationのsnapshot再検証、およびSTART-in-flight同期は、`service_runtime/src/registry.rs::FrontendDemuxStartGuard`を既存`RuntimeRegistry`のrelation ownerに従属する局所予約として使用し、同一frontendのSTART二重発行だけを防ぐ。外部`PTX_START_STREAMING`中はruntime lockを保持せず、relation mutationはguardを拒否条件にせず既存`DemuxFrontendSourceTxn`として進める。START後のcurrent relation再検証、consumer消失時のpump/capture停止、prepared pumpの取消し・停止回収、guard解放、Demux close/drop-leakのcleanup retryへの接続は既存ownerのtyped入口だけを使用し、START専用のrelation epoch、mutation generation、rollback lease、第二queue、第二workerを追加しない。準備時と回収期限用のsnapshotは既存の公開object tableとDemux stream generationから取得し、照合はRuntimeQueryの借用走査で全対象を検査する。既存の識別子を再発行する第二の寿命台帳は設けない。caller-visibleな公開結果とSTART/activate/取消しの線形化条件は`../TUNER_HAL_DESIGN_JA.md`のPX4 live開始契約と`DemuxFrontendSourceTxn`を正とし、本節では再定義しない。

### px4 TMCC TSID list device-adaptation境界

px4固有のTMCC TSID readbackは「機器適合」責務に閉じる。ABI mirrorの実装anchorは `device/src/px4/abi.rs::PtxTmccTsidList` / `PTX_GET_TMCC_TSID_LIST`、raw resultのshape検証と `EAGAIN` のtyped pending化は `device/src/px4/tmcc_tsid.rs`、exclusive device-open resourceを再利用するread entryは `device/src/runtime/backend_worker.rs::FrontendBackendSession::observe_tmcc_tsid_list()` とする。公開値、readiness、scan callbackの規範意味は `../TUNER_HAL_DESIGN_JA.md` を正とし、本節で再定義しない。

device-adaptation層は `FrontendRuntime`、AIDL object、callback artifactを直接変更しない。取得結果はtyped observationとしてservice_runtimeへ返すだけとし、persistent frontend generation/stateへ接続する場合は既存frontend ownerのtyped mutation pathを使う。driver readbackのために第二のdevice-open owner、固定BS TSID表、VTS/profile専用ioctl bypassを追加しない。

### PX4・Linux DVB共通のLNB実装境界

公開状態・給電要求・共有レール・固定給電の開始／解放・隔離後の回収とFD寿命の規範は`../TUNER_HAL_DESIGN_JA.md`の「LNB機器の資源規則」を正とし、ここでは実装の所在とロック境界だけを示す。

FrontendRuntimeに従属するFrontendControlFdは生成時にbackendと制御nodeのpathを保持する。選局・LNB適用の計画は同じ所有先を機器I/O前に照合する。Linux DVBの候補登録前検証、FrontendBackendSessionのreader descriptor生成とopen前照合はdeviceの`dvb::dvr_path_for_frontend_path`を共用する。両backendの制御nodeとDVBのDVR nodeは、候補登録前の該当検証と機器I/O直前の所有先照合でcommonの`device_node_path_has_valid_bytes`により生の最終成分を検証し、物理基板の識別子に対する検証とは区別する。電圧適用計画は生成時にcontrol FDを必須とする。FrontendControlFdは共通のPoisonTrackedMutexをRuntimeLockKind::FrontendControlFdで所有し、汚染をHalError::LockPoisonedとして伝達する。物理open中のFD寿命照会は待機せず使用中として扱い、照会で強参照を取得せず、最後の機器FDをservice lock内で閉じない。

レール・固定給電lease・公開要求の状態はLnbRegistryとLNB crateの既存所有者に置く。解放延期と試行状態はLnbRegistry.fixed_power_releaseが既存leaseの取得寿命とFrontend操作世代に結び付けて保持する。開始予約は発行元leaseの寿命に結び付く複製不能票、適用・解放・closeは既存の状態変更票を使用する。最後の固定給電OFF準備はLnbControlTxnが同じレールのcontrol FDを参照するworker/readerを照合する。機器I/O gateはservice lock外で取得し、機器I/O中も状態ロックを保持しない。公開objectのDrop漏れ記録は既存cleanup commandをobject tableに照合する。開始失敗時の解放判定はFrontendWorkerRegistryの既存回収義務とreaper完了処理へ接続する。

### ロック汚染の実装境界

`common/src/poison_lock.rs::PoisonTrackedMutex`は各既存所有者のロックと検出回数を一体で保持する従属部品とし、所有者の状態や後片付け義務は持たない。取得は`lock`、条件変数待機は`wait`へ集約する。`RuntimeLockKind`と`LockPoisonDiagnostic`を`HalError::LockPoisoned`へ接続し、従来のサービス状態・Filterゲート・汎用ワーカー結果ロック専用の分類は流用しない。失敗時の意味は`../TUNER_HAL_DESIGN_JA.md`の「ロック汚染の識別と伝達」を参照する。

| 所有する場所 | 接続箇所 |
|---|---|
| `aidl_service/src/callback_store.rs`・`service_context.rs` | コールバック保管、死亡通知の同期・登録先、代替診断、破棄時診断。`AidlCallbackStoreError::into_hal_error`は汚染記録を保持する |
| `aidl_service/src/cleanup_reaper.rs` | 回収処理の所有者格納ロック |
| `control/src/lib.rs::WorkerRuntimeSupervisor` | `start_supervised` / `request_supervised_stop` / `request_supervised_reset` / `take_supervisor_action`と`WorkerRuntimeSupervisorStartOperation::start()`を管理状態のtyped入口とする。DVR通知側へ可変registry guardを公開せず、開始中stop/restart、active/reaping、開始失敗時の論理semanticsは`../TUNER_HAL_DESIGN_JA.md`の`WorkerRuntime`を正とする |
| `device/src/runtime/frontend_worker.rs` | 取消し理由の読取り・書込み・終了結果への接続 |
| `service_runtime/src/diagnostics.rs` | DVR確定後通知・通知回収・コールバック整合性診断の記録・取得・消去 |
| `service_runtime/src/cleanup_execution.rs::SharedCleanupDiagnostics` | 既存のFrontend worker／公開object後片付け診断ごとに`PoisonTrackedMutex`を使用し、`HalError::CleanupDiagnosticLockPoisoned`でロック識別と実際の記録失敗回数を伝達する。 |
| `demux/src/runtime/queue_runtime.rs::QueueEpochProtocol` | キュー世代の取得と待機、主処理・取消しの失敗保持。`DemuxRuntimeError::queue_runtime_error`と`service_runtime/src/boot/demux_error.rs`を通して伝達する。サービス境界ではDVR IDも保持する`HalError::QueueEpochLockPoisoned`へ写像する |

### 機器診断の取得境界

`aidl_service/src/tuner_service.rs::TunerAidlService`のBinder標準`dump`から、`service_context.rs::AidlServiceContext::diagnostic_snapshot()`へ接続する。取得対象と実装入口は次のとおり。

| 対象 | 既存保持先からの取得入口 |
|---|---|
| 機器別の選局障害 | `TunerServiceRuntime::frontend_backend_diagnostic_snapshots()` → `FrontendRuntime::backend_failure_diagnostic_snapshot()` |
| フロントエンド状態・受信処理の報告・終了事由・記録失敗 | `TunerServiceRuntime::frontend_diagnostic_snapshots()` → `FrontendRuntime::snapshot()` |
| フィルターとフロントエンドのコールバック障害 | `AidlServiceContext::{filter_callback_delivery_diagnostic_snapshot, frontend_callback_delivery_diagnostic_snapshot}()`。既存の代替保持先と欠落情報も取得 |
| フロントエンドワーカーの終了・後始末の障害 | `TunerServiceRuntime::frontend_worker_cleanup_diagnostics()` |
| DVR確定後通知・通知回収・コールバック整合性診断 | `AidlServiceContext`が保持する既存の共有診断参照の`snapshot()` |
| 破棄時の診断 | `AidlServiceContext::drop_leak_error_diagnostic_snapshot()`と記録失敗回数 |
| demux配下の操作・取消し・登録解除の障害 | `TunerServiceRuntime::demux_transaction_diagnostics()`。登録解除は`child_open_context.rs::record_child_unregister_failure`で削除対象と実際に失敗した準備・削除・隔離の型付き`DemuxRuntimeError`を同じ記録へ保存する |

`FrontendBackendDiagnosticSnapshot`と`FrontendDiagnosticSnapshot`の取得入口を`ServiceDiagnosticSnapshot`へ集約する。各snapshotの保持先・記録処理・状態変更権限は既存所有者に残し、コールバックの取得入口を呼ぶ前にサービス状態ロックを解放し、出力I/Oも全ロックの解放後に行う。領域別取得失敗と取得済み記録の論理semanticsは`../TUNER_HAL_DESIGN_JA.md`の「診断可観測性の固定」を正とする。

パケット処理の破棄・配送失敗は`boot/packet_ops.rs::record_packet_pipeline_diagnostics`が入力元共通の記録入口となる。`TunerServiceRuntime`の`BoundedDiagnosticStore<PacketPipelineDiagnosticRecord>`が分離器ID・世代・型付き診断・記録時刻・検証済みフロントエンド入力のヘッダー情報を保持し、既存`DiagnosticSnapshot`を通して`ServiceDiagnosticSnapshot.packet_pipeline`へ渡す。Filter FMQ配送の容量不足・queue runtime障害・write失敗・short write・EventFlag wake失敗・その他は、同じservice runtime ownerに属する累積`PacketDeliveryFailureTotals`として分類・集計し、`ServiceDiagnosticSnapshot.packet_delivery_failure_totals`で公開する。boundedイベント履歴が脱落しても累積件数を保持し、明示的な診断clearで初期化する。別の配送制御ownerを作らず、同じ`record_packet_pipeline_diagnostics()`で計上する。鍵に関する診断の保持先は既存のデスクランブラ診断領域を使用する。
未配送AV割当ての回収失敗は既存の`DemuxRuntimeErrorKind::AvBackingFailure`から`service_runtime/src/boot/demux_error.rs::demux_runtime_error_to_hal`で同じFilter IDを保持する`HalError::AvBackingFailure`へ接続し、先頭エラーの返却順と実際に発生した回収・隔離失敗を既存の複合失敗および診断へ伝達する。投影後のAIDL配送・回収の結果集約もservice_runtimeの共通`collect_filter_callback_av_recovery_result`に接続し、既存の診断精算と実回収失敗を区別する。全体隔離のFilter/DVR後片付けは`DemuxRuntime::quarantine`、局所DVR隔離は`quarantine_dvr_runtime`から同じ型付き結果を返し、先行の実回収失敗は維持する。Frontend worker終端に伴うDemux隔離失敗は、物理worker終端受理と独立して既存`DemuxTransactionDiagnosticRecord::Quarantine`へ対象Demux・Frontend・操作世代・実失敗を記録する。AIDL statusの写像は変更せず、別の診断所有者・台帳は追加しない。

受信報告の実装は`device/src/runtime/live_pump.rs::FrontendLivePumpReport`、既存の診断への転記は`frontend_runtime.rs::FrontendLivePumpDiagnostic::from_report()`に置く。飽和の有無と読み取り再試行回数も同じ診断へ転記する。加えて稼働中ポンプの読取進捗をgenerationに帰属するread-only `FrontendLivePumpProgressSnapshot`として既存Frontend診断から取得できるものとし、prepared/active、受信byte、配送TS packet、EINTR、WouldBlockの累積を区別する。既存のfrontend ownerがこの観測参照を保持し、次generationへの更新時に古い参照を切り離す。進捗観測に第二の制御owner、watchdog thread、TS本文の収集を追加しない。診断の論理契約は`../TUNER_HAL_DESIGN_JA.md`の「診断可観測性の固定」「診断counter飽和契約」、取得手順は`INTEGRATION.md`を参照する。

### TMCC TSID observation の frontend owner 接続

scan時の有限再観測は`service_runtime/src/frontend_worker_txn.rs::observe_stream_id_list_with_retry()`、状態確定と通知の接続は同moduleの`commit_and_deliver_frontend_scan_lock()`を既存frontend worker内の実装入口とする。公開順序・待機上限・取消し・失敗時の扱いは`../TUNER_HAL_DESIGN_JA.md`のscan契約を正とする。

productionのpx4 ISDB-S TMCC observationは `service_runtime/src/frontend_worker_txn.rs` のfrontend workerだけがdevice-adaptation entryを呼び、persistent valueのownerは既存 `device/src/runtime/frontend_runtime.rs::FrontendRuntime` とする。workerは取得結果を直接mutationせず、既存の有限正規入口 `service_runtime/src/frontend_ops.rs::FrontendTuneScanTxn::accept_operation_event()` へtyped eventとして渡す。同entryがcurrent operation generationを再検証した後、`service_runtime/src/boot/frontend_txn.rs::FrontendTxn::record_frontend_stream_id_list()` から `FrontendRuntime::record_stream_id_list()` へ接続する。worker側に第二のlist cache、generation、retry registryを置かない。 `FrontendRuntime`の一覧保持値は未確定・ロック喪失・確定一覧のいずれかを保持する。世代・走査候補の切替で未確定へ戻し、ロック喪失後は再ロックまで確定待ちと区別する。

AIDL `STREAM_ID_LIST` queryは `ObjectMethodUseCase` のread-only query経路から同一状態ロック内で `FrontendRuntime` の現在値を借用し、公開応答に必要な一覧だけを所有値へ変換する。query中にdriver I/O、worker起動、state mutationを行わない。scan `INPUT_STREAM_IDS` は同じcommitted valueから `FrontendScanNotification::InputStreamIds` を作り、既存 `FrontendTuneScanTxn::accept_operation_event` / callback delivery pathによるgeneration fenceを迂回しない。device pending (`EAGAIN`) はpersistent failure stateを新設せず未commitのまま扱い、公開semanticsは `../TUNER_HAL_DESIGN_JA.md` を正とする。

## 公開メソッドの接続規則

静的inventory／capability参照メソッドはservice_runtimeのcapability/query ownerからAIDL応答変換へ接続し、動的な`IFrontend.getStatus()`／`getFrontendStatusReadiness()`はfrontend status query ownerからAIDL応答変換へ接続する。`CapabilitySnapshot`と`FrontendStatusSnapshot`の値、更新・無効化条件、同期/非同期read条件、公開statusは`../TUNER_HAL_DESIGN_JA.md`の該当契約を正とし、本書では再定義しない。

更新系メソッドは、AIDL境界からservice_runtimeのobject-method / domain use-case ownerへtyped requestを渡し、そこから資源台帳、domain transaction、backend adapterの各ownerへ接続する。AIDL境界はBinder表現との変換だけを担当し、service_runtime / domain ownerを迂回してbackendまたはregistryを直接変更しない。

lifecycle/owner/generation検証、引数検証との優先順位、再検証、execution authority、資源予約、外部副作用、phase order、commit point、pre-commit rollback、post-commit cleanup、失敗時statusは`../TUNER_HAL_DESIGN_JA.md`のobject method契約・各API状態表・同名transaction契約を正とし、本書では再定義しない。

### 契約正本と実装入口の対応

公開transactionの状態、phase、確定点、rollback / cleanup、failure semanticsは`../TUNER_HAL_DESIGN_JA.md`の同名論理契約を正とする。本節が規範として所有するのは、論理契約名から`tuner_hal2`の実装ownerへの対応と、ownerを迂回して第二の実装ownerを作ることの禁止だけである。

| 契約 | 実装所有者 | 禁止入口 |
|---|---|---|
| object method | サービス調停のobject method use-case | AIDL methodからbackend、registry、低水準dispatchを直接呼ばない |
| `RootOpenTxn` | サービス調停のルートオープン手順所有者 | AIDL層で実行時資源割当、オブジェクト表、巻戻し補助処理を直接扱わない |
| `ChildOpenTxn` | サービス調停の子オープン手順所有者 | AIDL補助処理で台帳IDを再解釈せず、`Filter` / `DVR` / `TimeFilter`等が別の子オープン所有者を持たない |
| public close / owner loss / Drop | `ObjectCloseTxn` | AIDL、Drop、Reaper、個別objectが別のclose ownerを持たない |
| descrambler key | `DescramblerKeyTxn` | callerがkey台帳を直接変更しない |
| descrambler PID | `DescramblerPidTxn` | `addPid()` / `removePid()` callerが別のPID mutation ownerを持たない |
| descrambler session cleanup | `DescramblerSessionCleanupTxn` | close/invalidate callerがPID、key、pool台帳を直接変更しない |
| Filter source relation | `SourceBoundaryTxn` | filter wrapperまたはAPI別use-caseが接続graphを直接変更しない |
| Demux frontend source relation | `DemuxFrontendSourceTxn` | `IDemux.setFrontendDataSource()` callerがrelation ownerを迂回しない |
| stream boundary | `StreamBoundaryTxn` | relation、queue、A/V sync、PCR、callback、descramblerの各ownerを迂回しない |
| `PacketPipeline` | `PacketPipeline` | 通常のパケット入力・解析・フィルタ振分けを`StreamBoundaryTxn`へ吸収せず、別の正規パケット処理所有者を設けない |
| `FrontendTuneScanTxn` | フロントエンド選局・走査の手順所有者 | ワーカー、下位実装接続層、コールバック層がフロントエンド所有者を迂回しない |
| Record DVR / Filter relation | `RecordDvrFilterRelationTxn` | DVR側とFilter側が別のrelation ownerを持たない |
| Frontend / LNB assignment relation | `FrontendLnbRelationTxn` | frontend object method use-caseまたはLNB registry ownerがrelation/leaseを別commitしない |
| LNB永続状態・物理I/O直列化 | `LnbRegistry` | `LnbControlTxn`、固定給電、安全状態復帰、DiSEqCが別の永続状態所有者または物理I/Oロックを持たない |
| LNB永続制御手順 | `LnbControlTxn` | 永続制御APIごとに別の制御手順所有者を持たず、`LnbRegistry`の永続状態・物理I/O所有権を吸収しない |
| callback registration | `CallbackRegistrationUseCase`。`RuntimeCallbackRegistry`とBinder callback artifactの保管主体は別責務 | AIDL façadeまたはdomain別use-caseが別のregistration ownerを持たない |
| post-commit callback failure | `PostCommitCallbackFailureTxn` | API別に同型handlerを設けない |
| Filter / DVR flush cleanup orchestration | `QueueCleanupUseCase` | API別に別のflush cleanup orchestratorを設けない |
| DVR playback consume | `PlaybackConsumeTxn` | playback workerが別のconsume ownerを持たない |
| A/V sync relation | `AvSyncRegistry` | API、filter wrapper、`StreamBoundaryTxn`がregistryを迂回しない |
| PCR clock anchor | `PcrClockAnchorStore` | APIまたは`StreamBoundaryTxn`がstoreを迂回しない |
| worker lifecycle mechanism | `WorkerRuntime`が唯一のcanonical A state owner。`WorkerHandle`は`WorkerRuntime`に従属するopaqueなtyped handle / authority表現 | `WorkerHandle`を第二のgeneric lifecycle ownerまたは第二のstate正本として扱わず、別のgeneric worker lifecycle ownerも重ねない |
| worker failure classification | `WorkerFailureClassifier` | 各ownerがclassifierを迂回して別のfailure classification ownerを設けない |
| `FrontendWorkerTerminationUseCase` | フロントエンド固有の終了手順所有者。汎用寿命管理のcanonical state ownerは`WorkerRuntime`であり、`WorkerHandle`は従属物理要素 | フロントエンド固有の終了手順へ汎用寿命管理の所有責務を吸収せず、ワーカー・AIDL層が別の終了手順所有者を持たない |

#### 共通化対象の A/B/C 分類境界

共通化対象の分類は論理状態と責務の単位で行い、Rustの型数、ファイル数、モジュール数、スレッド配置、共有参照方式を分類根拠にしない。次の順序で判定する。

- **A**: 呼出しを越えて状態の正本を持つ。一意な状態所有者と一意な変更入口を設ける。その正規変更入口は正規状態所有型自身に置く。競合する操作要求が複数の実行主体から並行して到達し得る場合は、正規入口で順序を一意に確定できなければならない。具体的な排他制御、単一所有の実行主体、命令待ち行列などの方式は実装側で選ぶ。古い操作や競合する操作を識別しなければ整合性を保てない場合に限り、必要な世代番号や一回性権限を追加する。Aに排他制御が必要な場合、その同期手段の所有者と取得規則は当該Aの設計に含める。所有者間の入れ子取得は通常の接続手段にせず、正規契約が複合確定を要求する最終確定区間だけ、後述の有向非巡回取得規則に従って限定的に許可する。Aの状態所有境界を曖昧にする外側からの無条件な`Arc<Mutex<A>>`包装を標準形にしない。
- **B**: 呼出しを越える状態の正本は持たないが、複数段階の手順そのものを一意化する必要がある。一意な手順所有者と明示された正規入口を設ける。通常の関数制御だけで進行順序を保持できる場合は追加の状態機械を設けない。追加の状態表現が必要な場合も呼出し単位に閉じ、列挙型で段階を明示し、段階ごとに必要な値は対応する列挙子に保持する。手順が複数の実行主体にまたがる場合は型付き要求と型付き結果で責務境界を明示し、B自身の共有永続状態を作らない。同じ操作の二重実行を防ぐことが契約上必要な場合に限り一回性権限を追加する。共有永続状態が必要になった場合は、既存Aへ状態を置くか、A/Bの責務境界を設計側で再判定する。Bが一回の呼出し内で複数の実行主体へ処理を分配する場合、Bの可変な進行状態を直接変更する主体は一つに限定する。各実行主体は型付き結果を返し、その一つの調停主体だけが結果を集約して進行状態を更新する。
- **C**: 呼出しを越える状態の正本も、一意化すべき複数段階手順も持たない分類・変換責務とする。分類Cであることだけを理由に、状態機械、世代番号、一回性権限、排他制御、ワーカー、キュー、タイマーを追加しない。

この判定は`Send` / `Sync`を決めない。具体型の`Send` / `Sync`要件は、AIDL/Binder等の外部API・実行基盤が境界型へ課す型制約と、選択したRust実装で実際に生じるスレッド間の所有権移送・共有参照から別途決める。分類、論理上の並行要求、複数の呼出経路だけを理由に、内部の正本所有型や従属型へ`Send` / `Sync`を機械的に要求しない。

正規論理契約を実装へ一意に追跡できるよう、Aでは正規論理契約名と正規状態所有型名を一致させる。B/Cでは正規の手順所有者、分類器所有者、または正規入口のRust識別子・経路に、正規論理契約名そのもの、またはその機械的な`snake_case`形を直接現し、これを**正規名称標識**とする。

一つの論理契約を一つのファイルや一つのモジュールへ固定する必要はない。補助処理や呼出し単位の文脈型を別の名前や別のファイルへ分けてもよい。ただし、正規所有者と正規入口は一意に追跡できなければならない。正規入口が複数必要な場合は、有限の操作集合として明示し、すべて同じ正規名称標識から追跡できるようにする。関数名を一律に`execute`へ固定しない。

呼出元は正規入口を使用し、同じ手順や分類を別経路で手書きし直してはならない。本来その共通部品を使用すべき呼出元が正規名称標識を経由せず、別名の所有者・別入口・下位操作の直接組合せによって同じ責務を再構成している場合は、重複実装、迂回実装、旧実装残存の監査異常として扱う。

名称変更時は、正規論理契約名、規範実装アンカー、正規名称標識、正規入口とその呼出元、対応する検査を同一変更で更新する。旧名を同一責務の恒久的な互換入口として残さない。現在の実装名を維持することだけを理由に、正規論理契約名を変更しない。

Cの正規分類器・変換器は、同じ意味判断を行う正規入口を一つにし、呼出元が再分類する必要のない型付き結果を返す。呼出元が生の`errno`、文字列、下位実装固有の詳細などから同じ分類を再実装してはならない。

A/B/Cの分類と`Txn` / `UseCase` / `Context`の命名判定は別である。Bであることだけを理由に`Txn`と呼ばず、命名は次節および`../TUNER_HAL_DESIGN_JA.md`の共通部品命名規則に従う。

##### `WatermarkClassifier` の分類境界

`WatermarkClassifier` は Filter / Record DVR / Playback DVR に共通する閾値比較の実装責務だけを一意化する分類Cの純粋分類器とする。公開statusの意味、threshold値の由来、queue snapshotの意味、比較式、判定優先順位、直前statusの保持、callback抑止、`statusMask`、`DATA_READY`、`OVERFLOW`は `../TUNER_HAL_DESIGN_JA.md` の各Filter/DVR契約だけを正本とし、本書では再定義しない。

`WatermarkPolicy` は公開API種別ではなく比較規則の形だけを表す変更不能な列挙型とし、variant集合を `OccupancyBand { low, high }` と `ReadableWritableBand { low, high }` の2つだけに固定する。`WatermarkDecision` はAIDL非依存の型付き分類結果とし、variant集合を `Empty`、`Low`、`High`、`Full`、`NoTransition` の5つだけに固定する。各variantをどの条件で生成し、どの公開statusへ射影するかは `../TUNER_HAL_DESIGN_JA.md` の正本契約を参照し、本書へ比較条件を複製しない。

各status評価の呼出元は、評価開始時にcommit済みsettings / queue契約から当該正本契約が要求する `WatermarkPolicy` を構成し、`WatermarkClassifier::new(policy)` のようなconstructorで変更不能なpolicyをclassifier instanceへ束縛してから、同一評価のqueue snapshotだけを分類入口へ渡す。分類入口はpolicyを追加引数として受け取らず、classifier instanceのpolicyを評価中に更新しない。threshold変更が正規契約上commitされた後の次回評価では、新しいcommit済みsettingsから新しいpolicyを構成して新しいclassifier instanceを生成する。classifier instanceを呼出し越しの正本状態として保持せず、lock、generation、worker、queue、timer、callback状態を追加しない。

`WatermarkPolicy`へ `Filter` / `RecordDvr` / `PlaybackDvr` のような公開API種別tagを持たせず、classifier内部でAIDL statusを生成しない。各domain ownerは `WatermarkDecision` を `../TUNER_HAL_DESIGN_JA.md` の正本契約に従って公開statusへ射影する。

#### `Txn` / `UseCase` / `Context` の物理名称境界

`Txn` の論理上の成立条件は `../TUNER_HAL_DESIGN_JA.md` の共通部品命名規則を正とする。本書では、その判定結果を物理アンカーへ反映する。取引境界を所有しない共通調停手順は `UseCase`、正規手順所有者ではない呼出し単位の非公開補助型は `Context` とし、実装都合だけで `Txn` を付けない。

#### 共通transaction / use-caseの規範実装アンカー

次表は`../TUNER_HAL_DESIGN_JA.md`の同名論理契約を`tuner_hal2`へ接続する物理module/file/type、許可entry point、禁止bypassを固定する。加えて、本書が実装内の分類C共通部品として定義する分類器については、その物理anchor、許可entry point、禁止bypassだけを同表で固定し、公開status semanticsは`../TUNER_HAL_DESIGN_JA.md`を正とする。

| 契約 | 実装owner / anchor | 許可entry point | 禁止する迂回 |
|---|---|---|---|
| object method | `service_runtime/src/object_method_use_case.rs::ObjectMethodUseCase`。補助moduleは`service_runtime/src/method_validation.rs` / `service_runtime/src/method_dispatch.rs` | `aidl_service/src/object_runtime/mod.rs`の`execute_*_use_case*`、`plan_unavailable_object_method_use_case()`、`execute_object_query_use_case()`、domain側`TunerServiceRuntime::*_for_object` | 個別AIDL methodからの先行runtime query、`AidlMethodAdapter::plan()`直接実行、backend/registry直接変更 |
| `RootOpenTxn` | `service_runtime/src/root_object_ops.rs::RootOpenTxn<'a>`。巻戻しprimitiveは`service_runtime/src/open_rollback.rs`に従属させる。Frontend・Demux・Descramblerは`open_root_object`の同一呼出しでPrepared登録、同じ状態ロック内の登録識別情報と公開IDの検証、確定または取消を行う。取消の対象は同呼出しが確保した登録と資源に限定し、AIDL helperに回収権限を渡さない。LNBは同一呼出しのPrepared登録と既存runtimeのopen結果から確定または取消を行う | `RootOpenTxn::{open_root_object, open_lnb_root_object_for_id, open_lnb_root_object_by_name}`。要求のAPI種別はこの所有者が決定し、通常試験とAIDL試験も同じ入口に接続する | AIDL層で実行時資源割当、オブジェクト表、巻戻し補助処理を直接扱う。別名のルートオープン手順を第二の正規所有者として残さない |
| `ChildOpenTxn` | `service_runtime/src/boot/demux_filter_dvr_ops.rs::ChildOpenTxn<'a>`を正規入口とし、allocation / registration / commit / rollbackの実手順は`service_runtime/src/boot/child_open_context.rs::impl ChildOpenTxn<'_>`が同じ型へ実装する。第二の`Context` ownerを置かない | `aidl_service/src/child_object_open.rs`の`open_filter_child_for_owner_object_with_request_builder()` / `open_dvr_child_for_owner_object_with_request_builder()`を含む、`Filter` / `DVR` / `TimeFilter`等の子オブジェクト生成用正規入口 | API別の資源割当・後始末所有者、`RuntimeObjectEntry.ledger_id`の再解釈、`Filter` / `DVR`だけの別の正規子オープン所有者 |
| `ObjectCloseTxn` | `service_runtime/src/object_close_txn.rs::ObjectCloseTxn`。物理domain cleanup指示の構築は同moduleに閉じ、確定済みのclose試行または隔離義務のroot世代だけを対象とし、0件または1件を保持する。Frontend owner lossの公開LNB候補は `object_table.rs` の同一runtime入口で既存registryから解決して同じtableへ確定し、候補の任意指定入口を置かない。close計画には対象と権限を保持し、試行開始時に対象の一致を確認してから、本人・子孫・所有LNBのcallback解除指示を既存RuntimeCallbackRegistryのkind／ID／世代／APIに基づき一度だけ列挙する。DVR通知workerの回収指示はcallback登録と独立して保持する | `aidl_service/src/object_runtime/mod.rs`のpublic close / owner-loss / Drop接続とservice_runtimeのshutdown/reaper接続 | 別のclose owner、AIDL/Drop/worker/Reaperの直接cleanup、rootと異なるdomain対象の指定 |
| `DescramblerPidTxn` | `service_runtime/src/boot/descrambler_txn.rs::DescramblerPidTxn<'a>`がsource検証、排他確認、session commit、失敗診断の実手順を所有し、`service_runtime/src/descrambler_session.rs::DescramblerPidTxn<'a>`を単一sessionのatomic commit primitiveとして使用する | `service_runtime/src/descrambler_ops.rs`のPID変更処理入口 | AIDL層またはデスクランブラ実装からPID台帳を直接変更、鍵変更・セッション後片付けと同じ別名所有者だけを入口にする |
| `DescramblerKeyTxn` | `service_runtime/src/boot/descrambler_txn.rs::DescramblerKeyTxn<'a>`。`service_runtime/src/descrambler_session.rs::DescramblerKeyTxn<'a, KeyTable>`と`service_runtime/src/descrambler_key_table.rs`はatomic primitiveとして従属させる | `TunerServiceRuntime::descrambler_key_txn()`から`DescramblerKeyTxn::set_key_token()`へ接続するtoken参照の結合・解除入口 | AIDL層またはデスクランブラ実装から鍵台帳を直接変更、CAS側のKs更新を同ownerへ統合、PID変更・セッション後片付けと同じ別名所有者だけを入口にする |
| `DescramblerSessionCleanupTxn` | `service_runtime/src/boot/descrambler_txn.rs::DescramblerSessionCleanupTxn<'a>`。`service_runtime/src/descrambler_session.rs::DescramblerSessionCleanupTxn<'a, KeyTable>`と`service_runtime/src/descrambler_key_table.rs`はatomic primitiveとして従属させる | `TunerServiceRuntime::descrambler_session_cleanup_txn()`から`DescramblerSessionCleanupTxn::{unregister_runtime, cleanup_for_demux_owner_loss}`へ接続するclose / Demux無効化入口 | AIDL層またはデスクランブラ実装からPID・鍵・プール台帳を直接変更、通常のPID・鍵変更所有者へ後片付け責務を統合する |
| `SourceBoundaryTxn` | `demux/src/runtime/source_boundary.rs::SourceBoundaryTxn`（FilterRuntimeの従属状態。接続先・関係世代を保持） | `demux/src/runtime/source_boundary.rs::{apply_filter_source_boundary_change, connect_filter_source_boundary_change}`へ接続するFilter source use-case、`SourceBoundaryTxn::reset_existing_connection()`によるsource Filter close/unlink・世代更新接続。境界処理の成功後に関係世代を確定する | filter wrapper/cleanup callerによるgraph直接変更、demux/frontend ownerとの統合 |
| `DemuxFrontendSourceTxn` | `service_runtime/src/boot/demux_filter_dvr_ops.rs::DemuxFrontendSourceTxn`。frontend bind前のStarted Playback DVR排他検査も同ownerで行う。`service_runtime/src/registry.rs::FrontendDemuxStartGuard`はPX4 START外部I/O中だけ保持する失敗不能な局所予約として同relation ownerへ従属し、独立contractまたはrelation state正本にしない。`service_runtime/src/registry.rs::PreparedDemuxFrontendBindingChange`は同relation ownerに従属する一回性prepared mutationで、`prepare_demux_frontend_binding_change()`だけが発行し、`commit_prepared_demux_frontend_binding_change()`だけがby-valueで消費する。独立A/B/Cとして数えない | `IDemux.setFrontendDataSource()` object use-case、Frontend/Demux close接続。逆向きのPlayback DVR start前検査は`service_runtime/src/boot/child_open_context.rs::transact_start_dvr_runtime()`。PX4 START guardはfrontend workerのsnapshot再検証と同じruntime lock区間でのみ取得する | cleanup callerによるrelation直接編集、`SourceBoundaryTxn`への統合、frontend入力とPlayback入力の同時active化、START専用relation epochまたは第二のrelation owner追加 |
| `StreamBoundaryTxn` | `demux/src/runtime/generation_boundary.rs::StreamBoundaryTxn` | `service_runtime/src/boot/packet_ops.rs`の型付き境界処理入口。準備済みpipeline・drain権限を同一DemuxRuntime内で消費する | 準備票の別runtime・別呼出しへの持出し、正規状態所有型の恒久別名または第二の正規所有者を残すこと、関係・キュー・A/V同期・PCR・コールバック・デスクランブラ各所有者の直接変更 |
| `PacketPipeline` | `demux/src/parser/packet_pipeline.rs::PacketPipeline` | `service_runtime/src/boot/packet_ops.rs`の型付きパケット入力処理入口 | `StreamBoundaryTxn`への通常パケット処理吸収、AIDL・下位実装・Filterコールバックからの`PacketPipeline`直接変更、第二の正規パケット処理所有者または正規手順所有者の追加 |
| `RecordDvrFilterRelationTxn` | `demux/src/runtime/demux.rs::RecordDvrFilterRelationTxn（DvrRuntimeの従属状態）` | Record DVR `attachFilter()` / `detachFilter()`、Filter/DVR close、demux cleanup接続。DemuxRuntime内で準備と確定を同一の排他的借用で完結させ、DVRの閉鎖では境界処理後に所有する関係をDVRと共に破棄する | object側shadow relationの直接変更、準備票の別runtime・別呼出しへの持出し |
| `FrontendLnbRelationTxn` | `service_runtime/src/registry/frontend_lnb_relation.rs::FrontendLnbRelationTxn`。LnbRegistryに従属する唯一の割当・lease参照正本。変更入口は同型の `commit` / `release`。service runtime guardを受け、registryの可変借用は同owner内に閉じる。 | `IFrontend.setLnb()` object use-case、Frontend close時の`ObjectCloseTxn` typed assignment release、公開`ILnb.close()`の完了時の同一ownerのrelease | frontend use-case/LNB registryによるrelation・lease別commit、`LnbControlTxn`へのassignment ownership統合 |
| `LnbRegistry` | `service_runtime/src/registry.rs::LnbRegistry`。公開情報・割当と物理I/O権限を保持し、永続電気状態・共有レール需要は従属所有部分`lnb/src/rail_registry.rs::LnbRailRegistry`だけで保持する。論理close票の生成・受理は同部分に限定し、準備済み状態適用・close完了票は非複製runtimeの発行元とopen寿命を照合し、端子の識別は`LnbRuntimeId`で保持する。確定した割当先と割当参照はservice側の既存割当leaseにだけ保持し、正引き・逆引きおよび参照数はそこから導出する。最後の給電需要は固定給電leaseと公開電圧要求によって判定する。deviceの物理電圧適用計画と分類付き適用入口のサービス側使用箇所は `service_runtime/src/boot/lnb_txn/lnb_backend_adapter.rs::ServiceRuntimeLnbProfileAdapter` に限定し、生の電圧変更ioctlはdevice内だけで使用する。参照の初期化はFrontend/LNBの全状態初期化と同時に行う | `LnbControlTxn`の準備済み変更の準備・確定・取消し、HAL内部固定給電、安全状態復帰の型付き物理I/O入口。現行profileの公開制御は対象・寿命・入力・対応能力を検証し、未対応要求に物理I/O権限を取得しない。寿命確認は`LnbRailRegistry::validate_control_lifetime`に接続し、通常適用中と隔離後の固定給電OFF回収中を既存状態型の`Applying`と`RecoveringFixedPowerOff`で区別する | 永続状態・世代・失敗・隔離・共有レールのリース参照数の別所有者、`LnbRegistry`を迂回するbackend I/O、I/O権限待ち中のregistry状態ロック保持 |
| `LnbControlTxn` | 正規B手順所有者・入口は`service_runtime/src/boot/lnb_txn/lnb_control_txn.rs::LnbControlTxn` | `ILnb.setVoltage()` / `setTone()` / `setSatellitePosition()` object use-case | API別制御手順所有者、呼出しを越える状態・世代・失敗状態・操作ロックの所有、`LnbRegistry`を迂回するbackend I/O、`sendDiseqcMessage()`の同手順への統合 |
| `CallbackRegistrationUseCase` | 正規B手順所有者は`service_runtime/src/callback_registry.rs::CallbackRegistrationUseCase`。`RuntimeCallbackRegistry`は実行時登録簿の状態所有者、`aidl_service/src/callback_store.rs`はBinderコールバック生成物の保管主体であり、いずれも`CallbackRegistrationUseCase`へ統合または同名化しない | `IFrontend.setCallback()` / `ILnb.setCallback()`等のAIDLファサードからサービス実行時のコールバック登録入口 | AIDLファサード・ドメイン別処理による別の登録所有者、`RuntimeCallbackRegistry`またはコールバック生成物保管主体をBの共有進行状態として所有すること、コールバック生成物の別保管先 |
| `PostCommitCallbackFailureTxn` | `service_runtime/src/post_commit_callback_failure_txn.rs::PostCommitCallbackFailureTxn` | domain commit後のcallback delivery failureを受けたcompletion use-caseからのtyped入口 | API別handler、classifierまたはdomain ownerの置換 |
| `FilterProducerDrainGate` | `demux/src/runtime/queue_runtime.rs::FilterProducerDrainGate`。局所取消し失敗の格納先は同ファイルの`GateInner::cleanup_failures`、記録・読取り入口は`GateInner::{record_cleanup_failure, record_cleanup_poison, check_cleanup}`。失敗時の意味は`../TUNER_HAL_DESIGN_JA.md`の0-S-3Bの同名契約、型への写像は`CODE_CONVENTION.md`の§7を参照する。 | Filter/SharedFilter data path、`QueueCleanupUseCase`からのtyped入口 | 公開API/worker/`QueueCleanupUseCase`からのgate内部直接変更、DVR ownerとの統合 |
| `QueueEpochProtocol` | `demux/src/runtime/queue_runtime.rs::QueueEpochProtocol` | DVR data path、`QueueCleanupUseCase`からのtyped入口 | 公開API/worker/`QueueCleanupUseCase`からのprotocol内部直接変更、`PlaybackQueueBacking` ownerとの統合 |
| `QueueCleanupUseCase` | `service_runtime/src/queue_cleanup_use_case.rs::QueueCleanupUseCase` | Filter/DVR `flush()` object use-case。Filter/DVRのDemux内排出・queue確定・状態更新・parser/通知破棄・下流世代更新は同一の排他的借用で完結させ、各phase結果とDVRの外部residualを集約する | 下位protocol内部への直接アクセス、API別orchestrator、Filter/DVR cleanup準備票・完了票の持出し |
| `PlaybackConsumeTxn` | `service_runtime/src/playback_consume_txn.rs::PlaybackConsumeTxn` | `PlaybackConsumeTxn::{prepare, begin_consume, consume, discard_for_boundary}`、保留パケットから`boot/packet_ops.rs::decide_descrambled_packet`への接続 | worker/FMQ/packet helperによる別consume owner |
| `WatermarkClassifier` | `demux/src/runtime/watermark_classifier.rs::{WatermarkClassifier, WatermarkPolicy, WatermarkDecision}` | Filter / Record DVR / Playback DVRのstatus評価が、commit済み契約値からexactly-oneの変更不能`WatermarkPolicy`を構成してconstructorへ渡し、同一評価のqueue snapshotだけを分類入口へ渡す | API / domain別のwatermark classifier、分類入口へのpolicy再注入、classifier内部のAIDL status生成、statusMask・callback状態・queue所有、domain種別tagによる分岐 |
| `FrontendTuneScanTxn` | `service_runtime/src/frontend_ops.rs::FrontendTuneScanTxn`が、AIDL外形検証済みtyped requestを受けた後のcanonical preflight、固定給電準備、worker start/stop、rollback、operation event / terminal acceptanceを直接所有する。product-profile / backend availabilityの第二ownerをAIDL serviceまたはdevice mapperへ置かない | `FrontendTuneScanTxn`の有限正規入口集合 `begin_tune` / `begin_scan` / `stop_tune` / `stop_scan` / `accept_operation_event` / `accept_worker_terminal_from_worker`。AIDL境界はAIDL外形検証・typed変換後に`begin_*` / `stop_*`だけを呼び、ワーカー・下位機器処理の完了通知橋渡しは`accept_*`だけを呼ぶ | AIDL serviceによるproduct-profile / backend availability判定、worker・機器層・callback層によるcanonical preflightの迂回、Demux所有者の吸収、第二の正規所有者化、有限正規入口集合外での選局・走査進行の再実装 |
| `AvSyncRegistry` | `demux/src/runtime/av_sync_registry.rs::AvSyncRegistry` | filter configure/unregister/close、demux closeからのtyped relation入口 | API/filter wrapper/`StreamBoundaryTxn`からのregistry直接変更、PCR ownerとの統合 |
| `PcrClockAnchorStore` | `demux/src/runtime/pcr_clock_anchor.rs::PcrClockAnchorStore` | PCR観測、stream boundary側のtyped invalidation入口 | APIまたは`StreamBoundaryTxn`からのstore内部直接変更、A/V sync ownerとの統合 |
| `ServiceFailureState` | `service_runtime/src/boot.rs::TunerServiceRuntime`に従属する`ServiceFailureState`を物理A状態ownerとする | 読取りは`TunerServiceRuntime::failure_state`から取得する`ServiceFailureState::snapshot`、更新は`TunerServiceRuntime::{mark_service_critical, mark_shared_service_critical}`と`lock_shared`の汚染検出経路 | 別のservice-critical状態ownerまたは汚染回数owner、`ServiceFailureSnapshot`等の診断snapshot側からの状態変更。不可逆性・再初期化・汚染時の論理semanticsは`../TUNER_HAL_DESIGN_JA.md`を正とする |
| `WorkerRuntime` | `control/src/lib.rs::{WorkerRuntime, WorkerHandle, WorkerRuntimeReaperQueue, WorkerRuntimeSupervisor, WorkerRuntimeCleanup, WorkerCleanupAuthority}` がgeneric worker生成・停止・wake・join/result-completionと、同ownerが発行するbounded reaper/pending/supervisor従属handleの唯一の物理canonical A state owner。`service_runtime/src/worker_runtime.rs`は同型のre-export、service failure-classification接続、product定数だけを持ちpersistent generic stateを所有しない。`WorkerHandle` / reaper / supervisorはconstructorを公開せず`WorkerRuntime`のtyped factoryからのみ発行し、独自generation/retry/reaper正本を持たない。回収待ち登録表と受信待ち行列は`PoisonTrackedMutex`を使用し、ロック識別・検出回数・飽和の正本は各ロック自身だけに置く。受信待ち行列の汚染後に回収器全体を利用不能とする`WorkerReaperFailureState`は`receiver_unavailable`ラッチと最初のlane終端失敗を保持し、ロック汚染カウンターを所有しない。laneとFilter遅延配送は既存`WorkerRuntime::spawn_with_context`へ接続する`spawn_observed`で型付き終端を観測する。直接の汚染は`WorkerRuntimeReaperPending::lock_state`と`lock_reaper_receiver`から`LockPoisonDiagnostic`を保持した型付き失敗へ接続する。後片付け値の保管主体は`WorkerRuntimeCleanup`、実行権限は`WorkerCleanupAuthority`とする。発行入口は`WorkerRuntime::retain_cleanup`と`WorkerRuntimeCleanup::issue`、実行入口は`WorkerCleanupAuthority::execute`。機器要求の回収を含む保管値の帰属先は`device/src/runtime/frontend_worker.rs::FrontendWorkerRegistry`で、停止要求票と回収用処理項目は同保管値の実行権限を参照する。未完義務・再発行・隔離の意味は`../TUNER_HAL_DESIGN_JA.md`の0-S-3Bの同名契約、回収と起床の実装手順は`CODE_CONVENTION.md`の「ワーカー回収・起床の実装手順」を参照する。domain固有stop ticketのpoll/wait、domain completion/deadline actionなど、1件のWorkerRuntime-managed job実行中だけ存在して外部呼出し越しの別registry/queue/retry正本を形成しないcall-local進行状態はdomain typed jobに保持してよい | 各domain worker ownerの`WorkerRuntime`正規入口。必要な場合に同ownerが発行・管理するopaque従属handleを使用する | 従属handleによる独立したgeneration / retry / reaper state所有、別generic lifecycle owner、domain start/stop ownerの吸収 |
| `WorkerFailureClassifier` | `service_runtime/src/worker_failure_classifier.rs::WorkerFailureClassifier` | `WorkerFailureClassifier::{classify_terminal, classify_callback, cleanup_reaper_requires_service_stop, reaper_enqueue_worker_lock_poisoned}` | owner側の別classifier、classifierによるdomain ownerの置換 |
| `FrontendWorkerTerminationUseCase` | `service_runtime/src/frontend_worker_termination_use_case.rs::FrontendWorkerTerminationUseCase`。`device/src/runtime/frontend_worker.rs::FrontendWorkerRegistry`はフロントエンドworker状態、`control/src/lib.rs::WorkerRuntime`は汎用寿命状態を所有する | `FrontendWorkerTerminationUseCase::{accept_worker_terminal, cleanup_after_close_begin}` | ワーカー・AIDL層による所有者登録解除、リース、終了待ち・回収処理、失敗分類器の直接代替、汎用寿命管理の所有責務の吸収、別のフロントエンド終了手順所有者 |

公開ILnb closeの機器側確定・割当解除後の部分回収完了は、既存ObjectCloseTxnの世代付き未完義務へObjectDomainCleanupCommandから記録する。再試行・Drop隔離の計画はこの完了情報を参照する。

選局・走査の開始時は正規化済み要求と事前検査済み走査候補を同一呼出し内で引き継ぐ。待機後の対象object・世代・継続可否・給電は既存の状態ロック内で再確認する。置換前は結合Demuxの存在・Filter gate・DVR queue epochを読取照合し、実際のDemux変更は既存ストリーム境界処理に委譲する。変更前の未使用rollback snapshotは取得しない。

##### 共通の失敗伝達とワーカー管理の実装位置

公開DVR closeの通知停止前検証は、状態ロック所有者の`TunerServiceRuntime::lock_shared_by`に接続する。Frontend再検証は同じ絶対期限と`try_lock_shared`、`WorkerRuntime::wait_for_reaper_release`へ接続し、回収予約の状態照会を同じ再検証に含める。`lock_shared_by`も`try_lock_shared`と既存の`WorkerRuntime::wait_for_reaper_release`を使用し、両経路とも監督・回収期限の第二正本を持たない。DVR隔離時の停止照会と回収完了票照会は`dvr_callback_delivery.rs::finish_dvr_status_notifier_cleanup`へ接続する。停止対象は同じ`ObjectArtifactCleanupCommand`から導出して別指定しない。停止前検証と同一runtime lock区間の登録・完了票照会で既に回収義務がないことを確認できれば監督へ停止を要求しない。停止要求が回収中・完了を返した同じclose実行中は、以後の監督停止要求を行わず、現世代の回収完了票だけを同一絶対期限で照会する。開始中・停止照会競合は移管未確認として再照会し、停止応答を実join完了の代替にしない。保持する停止応答は呼出し局所の進行情報であり、回収所有権や永続状態を追加しない。確認不能の競合をSupervisorが引き受けた回収義務とは区別する。停止前照合から隔離報告確定までの間に受理された同世代の回収完了票は、既存のruntime照会と`QuarantineCleanupReport::finish`の確定lockで確認し、競合・開始中・移管済み応答を再照合する。現世代の正常回収票と正規未起動取消し票は古い開始中応答にも優先し、未受理の開始中は移管済みとしない。物理隔離報告で停止受付のみ未確認の場合は既存`ObjectCloseTxn`の`AwaitingJoins`対象集合に未確認／移管確認済みを保持する。`QuarantineAwaitingStopConfirmation`は既存cleanup受付監督から通知停止だけを再照会し、物理隔離報告未受理の権限や他の物理cleanupを再発行しない。再確認の移管票は`WorkerRuntimeSupervisor::try_request_supervised_stop_receipt`が同じ状態lock下の実回収中entryから発行し、`confirm_quarantined_dvr_notifier_stop`が既存`DvrNotifierStart`登録の同一identityと照合する。列挙値を受付確定入口へ渡さず、entry欠落時の移管票を発行しない。実join・正規未起動取消し票で既存義務を完了する。確定後の実行報告を診断に渡し、未登録推定・未受理の開始中・他の失敗を正常完了に読み替えない。期限の最終再照会区間だけは実行権を譲って再照会し、同じ期限内で照会の機会を残す。

機器要求の開始は`FrontendTxn::prepare_backend_submit`から`FrontendWorkerRegistry::prepare_backend_submit`へ接続し、未完後片付け値は既存`WorkerRuntimeCleanup`へ保持する。実行権限のworkerへの移管・消費、開始阻止条件、移管失敗・結果不明時の扱いは`../TUNER_HAL_DESIGN_JA.md`の`WorkerRuntime`契約を正とする。投入準備時だけ`FrontendWorkerPreparedSubmitTicket`を発行し、worker開始と同期補助経路の`submit_until`をこの型に限定する。準備票は初回発行済みの実行権限を直接保持し、発行失敗は準備の戻り値に返す。通常停止・投入期限超過後は回収専用の`FrontendWorkerStopTicket`を発行し、再投入に使用しない。`backend_worker.rs::FrontendBackendSubmitTicket`は当該実行区間内の非公開実装値としてcrate外へ公開しない。

非同期tuneのsubmit失敗記録は`FrontendTxn::record_frontend_backend_activation_failure_after_commit_context`で世代を照合する。旧世代は`FrontendRuntime::record_completed_backend_submit_failure`へ渡し、現世代のactivation状態変更入口へ渡さない。worker terminal resultは既存`backend_submit_terminal_result`でrollback/記録の実結果とoperation失敗を分離する。論理契約は`../TUNER_HAL_DESIGN_JA.md`の0-S-4を正とする。

Frontendの起動・停止・置換では、共通状態ロック内で新世代、既存回収票への所有権移譲、および即時結果だけを確定する。worker slot key・backend tune plan・発行済みcontext・停止回収票と結果・終端event・置換予約・回収対象`FrontendWorkerCleanupTarget`・demux世代照会は同一の`FrontendRuntimeId`を維持し、公開通知や報告用の識別値だけを整数に変換する。終端報告やスレッド終了フラグから物理終了を推定してロック内で回収しない。保持回収票の終端受理と物理終了待ちは既存のロック外回収手順へ委ねる。固定給電の開始失敗時は回収義務と現世代の受理済み物理回収証跡を参照するだけとし、証跡がない未回収の所有権・隔離された回収義務・実機制御FDの稼働参照が残る場合は給電を解放しない。終端受付後も物理回収済みの現世代だけが既存の解放条件を満たす。worker自己終端の受付では共通状態ロック内で発行済みworker contextと現行slotを照合してから操作状態・給電証跡を更新する。切り離されたslotの終端は既存の回収票を通じてstop/close/reaperが受理する。contextを持たない直接受付は試験専用とする。FrontendWorkerRegistryはworker本体が返した実後片付け結果を受けてから、起動時に登録した終端受付へ短命のFrontendWorkerTerminalを渡す。serviceは現行slotと世代を照合して終端を受理した同一状態ロック内で、同票により物理回収成功かつ隔離なしの場合だけ既存slotの証跡を確定する。稼働中のcontextには生成・更新入口を持たせず、固定給電leaseの再取得による解放証跡の失効と区別する。異なる世代・kindのslot、未完・隔離回収義務には継承しない。新たな回収owner・世代・待ち行列は持たない。 回収票のworker本体完了通知はTLS破棄を含む物理終了と異なる。期限付き公開呼出しから物理joinを実行せず、既存回収laneへ同じ予約を移す。期限内の物理回収結果だけを同じ予約とともに呼出元へ返し、期限超過は失敗状態を確定して回収専用のまま維持する。native joinはTLS破棄を含むため、期限付き待機・非blocking回収照会では既存WorkerHandleに従属する一回限りのjoin実行threadへnative handleを移管し、join完了だけを物理回収の根拠とする。join実行threadはworker本体の終端確定時に起動し、他の回収票の期限待ち中にも物理回収を進める。起動・移管失敗は型付き回収制御診断で通知し、物理join結果と区別して既存回収義務・予約を維持する。 Dropへの結果受理移管ではjoin lock内で本体完了を再観測し、先行起動失敗と再試行失敗をそれぞれ実結果と区別する。物理join結果を取得できない場合は外側の型付き失敗として通知し、worker本体の終端を合成しない。新たなdomain固有回収owner・lane・queueは追加しない。

Frontendの隔離回収は既存の`ObjectDropLeakQuarantinePlan`が発行した`ObjectDomainCleanupKind::FrontendQuarantine`の一回実行commandを`FrontendWorkerTerminationUseCase::cleanup_after_close_begin`へ渡す。対象object・世代・隔離報告待ちを同一runtime lockで検証し、通常closeと共通の物理回収手順に接続する。通常のclose用commandは隔離対象を受理せず、通常操作・資源再利用の遮断も維持する。完了確定は既存の隔離報告ownerが行う。

AIDL cleanup reaperの容量満杯時、`aidl_service/src/cleanup_reaper.rs::CleanupReaperQueue::supervise_unqueued_owner`は既存の世代付き`ObjectCloseTxn`に受付要求を記録し、`WorkerRuntime::spawn_observed`で起動した単一の受付監督workerへwakeを送る。監督は同じcleanup義務と関連ownerの実行状態を再照会する。受付待ち0件ではstop/wakeのみを待機し、未完義務ありでは既存の再照会周期でwaitする。WorkerRuntimeの終了結果は受付監督ownerの破棄時も既存の一回限りのjoin回収へ受理を移管する。物理回収の保留を完了・異常のどちらにも読み替えず、join異常と回収観測失敗は生存するruntimeの既存TunerServiceRuntime::mark_shared_service_criticalへ伝播し、ログだけで破棄しない。監督対象の未完義務・世代・回収権限は`ObjectCloseTxn`を参照するだけで再所有せず、予約容量回復後に既存reaperへ投入する。監督workerは`WorkerRuntimeReaperQueue::check_health`で共有回収器の失敗・予約lock汚染を確認し、対象キーの予約を照会して物理回収を既存reaper laneに委譲する。`service_context.rs::AidlServiceContext::defer_cleanup_to_monitor`は既存owner・隔離report待ちを同じ受付要求へ戻す。物理隔離報告後の停止未確認もlane側の同じ引渡し入口に集約し、同一対象は一度だけ通知する。別対象への引渡しは維持する。laneは局所隔離再評価の起点を同じ予約に記録する。受付要求は予約存在中も保持し、同世代の完了・Supervisor移管後に消去する。異常終端・状態不整合は既存`ServiceFailureState`へ伝播する。独立のreaperやdomain固有cleanup状態正本を追加しない。

物理joinの終了観測時刻は既存の`WorkerJoinState::Joined`に結果とともに保持する。Frontendの期限付きstop票の収集・同期投入待機、DVR監督の回収照会は同一のjoin結果を参照し、期限判定に再照会の実行時刻を使わない。期限経過後の回収は同じ票から実結果を受理し、別の回収所有者を追加しない。

回収予約の解放時刻は`WorkerRuntimeReaperPending::release_group`で確定し、同じ予約台帳ロック内で最初の保留確認と解放観測票の登録を一体に行う。回収終端状態の照会は予約台帳ロック取得より先に行い、終端ロックは保持したまま台帳を取得しない。Frontendはruntimeロック下で最初に得た観測票を保持し、固定給電の新規lease準備でも同じ票と期限を物理gate・runtimeロック外へ移して待機する。回収後の再検証ではruntimeと予約台帳の両方を即時に取得し、実際の再予約は拒否、一時的競合だけは両ロックを解放して既存期限内に再照会する。固定給電の再検証は`LnbPhysicalIoAuthority::try_execute`で物理gateも即時取得し、gate・runtime・予約のいずれかが競合した場合だけ既存期限内に待機する。確定した回収後の即時取得は期限後も可能とし、競合後は期限内のlease取得開始だけを許可する。物理I/Oの実行時間は回収待機の期限に加えない。初回競合で時刻証跡がない場合、期限後の空きを成功証跡にしない。解放観測は弱参照で呼出し寿命に従属し、別の予約権限・解放済みgroupの履歴を保持しない。DVR完了票の受理時刻は`ObjectCloseTxn`の現行object登録内に保持し、次の正規起動で置換し、objectの回収が最終確定した時点で削除する。両経路の期限判定は`WorkerRuntime::wait_for_reaper_release`に接続し、別の回収台帳は持たない。

期限付き回収待機で予約・監督・runtimeの状態ロックを待たない。競合を未完確定・汚染と区別し、既存の絶対期限と回収再照会周期で再照会する。Frontendの予約解放後のruntime再取得にも同じ期限を引き継ぐ。物理回収pollは本体完了・join状態を取得待ちせず照会するため、監督が他の票を継続して処理できる。期限後も既存の回収所有権、実完了結果および型付き汚染診断を維持する。

有界な物理join待機は同じWorkerHandle内の容量1の通知専用signalを使い、join状態の最初の照会より先に取得待ちせず受信権を取得する。発行側はjoin状態ロックを解放してから通知を非blockingで送信し、受信権や通知保留の解消を待たない。通知は先行しても一つまで保留され、実join結果や時刻は既存join状態にのみ保持する。受信権競合時も実結果照会を続け、未取得のまま最終再照会区間を寝切らない。その他の競合は既存の再照会周期、期限判定は同一の絶対期限を用いる。通知専用signalは回収票のqueueではなく、別の回収義務・worker・timerを所有しない。停止対象worker自身の起床は従来のWorkerWakeを使う。監督の本体完了照会は稼働中・完了・競合・汚染を同じ既存完了ロックから区別する。active走査は競合を飛ばし、同一キー再開始は監督状態ロックを解放して既存完了ロックの読取りを待ち、現行所有状態を再照会する。監督自身の完了照会も管理ロック外で待つ。再開始と停止・リセットの確定は既存監督状態内で行い、別の回収と汚染分類を妨げない。開始中の取消種別・再開始要求、回収中の再開始要求を変更した時だけ監督を起床させる。同じ停止・リセット・再開始の再照会は従来の未完応答を返し、起床を繰り返さない。新規移管、開始完了・失敗、物理終了等の状態変化は従来どおり通知する。DVR通知は共通監督結果型を変換せず使用する。

ワーカー管理部の失敗から`HalError`への型付き変換は`control/src/lib.rs::WorkerRuntimeOwnerFailure::into_hal`に集約する。終端への接続は`into_terminal_result`でpanic／joinの分類を維持し、それ以外を同じ変換へ委ねる。device adapterはその終端種別を保持して渡し、診断分類は既存の`WorkerFailureClassifier`へ接続する。

論理契約は`../TUNER_HAL_DESIGN_JA.md`の「0-S-1. 設計原則」、0-S-3Bの`WorkerRuntime`および`WorkerFailureClassifier`、「診断可観測性の固定」を正とする。型付き情報の伝達、ロック操作、回収ワーカーの接続手順は`CODE_CONVENTION.md`の§1・§2・§12・§13を参照する。

| 責務 | 実装所有者・対応箇所 |
|---|---|
| 能力選択とFMQ配送の共通エラー表現 | `common/src/lib.rs::{FmqFailureKind, HalError}`。能力選択側は`service_runtime/src/capability_snapshot.rs`、配送側の変換は`service_runtime/src/boot.rs::demux_runtime_error_to_hal`、公開状態への変換は`binder_adapter/src/status.rs` |
| 機器探索と探索段階の診断との接続 | `aidl_service/src/service_entry.rs`、`service_runtime/src/boot.rs::FrontendProbeOutcome::DeviceProbeFailed`、`service_runtime/src/diagnostics.rs::StartupDiagnosticRecord::DeviceProbeFailed` |
| サービス異常時状態と診断参照 | 上表の`ServiceFailureState` A状態正本へ接続する。読取り結果は`ServiceFailureSnapshot`であり、状態変更権限を持たない。 |
| DVR通知の回収ワーカーと汎用管理部との接続 | `aidl_service/src/dvr_callback_delivery.rs::start_dvr_status_notifier_reaper`から、上表の`WorkerRuntime`所有者に従属する`WorkerRuntimeSupervisor::{start_worker, notify_worker, worker_terminal_result}`へ接続。停止・待機の参照は同所有者の`WorkerContext`、終了結果の分類は上表の`WorkerFailureClassifier` |

##### 共通化対象のRust物理化追加要件

次表は、`../TUNER_HAL_DESIGN_JA.md`の論理契約と本書の実装所有者・アンカーを変更せず、A/B/C判定後に必要となる論理上の並行性・直列化契約、失効操作・一回性識別、Bの呼出し内進行状態だけを固定する。公開状態、段階、確定点、巻戻し・後片付け、失敗時の意味は`../TUNER_HAL_DESIGN_JA.md`を正とする。一回性権限の一般実装規則とA/Bの永続状態格納境界は`CODE_CONVENTION.md`を正とする。`Send` / `Sync`はA/B/C分類から導出せず、外部API・実行基盤の型制約と、実際のスレッド間移送・共有参照から判定する。

`B進行状態`の`通常制御`は通常の関数制御、型付きスナップショット、準備済み値、一回性権限、変更不能な計画、結果列挙型で手順を表現し、B自身の可変進行状態を呼出し越しに保持しないことを表す。

従属するハンドル・権限・準備済み値の自動トレイト要件は、正本所有型のトレイト有無から自動的に導出しない。値そのものを実際にスレッド間で移送する境界では、その転送型に`Send`を要求する。共有参照を複数スレッドから同時利用する境界では、その共有対象型に`Sync`を要求する。同一スレッド内で処理主体が変わるだけの場合は`Send`の根拠にしない。

AIDL/Binder等の外部API・実行基盤が、境界に現れる型へ`Send` / `Sync`を要求する場合は、その境界の型制約として満たす。この要求は内部正本の共有方式とは独立に発生し得るため、内部の正本所有型へ機械的に伝播させない。

- `CloseCleanupAuthority`を所有者消滅処理または回収処理へ値のままスレッド間移送する実装では、`CloseCleanupAuthority: Send`を正の要件とする。正本所有者内で権限を消費して別の専用実行項目へ変換してからスレッド境界を越える実装では、スレッド境界を越える実行項目に`Send`を要求し、元の`CloseCleanupAuthority`へ不要な`Send`を強制しない。
- `WorkerHandle`、停止・起床権限、回収移管権限その他の従属値も同じ規則とし、実際にスレッド境界を越える型だけ`Send`を要求する。共有参照を渡さない値へ対称性だけを理由に`Sync`を追加しない。
- 正の自動トレイト要件はフィールド構成から成立させ、要求対象となる具体型についてコンパイル時の型検査で確認する。`unsafe impl Send` / `unsafe impl Sync`は、コンパイラが自動導出できない低水準要素を直接封じ込め、その要素についてスレッド安全性と別名参照の安全性を型自身の不変条件として証明できる最小の型に限る。実行器やキューのトレイト要件を満たすためだけに追加せず、上位の正本所有型や調停型で下位型の非`Send` / 非`Sync`を打ち消すためにも使用しない。
- 設計上、具体型を非`Send`または非`Sync`に保つ必要がある場合は、安定版Rustで利用できない`negative impl`を前提にせず、フィールド構成でその性質を成立させ、コンパイル失敗検査またはリポジトリで採用する同等の静的検査で確認する。

次表は、`../TUNER_HAL_DESIGN_JA.md`が定める競合・順序関係を実装接続の観点で追跡するための表であり、公開契約を再定義しない。複数の実行主体から要求が並行到達し得る場合に必要なのは、各契約が定める順序、世代柵、一回性等の不変条件を守ることである。実行主体が複数であることだけを理由に一回性権限を追加しない。正本所有型そのものを共有参照する物理形も要求せず、単一所有の専用実行主体や命令キュー等の物理形も許容する。`Send` / `Sync`の具体型要件は、この表とは別に、外部API・実行基盤の型制約と実際のスレッド間移送・共有参照から確定する。

| 正本・手順所有者 | 並行し得る要求 | 契約上必要な性質 |
|---|---|---|
| `ObjectCloseTxn` | 公開close、所有者消滅 / Drop、終了処理 / 回収処理 | 同一オブジェクトのclose開始権限と後片付け進行を一つの正本で線形化する |
| `SourceBoundaryTxn` | `setDataSource()`、入力元解除、Filter close | 同一関係の変更を一つの正本で順序付ける |
| `StreamBoundaryTxn` | 関係変更、flush / close、パケット側境界通知 | ストリーム境界世代と型付きリセット・無効化通知の順序を一意にする |
| `FrontendLnbRelationTxn` | `setLnb()`、Frontend close、公開`ILnb.close()` | 現行構成の割当・再指定・解放をowner内で直列化する。複数の接続可能なIDを提供する構成での更新は関係・リース参照変更と旧割当lease解放を同じ確定処理で完結する契約とする |
| `LnbRegistry` | 公開LNB制御、固定給電、安全状態復帰、DiSEqC | 同一物理LNB・レールへのI/Oと永続状態変更を同じ物理競合単位で直列化する |
| `RecordDvrFilterRelationTxn` | 接続 / 切離し、Filter close、DVR close、demux後片付け | Record DVR / Filter 関係変更を一つの正本で確定する |
| `WorkerRuntime` | ドメインstart / stop、ワーカー終了通知、close、終了処理 / 回収処理 | 同一ワーカー寿命の停止・起床・終了・回収・再試行を一つの正本で順序付ける |
| `FilterProducerDrainGate` | 生成側、flush / closeの排出要求 | 受付・許可・排出・世代更新を同一gateで線形化する |
| `QueueEpochProtocol` | キューI/O、flush / close / drain | 読出し・書込み権限とキュー世代変更を同一protocolで順序付ける |
| `PlaybackConsumeTxn` | Playback消費処理とflush / close等の境界要求 | 消費処理状態の変更主体は一つとし、他経路は`QueueEpochProtocol`等の型付き境界から影響させる。消費処理状態を複数実行主体が直接変更しない |
| `AvSyncRegistry` | 設定 / 登録解除、Filter close、demux後片付け | A/V同期関係変更を一つの正本で確定する |
| `PcrClockAnchorStore` | PCR観測、ストリーム境界無効化 | 同一世代の観測と無効化の順序を一つの正本で確定する |
| `ServiceFailureState` | service-critical確定、service runtimeロック汚染検出、診断snapshot読取り | 同一の物理failure-state ownerとtyped更新・snapshot入口へ接続する。不可逆性、counter飽和、汚染時の論理semanticsは`../TUNER_HAL_DESIGN_JA.md`を正とする |
| `PacketPipeline` | パケット処理、ストリーム境界変更 | パケット状態の変更主体は一つとし、型付き世代柵・指示で境界競合を解消する |

この表は `Send` / `Sync` を要求する表ではない。具体型のトレイト要件は、AIDL/Binder等の外部API・実行基盤が要求する型制約と、選択したRust物理形で実際に生じるスレッド間移送・共有参照の双方から別途決める。

| # | 対象 | 分類 | 並行性・直列化契約 | 失効操作・一回性識別 | B進行状態 |
|---:|---|:---:|---|---|---|
| 1 | `ObjectCloseTxn` | A | public close / owner loss / Drop / shutdown / reaperによる同一object変更をowner内で直列化する | lifecycle generation + 一回性 `CloseCleanupAuthority` | — |
| 2 | `SourceBoundaryTxn` | A | set / unlink / closeによるrelation変更をowner内で直列化する | relation generation + prepared relation mutation | — |
| 3 | `DemuxFrontendSourceTxn` | B | B共有lockを持たず、relation ownerと`StreamBoundaryTxn`の正規同期入口を使う。PX4 START中の局所guardはrelation ownerの実装同期metadataとしてのみ使用する | 各Aが発行するprepared mutationを消費し、独自generationを発行しない | 通常制御 |
| 4 | `StreamBoundaryTxn` | A | boundary prepare / commitとsteady-state ownerへのdispatchをowner内で整合させる | `stream_boundary_generation` + 一回性 `PreparedStreamBoundary` | — |
| 5 | `CallbackRegistrationUseCase` | B | B共有lockを持たず、callback store / runtime registry / domain ownerのprepared入口を使う | prepared artifact / registry mutation / domain mutationを一回だけ消費し、独自generationを発行しない | 通常制御 |
| 6 | `FrontendLnbRelationTxn` | A | `setLnb()` / closeによるassignment mutationをowner内で直列化する | object generationと既存割当ownerの同一ロック内の確定 | — |
| 7 | `LnbControlTxn` | B | B共有ロックを持たず、`LnbRegistry`の準備済み変更入口と物理I/O権限を使う | 準備済み制御変更・backend適用結果を一回だけ消費し、独自の世代または失敗状態を発行しない | 通常制御 |
| 8 | `DescramblerPidTxn` | B | B共有lockを持たず、pool / PID ledger / backend ownerの正規入口を使う | prepared PID claim / compensation authorityを一回だけ消費し、独自generationを発行しない | 通常制御 |
| 9 | `DescramblerKeyTxn` | B | B共有lockを持たず、key table / session / backend ownerの正規入口を使う | prepared key ref / session mutationを一回だけ消費し、独自generationを発行しない | 通常制御 |
| 10 | `DescramblerSessionCleanupTxn` | B | 同一session cleanupの直列化はsession / close / invalidation側のpersistent ownerへ置き、B共有lockを追加しない | trigger generation / cleanup authorityを入力として消費し、retryable pendingはpersistent ownerへ返す | 通常制御 |
| 11 | `RecordDvrFilterRelationTxn` | A | attach / detach / close / demux cleanupによるrelation変更をowner内で直列化する | object generation + prepared relation / route mutation | — |
| 12 | `WorkerRuntime` | A | handle slot / stop / wake / join / reaper stateをowner内で同期し、外側に第二のlifecycle lockを作らない | owner generation + signal generation + 一回性の停止・起床権限 + 回収移管権限 | — |
| 13 | `WorkerFailureClassifier` | C | なし | なし | — |
| 14 | `PostCommitCallbackFailureTxn` | B | B共有lockを持たず、診断・cleanupのpersistent ownerへtyped結果を渡す | callback delivery result / owner generationを入力にし、独自generationを発行しない | 通常制御 |
| 15 | `FilterProducerDrainGate` | A | producerとdrain / closeの競合をgate自身の同期境界で解決する | delivery / parser generation + 一回性 `FilterProducerPermit` | — |
| 16 | `QueueEpochProtocol` | A | queue I/Oとdrain / flush / closeの競合をprotocol自身の同期境界で解決する | queue epoch + 一回性の読出し・書込み取引権限 | — |
| 17 | `QueueCleanupUseCase` | B | B共有lockを持たず、`FilterProducerDrainGate` / `QueueEpochProtocol`のtyped入口を順に使用する | 各protocolのauthorityを消費し、独自epochを発行しない | 通常制御 |
| 18 | `PlaybackConsumeTxn` | A | playback workerを単一mutation ownerとし、同じconsume stateを複数threadから直接変更しない。共有のためだけの外側mutexを標準形にしない | `QueueEpochProtocol`が発行するtyped epoch / consume authorityを使用し、第二のqueue generationを持たない | — |
| 19 | `AvSyncRegistry` | A | configure / unregister / close / demux cleanupをowner内で直列化する | object / relation generationをtyped keyに含め、同義のgeneration namespaceを追加しない | — |
| 20 | `PcrClockAnchorStore` | A | packet観測とboundary invalidationをowner内で整合させ、複数fieldの不変条件に必要な最小同期を持つ | anchorをstream boundary generationへ従属させ、stale anchorを確定しない | — |
| 21 | `ObjectMethodUseCase` | B | B共有lockを持たず、object / relation / resource ownerのsnapshotとtyped入口を使う | 一回性実行権限をconsume-by-valueで消費する | 通常制御 |
| 22 | `RootOpenTxn` | B | B共有lockを持たず、resource / runtime registry / Binder artifact ownerのprepared入口を使う | prepared reservation / registrationを一回だけcommitまたはabortする | 通常制御 |
| 23 | `ChildOpenTxn` | B | B共有lockを持たず、parent / resource / runtime / Binder ownerのprepared入口を使う | parent generation + prepared reservation / registrationを一回だけ消費する | 通常制御 |
| 24 | `FrontendTuneScanTxn` | B | B共有進行状態を持たず、AIDL外形検証済みtyped requestをservice_runtime canonical preflightで検証してから、フロントエンド実行時状態、`WorkerRuntime`、各`StreamBoundaryTxn`の正規同期入口を調停する | 正規化済み要求とscan type / フロントエンド操作世代 / 準備済み境界を既存所有者から取得し、第二の走査世代を発行しない | 有限正規入口集合から毎回呼出し内で再入場し、入口終了時にB自身の可変進行状態を残さない |
| 25 | `FrontendWorkerTerminationUseCase` | B | B共有lockを持たず、`WorkerRuntime`とfrontend固有ownerのtyped入口を使う | `WorkerRuntime`のowner generation / terminal resultを使用し、独自worker generationを発行しない | 通常制御 |
| 26 | `PacketPipeline` | A | demuxごとの単一packet mutation ownerを基本とし、boundaryとの競合はtyped generation fence / commandで同期する。packetごとの外側mutexを標準形にしない | typed `TsInputOrigin`のgenerationとstream boundary generationを使用し、第二の同義generation namespaceを持たない | — |
| 27 | `WatermarkClassifier` | C | なし | なし | — |
| 28 | `LnbRegistry` | A | 同一物理LNB・共有レールに対する永続状態変更と物理I/O権限をowner内で直列化する | LNB state generation + prepared control mutation + 物理I/O authority | — |
| 29 | `ServiceFailureState` | A | `mark_service_critical` / `mark_shared_service_critical` / `lock_shared`のロック汚染検出とdiagnostic snapshot読取りを同一failure stateへ接続する | service failure stateとruntime lock poison counterを同じownerに保持し、独自generationを追加しない。不可逆性・飽和・再初期化時の意味は`../TUNER_HAL_DESIGN_JA.md`を正とする | — |

A=14、B=13、C=2であり、`WorkerHandle`を第二のAまたは第二の論理契約として数えない。

##### 所有者間排他制御の取得規則（有向非巡回図）

分類Aまたはそれに準ずる永続状態所有者間では、入れ子取得を通常の接続手段にしない。検証、状態の写し、準備済み値・一回実行権限の取得は原則として一つの所有者の排他区間内で完結させ、排他区間を抜けてから次の所有者へ進む。機器入出力、Binder呼出し、コールバック配送、FMQ待機、ワーカー終了待ちその他の失敗し得る外部処理の間は、所有者間の排他制御を保持しない。

ただし、`../TUNER_HAL_DESIGN_JA.md`の正規契約が複数所有者にまたがる**複合確定または一括確定**を要求し、片側だけの確定を禁止しており、一つの所有者と準備済み値だけではその不可分性を満たせない場合に限り、**最終確定区間だけ**複数所有者の排他制御を同時取得してよい。この例外は分類Bへ共有永続状態または専用の共有ロックを追加する根拠にはならず、Bは既存の正本所有者が持つ排他制御を呼出し単位で調停するだけとする。

最終確定区間に入る前に、失敗し得る検証、資源確保、準備、機器入出力、Binder処理、コールバック処理、待機を完了させる。最終確定区間では、あらかじめ有限に定めた順序で必要な所有者の排他制御だけを取得し、世代・準備済み値・一回実行権限を再検証した後、**失敗不能なメモリ上の状態変更だけ**を一括して確定する。再検証に失敗した場合は状態を変更せずに全排他制御を解放し、準備済み値の取消しは排他区間外の正規入口で行う。確定後は取得と逆順に排他制御を解放する。

複合確定の最終確定区間でも、各正本所有者の状態所有境界は維持する。調停手順は各所有者が提供する型付きの正規確定機構を通じてのみ準備済み変更を確定し、他所有者のprivate state、raw mutable registry、任意の変更closureを直接取得・変更しない。複数所有者の排他制御を同時保持するための具体的なRust物理形は固定せず、所有者境界、後述のDAG取得順序、正規契約の片側確定禁止を同時に満たす実装を選ぶ。

所有者間の同時取得を使う実装では、対象となる所有者集合と取得辺を当該正規契約の実装接続規則として実装前に明示する。`tuner_hal2`全体で許可する取得辺の和集合は有向非巡回図でなければならず、object ID、要求値、実行時分岐等によって同じ所有者対の取得方向を反転させない。新しい取得辺を追加すると閉路になる場合は、逆向き取得を例外追加せず、準備済み値・一回実行権限で分離するか、必要な状態を一つの正本所有者へ集約して責務境界を再設計する。

```mermaid
flowchart LR
    A1[所有者1で検証・prepare] --> U1[所有者1を解放]
    U1 --> A2[所有者2で検証・prepare]
    A2 --> U2[所有者2を解放]
    U2 --> X[失敗し得る外部処理を完了]
    X --> L1[複合確定が必要な場合だけ\nDAG順序で所有者1を取得]
    L1 --> L2[所有者2を取得]
    L2 --> V[世代・権限を再検証]
    V --> C[失敗不能なメモリ変更を一括確定]
    C --> R[逆順に解放]
```

- `TunerServiceRuntime`等の上位登録簿・オブジェクト表の排他制御も通常処理では分類Aの正本所有者を呼ぶ前に解放する。正規契約の複合確定で上位所有者自身が最終確定集合に明示された場合だけ、上記DAG順序に従う最終確定区間へ含めてよい。
- `StreamBoundaryTxn`から定常時状態所有者へ初期化・無効化を振り分ける通常処理では、`StreamBoundaryTxn`自身の内部排他制御を保持したまま対象所有者へ入らない。準備済み世代・権限を境界として渡し、各所有者の結果を再集約する。正規契約がrelationとstream boundary等の片側確定を禁止する場合だけ、最終確定区間に必要な所有者集合を明示して上記例外を適用できる。
- `DemuxFrontendSourceTxn`、`CallbackRegistrationUseCase`、`RootOpenTxn`、`ChildOpenTxn`、`FrontendTuneScanTxn`等の分類Bは、準備・外部処理の間に所有者をまたぐ排他制御を保持しない。正規契約が要求する複合確定の不可分性を単一所有者だけで満たせない場合に限り、B自身の共有ロックを追加せず、既存所有者の最終確定集合をDAG順序で一時的に取得する。
- `FrontendLnbRelationTxn`等、分類A自身の正規契約が別の資源所有者との一括確定を要求する場合も同じ規則を適用し、外部I/Oまたは失敗し得る処理を複数排他制御の保持中に実行しない。
- `Descrambler*Txn`、`QueueCleanupUseCase`、`FrontendWorkerTerminationUseCase`等、正規契約が補償・個別結果集約・再試行で整合性を定めており片側確定禁止の複合確定を要求しない手順には、この例外を広げない。

##### `FrontendTuneScanTxn` の有限正規入口集合

`FrontendTuneScanTxn`は呼出しを越えて存続する手順実体を保持せず、次の有限入口集合だけを正規の再入場面とする。各入口は呼出しごとの分類B実行として完結し、非同期操作の継続状態、世代、ワーカー寿命、コールバック配送予約は対応する正本所有者へ残す。ここで「フロントエンド操作所有者」は`../TUNER_HAL_DESIGN_JA.md`の0-S-2でフロントエンド機器状態の正本とされた`FrontendRuntime`を指し、選局・走査の現行操作状態、正規化済み要求とscan type、操作世代、継続状態を同正本所有者の非公開状態として保持する。「コールバック所有者」は、現行操作に従属する配送予約・世代遮断については`FrontendRuntime`、コールバック登録記録については`RuntimeCallbackRegistry`を指し、`FrontendTuneScanTxn`自身または第三の永続状態所有者を追加しない。「後片付け所有者」は、汎用ワーカー寿命について`WorkerRuntime`、公開`close()`の未完後片付け義務が存在する場合について`ObjectCloseTxn`を指す。

| 入口 | 呼出元 | 入力 | 分類Bが行うこと | 永続化先 |
|---|---|---|---|---|
| `begin_tune` | `IFrontend.tune()`のオブジェクトメソッド境界 | AIDL外形検証済みのtyped `FrontendSettingsRequest`、フロントエンド世代 | service_runtimeのcanonical preflight入口へ接続し、型付き準備結果を`WorkerRuntime`・下位機器処理・`StreamBoundaryTxn`へ振り分ける | `FrontendRuntime`の現行操作状態、`WorkerRuntime`、各`StreamBoundaryTxn` |
| `begin_scan` | `IFrontend.scan()`のオブジェクトメソッド境界 | AIDL外形検証済みのtyped `FrontendSettingsRequest`、scan mode、フロントエンド世代 | service_runtimeのcanonical preflight入口へ接続し、型付き準備結果をワーカー・下位機器処理・境界処理・コールバック配送予約へ振り分ける | `FrontendRuntime`の現行操作・コールバック配送状態、`WorkerRuntime` |
| `stop_tune` | `IFrontend.stopTune()`のオブジェクトメソッド境界 | 現在のフロントエンド世代 | 対象選局世代を遮断し、ワーカー・下位機器処理の停止と必要な境界処理結果を集約する | `FrontendRuntime`の現行操作状態、`WorkerRuntime`、各`StreamBoundaryTxn` |
| `stop_scan` | `IFrontend.stopScan()`のオブジェクトメソッド境界 | 現在のフロントエンド世代 | 対象走査世代を遮断し、ワーカー・下位機器処理の停止と必要な境界処理結果を集約する | `FrontendRuntime`の現行操作状態、`WorkerRuntime`、各`StreamBoundaryTxn` |
| `accept_operation_event` | ワーカー・下位機器処理の完了通知橋渡し | 操作世代 + 型付きフロントエンド事象・結果 | 世代を再検証し、失効事象を拒否し、現世代に対するコールバック配送予約とドメイン完了処理を調停する | `FrontendRuntime`の現行操作・コールバック配送状態 |
| `accept_worker_terminal_from_worker` | `WorkerRuntime`の完了通知橋渡し | 実worker本体終了後に型付き終了結果を内包する `FrontendWorkerTerminal` | 現行slotの発行元と操作世代との対応を再検証し、フロントエンド固有の終了結果を`FrontendWorkerTerminationUseCase`と失敗分類へ接続する | `FrontendRuntime`の現行操作状態、`WorkerRuntime`、公開`close()`の未完義務がある場合の`ObjectCloseTxn` |

- `begin_*` / `stop_*`はAIDL境界だけから、`accept_*`はワーカー・下位機器処理の完了通知橋渡しだけから呼ぶ。AIDL境界はAIDL union/tag、reserved enum、負値、型変換その他の外形検証だけを完了し、known-but-unsupportedなproduct-profile、backend availability、ISDB-S selectorのbackend別表現可否、blind scan可否を判定しない。コールバック配送境界自身は`FrontendTuneScanTxn`へ再入場せず、予約済みの型付きコールバックを配送し、配送失敗は`PostCommitCallbackFailureTxn`へ接続する。
- `begin_*`の公開status precedence、失敗時の状態・副作用、LNB・backend・worker・generationへの反映条件は`../TUNER_HAL_DESIGN_JA.md`の各frontend設定表、公開APIの名前付き契約、失敗影響範囲だけを正本とする。本節はcanonical preflightの実装ownerと接続先だけを定義する。device mapperの防御的な内部検証を公開status写像のownerにしない。
- 各入口は正本所有者の状態snapshot・世代・一回実行権限をtyped境界として使用し、`accept_operation_event` / `accept_worker_terminal_from_worker`はservice_runtime内に限定し、current-operation再検証入口へ接続する。stale事象・終了結果の扱いは`../TUNER_HAL_DESIGN_JA.md`のcanonical `frontend tune/scan`を正とし、本書では再定義しない。
- `FrontendTuneScanTxn`用の`Arc<Mutex<...>>`、共有可変段階状態、独自再試行キュー、独自走査世代を設けない。複数呼出しにまたがる情報が必要なら上表の永続化先へ置く。
- 上記6入口を複数のRust関数へ分割してよいが、正規名称標識から同じ入口役割へ追跡可能にし、実装都合だけで第7の入口役割を追加しない。新たな外部非同期入力種別が必要になった場合は、この有限集合と正本所有者境界を設計更新してから入口を追加する。

##### 実装依存とcomposition接続規則

論理契約の状態、phase、commit / rollback、failure semanticsは`../TUNER_HAL_DESIGN_JA.md`の同名契約を正とし、本節は`tuner_hal2`内でowner同士をどのtyped入口で接続するかだけを定義する。

- Filter source use-caseは`SourceBoundaryTxn`、Demux frontend source use-caseは`DemuxFrontendSourceTxn`へ接続し、stream boundaryが必要な場合は`service_runtime/src/boot/packet_ops.rs`の`StreamBoundaryTxn` typed入口へ接続する。
- callback AIDL façadeは`aidl_service/src/callback_store.rs`とservice_runtime側`CallbackRegistrationUseCase`を接続し、runtime/domain側へ直接書き込まない。FrontendのBinder登録世代は生成物所有者のchecked prepared tokenから型付き識別子へ確定し、別counterを持たない。配送権限・死亡通知はこの識別子を持ち、`CallbackStore`の現在slotと照合する。死亡時のruntime登録簿解除は`begin_frontend_callback_death_use_case`と既存owner cleanup完了入口へ接続する。Strong/recipientの退役batchは同じ生成物所有者に保持し、service contextがlock外の解除結果を返す。`RuntimeCallbackRegistry`とcallback artifactの保管主体は別責務のまま維持する。同時取得するlock順はruntime→callback store→登録ごとのdeath gateに固定し、配送snapshot取得・死亡処理・登録確定で共有する。death recipientは同じgateで死亡を確定してからgateを解放し、runtime/storeへ再入する。登録側は同じgateを複合確定まで保持する。死亡と登録確定の勝敗、preparedの取消し、unlink結果の意味、退役batch解放失敗時の結果は`../TUNER_HAL_DESIGN_JA.md`の`IFrontend.setCallback()`登録契約と`CallbackRegistrationUseCase`を正とし、本書では再定義しない。
- descramblerのPID変更は`DescramblerPidTxn`、token参照の結合・解除は`DescramblerKeyTxn`へ接続する。descrambler closeは`ObjectCloseTxn`から、demux invalidationはdemux invalidation ownerから`DescramblerSessionCleanupTxn`のtyped入口へ接続し、3手順を一つの別名所有者へ統合しない。
- Record DVR/Filter lifecycle use-caseは`RecordDvrFilterRelationTxn`のtyped入口へ接続する。
- Frontend LNB assignment use-caseは`FrontendLnbRelationTxn`へ接続し、LNB resource ownerのlease台帳内部を直接変更しない。
- Filter/DVR `flush()` use-caseは`QueueCleanupUseCase`へ接続し、同ownerからFilter側`FilterProducerDrainGate`またはDVR側`QueueEpochProtocol`のtyped入口を使用する。
- Filter / Record DVR / Playback DVRのwatermark評価は単一`WatermarkClassifier`へ接続する。各domain ownerは評価開始時に`../TUNER_HAL_DESIGN_JA.md`の正本契約とcommit済みsettingsから変更不能`WatermarkPolicy`を構成してclassifier constructorへ渡し、同一評価のqueue snapshotだけを分類入口へ渡す。`WatermarkDecision`の公開statusへの射影も同書の正本契約に従い、classifierに比較条件の第二正本、直前status、statusMask、callback配送、DATA_READY/OVERFLOW、queue stateを持たせない。
- filter lifecycle use-caseは`AvSyncRegistry`、stream boundary側は`PcrClockAnchorStore`のtyped invalidation入口へ接続し、各store内部へ直接アクセスしない。
- post-commit callback failureを受けたdomain completion use-caseは、`WorkerFailureClassifier`で分類済みのtyped callback failureだけを`PostCommitCallbackFailureTxn`へ渡す。Filterは`FilterCallbackFailureReport`の分類済み票を一つの確定入口へ渡し、確定結果の`HalError`を返す。callbackを伴わない正常completionまたは別種failureは同Txnへ接続しない。
- domain worker ownerは`WorkerRuntime`のtyped入口と`WorkerFailureClassifier`を使用し、必要な場合に`WorkerRuntime`が発行・管理する従属`WorkerHandle`を使用する。`WorkerHandle`をgeneric lifecycle ownerとして扱わず、generic runtime/classifierを再実装しない。フロントエンド固有の終了手順は`FrontendWorkerTerminationUseCase`へ接続し、同手順が汎用寿命管理機構を所有しない。
- top-level cleanup / rollback use-caseは`CleanupExecutionReport` / `SharedCleanupDiagnostics`と共通failure-composition helperへ接続し、API別・worker別helperを設けない。

### ルートobject

`openFrontendById()`、`openDemux()`、`openDemuxById()`、`openDescrambler()`、`openLnbById()`、`openLnbByName()`は`RootOpenTxn`の正規入口へ接続する。Frontend・Demux・DescramblerのAIDL入口は`open_root_object`とし、登録識別情報と公開IDの検証から確定まで同じ状態ロック内で行い、公開handle値とBinderラッパーはロック外で構築する。公開ID検証、object/out IDの公開確定点、失敗時rollback、`openDescrambler()`の未結合生成は`../TUNER_HAL_DESIGN_JA.md`の各公開APIの名前付き契約、「公開transactionのphase・確定点・失敗処理契約」の`root open`、`IDescrambler demux結合契約`を正とし、本書では再定義しない。

`getFrontendIds()`、`getFrontendInfo()`、`getLnbIds()`、`getDemuxIds()`、`getDemuxInfo()`、`getDemuxCaps()`、`getMaxNumberOfFrontends()`、`isLnaSupported()`はservice_runtimeのcapability/query ownerへ接続する。snapshot、使用上限、probe可否その他の公開query semanticsは`../TUNER_HAL_DESIGN_JA.md`を正とする。

### 子objectと関連付け

Filter、DVR、TimeFilterなどの子object生成は`ChildOpenTxn`の正規入口へ接続する。親demuxの検証順序、登録確定点、rollback、TimeFilter非対応時の公開結果は`../TUNER_HAL_DESIGN_JA.md`の各公開APIの名前付き契約と「公開transactionのphase・確定点・失敗処理契約」の`child open`を正とする。Descramblerのroot未結合生成と`setDemuxSource()`の一回性・原子的結合は同書`IDescrambler demux結合契約`を正とし、本書では再定義しない。

`IFilter.setDataSource()`は`SourceBoundaryTxn`、`IDemux.setFrontendDataSource()`は`DemuxFrontendSourceTxn`、Record DVR接続は`RecordDvrFilterRelationTxn`、descrambler PID登録は`DescramblerPidTxn`を通す。`IFrontend.setLnb()`は`FrontendLnbRelationTxn`を通し、同ownerからLNB resource ownerの割当確定入口へ接続する。CI CAM系は`../TUNER_HAL_DESIGN_JA.md`の非対応契約へ接続し、backend relationを生成しない。relationのvalidation、generation、commit/rollback semanticsは同書を正とする。

Filterの再設定では`FilterRuntime::prepare_start_id_after_reconfigure`の検証済み予約候補を保持し、同一設定の検証または設定変更の成功後に同じ排他的借用内で消費する。新たなID採番や失敗分岐を確定時に再実装しない。下流の有無はRawの既存source relationだけを参照し、非Rawの下流探索を行わない。

DVR configureは`service_runtime/src/boot/child_open_context.rs::transact_configure_dvr_runtime_request_inner`の設定値検証から単一の`DvrRuntimeConfigureRequest`を`demux/src/runtime/configure_txn.rs::configure_dvr_runtime`へ渡し、対象DVRのqueue epochと次世代の確認後に設定値・世代を同じ排他的借用中に一括確定する。他のFilter／DVRの復元位置や全Demux復元票を取得しない。世代枯渇で実際に行う隔離結果は設定診断に記録する。全Demuxの復元票・保管表は持たない。各操作の実際の局所的な巻き戻しを維持する。公開設定契約は`../TUNER_HAL_DESIGN_JA.md`のIDvrを正とする。

### 入力処理

TS入力originとgeneration名前空間は`../TUNER_HAL_DESIGN_JA.md`の`TsInputOrigin`／soft demux入力元契約を正とする。本書では、各パケットを型付き`TsInputOrigin`とともに`PacketPipeline`の正規入口へ入力し、`PacketPipeline`がパケット検証と入力元別の定常時continuityの正本を所有し、各Filter等の正規所有者へ配送接続する責務境界を定義する。section/PES assembler等の状態所有権とPSI/SI意味解析は`PacketPipeline`へ吸収しない。通常パケット処理の第二の正規状態所有者または正規手順所有者を設けない。
未完TS断片の補完はLive入力とPlaybackConsumeTxnで行い、検証済みpacketを受けるPacketPipelineには別の断片バッファを保持しない。

Filter/SharedFilterのqueue確定は`FilterProducerDrainGate`、DVR queue I/Oは`QueueEpochProtocol`、配送済みAV領域のallocation/leaseはAV resource ownerへ接続する。write authorityのgeneration、失効条件、配送済みAV資源の寿命は`../TUNER_HAL_DESIGN_JA.md`の同名契約・資源寿命表を正とし、本書では再定義しない。

AV領域の実装ownerは`demux/src/av/shared_backing.rs::AvSharedBacking`とし、イベント専用FDの確保・配送前破棄・返却を同ownerへ集約する。`service_runtime::RuntimeRegistry`はサービス共通のdata ID発行器を渡し、AV専用の容量台帳を所有しない。`aidl_service::tuner_service::filter_methods::project_shared_av_handle`は未初期化共有handleをAIDLへ投影し、イベントFDは既存の`filter_callback_delivery`で配送する。

Filter FMQ ownership / payload data-planeの公開意味は`../TUNER_HAL_DESIGN_JA.md`の同名分離契約だけを正本とする。実装上は`demux/src/config.rs::FilterOpenType::has_filter_fmq()`をFilter FMQ resourceのopen時所有・descriptor export・FMQ byte台帳の判定アンカー、`FilterOpenType::uses_filter_fmq_for_payload()`を通常Filter payload commit / EventFlag / Filter status対象の判定アンカーとして対応付ける。Record payload routeは`RecordDvrFilterRelationTxn`とRecord DVR queue ownerへ接続する。各predicateの種別別真偽と公開semanticsは正本契約から導出し、本書では再定義しない。

TS AUDIOのPTS-sparse event associationは`demux/src/av/audio_timestamp.rs::AudioTimestampAssociation`を`demux/src/runtime/filter.rs::FilterRuntime`の従属状態とし、同型の`extract()` / `reset()` / `reset_if_origin()`を既存AV配送・filter lifecycle・stream boundaryの入口からだけ使用する。結果は`AudioMediaFrame`または`AudioTimestampAssociationFailure`として既存AV allocation ownerへ渡す。独立したstate owner、packet pipeline、clock、queue、workerは追加しない。anchor、数値上限、codec構文、reset、fallback、AIDL `MediaEvent`のpresence/value、成功配送条件は`../TUNER_HAL_DESIGN_JA.md`の「clear non-passthrough MediaEvent presentation timestamp 契約」だけを正本とし、本書では再定義しない。

Filter lifecycleと`startId`のcaller-visibleな保持・破棄境界、presence/value、配送順は`../TUNER_HAL_DESIGN_JA.md`のFilter lifecycle契約だけを正本とする。実装上は既存`FilterRuntime`をlifecycle依存状態と未配送`startId` artifactのownerとし、`QueueCleanupUseCase` / `StreamBoundaryTxn`その他の既存typed境界からだけ更新する。callback受理の排他・投影済み通知のFIFO順序票・配送世代のfenceは既存`FilterProducerDrainGate`を用い、待機・Binder呼出しでservice lockを保持しない。別owner、queue、worker、時計を追加せず、本書では公開`stop()` / `start()` / `flush()` / reconfigureの結果を再規定しない。 Playback消費と遅延配送pollは取得済み通知を共通の `FilterCallbackBatch` で返し、失敗時は `FilterCallbackBatchFailure` で返す。保留移管は `FilterCallbackDeferOutcome` で移管済みと未消費票を区別する。これら所有権を渡す戻り値の未使用は `CODE_CONVENTION.md` §5 の規則で検出する。

物理frontendの`exclusiveGroupId`に関するcaller-visible capability policyは`../TUNER_HAL_DESIGN_JA.md`だけを正本とする。`tuner_hal2`ではdevice probeで得た物理identityを`aidl_service/src/service_entry.rs`のcapability構築経路へ渡し、`service_runtime/src/registry.rs::RuntimeRegistry::register_probe_candidate()`で値・同一nodeの対照・PX4 groupの一意性を登録前に検証してから、`FrontendCapabilitySnapshot`へ格納してAIDL応答へ投影する実装接続だけを所有する。group値、公開条件、共有条件を本書で再定義しない。

公開frontend IDのcaller-visible範囲・opaque性・TRM handle往復条件は`../TUNER_HAL_DESIGN_JA.md`だけを正本とする。`tuner_hal2`では`aidl_service/src/service_entry.rs::FrontendIdAllocator`が起動時probeの決定論的順序へ単一のID空間から割り当て、`service_runtime`は割当済みIDをopaqueな`FrontendRuntimeId`として保持する。公開値域は正本から導出し、backend種別、device family、unit、DVB tupleをfrontend IDから復元する実装を置かない。

公開LNB IDの範囲・opaque性・TRM handle往復条件も`../TUNER_HAL_DESIGN_JA.md`だけを正本とする。`service_runtime/src/registry.rs::RuntimeRegistry::register_probe_candidate()`が起動時候補の整合性と重複を検証してから、登録簿自身のLNB最大IDの次の値（空なら0）を上限付きで公開LNB endpointへ割り当て、`LnbRegistryEntry.owner_frontend_id`がfrontendとの対応を保持する。公開値域は正本から導出し、LNB IDをfrontend IDから算術導出する実装を置かない。公開用registryの再構成は`RuntimeRegistry::selected_probe_registry()`が検証済みの登録簿から選抜分を移し、同一nodeのレール対応と採番済みIDを呼出し元による個別登録で変更しない。

px4_drv character deviceのdelivery-system公開条件も`../TUNER_HAL_DESIGN_JA.md`だけを正本とする。`aidl_service/src/service_entry.rs::px4_frontend_systems`がdevice familyとminor番号を対象driverの`system_cap`契約へ写像し、probeは返されたsystemだけを`FrontendProbeOutcome::Available`へ変換する。既存nodeごとにISDB-T/ISDB-Sの両variantを無条件生成する実装を置かない。

ISDB-S symbol-rateの公開capability値と入力受付条件は`../TUNER_HAL_DESIGN_JA.md`だけを正本とする。`tuner_hal2`では`FrontendCapabilitySnapshot`へのcapability格納と、`device/src/dvb/tune_mapping.rs`で検証済みtyped requestをLinux DVB `DTV_SYMBOL_RATE` propertyへ写像する物理接続だけを所有する。公開値、sentinelの意味、成功・失敗条件を本書で再定義しない。

## 実装構造索引

次表は規範実装アンカーを探すための補助索引であり、transaction正本または公開契約を置き換えない。

| 論理責務 | 主な構造位置 |
|---|---|
| AIDL境界 | `aidl_service/`、`binder_adapter/` |
| サービス調停 | `service_runtime/` |
| typed request | `domain_request/` |
| frontend/LNB backend | `device/`、`lnb/` |
| demuxとpacket処理 | `demux/` |
| descrambler | `descrambler/` |
| FMQ | `fmq/`、`fmq_shim/` |
| 資源台帳 | `resource_ledger/` |
| 共通の値型 | `common/` |
| Android公開設定 | `manifest/`、`init/`、`sepolicy/`、`config/` |

完了判定・未達理由・実装適用状況は`../タスク完了判定の実施方法.md`に従う判定側を正とし、本書へ重複記載しない。

## 構造上の禁止事項

- AIDL methodごとにclose、queue、rollback、quarantineの状態機械を複製しない。
- `../TUNER_HAL_DESIGN_JA.md`の共通部品適用表が所有者を指定した処理について、API別use-case、worker、helperが同じ状態変更、cleanup、失敗分類を個別再実装しない。
- `ObjectCloseTxn`と並ぶ別のcleanup authorityを置かない。
- Demux frontend relationをFilter用`SourceBoundaryTxn`へ吸収しない。
- relation transactionと`StreamBoundaryTxn`を別々の公開commitにしない。
- 通常パケット処理について、`PacketPipeline`と並ぶ第二の正規状態所有者または正規手順所有者を設けない。
- Filter/DVR `flush()`のcleanup orchestrationと失敗集約をAPI別に複製せず、`QueueCleanupUseCase`のtyped入口を使用する。
- Filter / Record DVR / Playback DVRの閾値比較をAPI別classifierへ分裂させず、`WatermarkClassifier`のtyped入口を使用する。`WatermarkClassifier`へ公開API種別tag、AIDL status、直前status、statusMask、callback状態、queue stateを持ち込まない。
- `WorkerRuntime`と並ぶ別のgeneric lifecycle ownerを置かず、`WorkerHandle`を第二のgeneric lifecycle ownerまたは第二のcanonical state ownerとして扱わない。
- worker owner/APIがstop/wake/join/EventFlag/Reaper/backend-control/callback等の同型失敗分類を個別実装せず、`WorkerFailureClassifier`のtyped結果を使用する。
- LNB Binder callback実体をLNB domain/AIDL objectに直接保持しない。
- DVR側とFilter側がRecord relationを別々にcommitしない。
- A/V sync relation / reverse indexまたはPCR anchorを複数ownerが直接変更しない。
- `tuner_hal`で定義した公開戻り値を`service_runtime`またはbackendで別の値へ読み替えない。
- AIDL objectまたはcallback実体をdemux、device、resource ledgerへ渡さない。
- 静的inventory／capability queryからcleanup、worker操作、backend I/Oを開始しない。動的frontend status queryのread model、`FrontendStatusSnapshot`の更新・無効化、bounded synchronous readへ変更できる条件は`../TUNER_HAL_DESIGN_JA.md`を正とし、本書ではowner/entry mapping以外を再定義しない。
- file名またはtype名をAOSP公開契約、ARIB根拠、公開状態遷移の値そのものとして扱わない。
- `共通transaction / use-caseの規範実装アンカー`以外の物理配置表を状態遷移の正本として扱わない。
- 規範実装アンカーのrename、split、merge時に旧アンカーを残したまま新アンカーを追加し、複数のtransaction正本を作らない。

PX4 tune workerの本体終了後は、初回ロック確定前の取消しを含む正常な早期終了でも`service_runtime/src/frontend_worker_txn.rs::finish_live_pump_after_worker_body`から`stop_stream_then_join_live_pump`へ接続する。異常終了も同じ入口で回収する。STOP失敗後の未回収session/pumpは`FrontendWorkerContext::quarantine_failed_live_pump`から既存`FrontendWorkerSlot`従属のone-shot cellへ移し、終端結果回収後も既存`FrontendWorkerRegistry`の`WorkerRuntimeCleanup`へ保持する。`FrontendWorkerCleanup::finish`はこの保管値を失敗結果だけの値へ置換しない。新しいworker、registry、retry queueは設けない。隔離の公開契約は`../TUNER_HAL_DESIGN_JA.md`のWorkerRuntime契約を正とする。

**worker終端の結果と診断（一回性：実終端結果の発行・回収）**

Frontendの処理結果とは独立した物理後片付け結果を既存の`ThreadResultOwner`から`FrontendWorkerCompletion`と`FrontendWorkerStopOutcome::Completed`へ渡す。live pumpの正常なthread終了時の処理エラーは物理join失敗と区別し、backend stop/closeとjoinの結果が確認できた場合だけ後片付け成功とする。操作失敗は従来の終端通知で診断・状態に反映する。完了済みworkerを置換準備で回収する場合も同じ終端受理手順を使う。製品で回収した終端結果は既存の停止回収票を介してのみ受理し、開始エラーや停止要求完了の擬似結果へ変換しない。終端診断の一回性は内部完了結果の発行・回収経路の排他で保つ。診断受理の別状態・証跡・ロックは保持せず、未回収の物理資源と型付き結果は既存保管先に保持する。サービスのRegistry構築時に既存の診断先を固定し、実worker本体および終端受付を含む終了処理の確定時、またはjoin・回収票実行が失敗した時に発行元が実終端分類を診断へ接続する。回収権限の失効・実行中・隔離済み・完了済みによる発行／消費時の拒否（Superseded／Executing／Quarantined／Completed）はworker終端ではないため操作終端診断・状態受理に渡さず、発行時の取消理由を保持した型付き停止要求失敗として返す。終端受付がpanicした場合は回収側のJoin分類だけを記録する。外部へ渡す終端・回収結果には診断受理の入口を設けず、固定給電解放の診断は操作障害と区別する。旧世代の終端も回収票の公開を待たず実結果確定時に記録する。受理済みの操作終端を診断へ重複記録せず、旧世代の操作失敗を現行状態に再適用しない。未確定・失敗の後片付けは既存の回収義務を保持する。prepareのsink・thread生成失敗はpump未生成の操作失敗とし、生成後の取消しjoin未確定と区別する。世代fence後の終端受理では物理回収の成否にかかわらず操作障害を既存の型付き診断へ残す。別の結果所有者、回収worker、retry queueは追加しない。

**固定給電解放の診断（一回性：取得寿命・操作世代）**

停止・close・置換取消し・終端精算では既存の給電解放入口が返す呼出し単位の`FixedPowerReleaseCompletion`から解放工程の有無と操作結果を別々に取り出す。実際の論理解放またはOFFの結果を対象世代で保存し、未実行・保留では解放工程を生成しない。保留時は予約精算側で記録する。受理済みの通常開始と継続は同じ `FixedPowerReleaseResultPolicy::AcceptedOperation` に接続し、予約精算そのものの失敗と終端解放の診断を区別する。同じ取得寿命・操作世代における遅延回収と開始失敗精算は既存証跡の試行済み判定を共有する。明示closeや新世代の回復は従来入口で行う。

停止・置換開始の境界失敗では、旧Frontend世代の遮断後に残るDemuxのproducer gate、未配送イベント、FMQ、DVRキュー制御の遮断・排出状況を確認する。置換開始の一括処理では確定済みの先行対象を再照合せず、失敗位置を含む未確定の対象列だけを確認する。遮断済みの場合は既存の`FailedBoundary`に失敗した操作種別を保持し、同種再停止を成功扱いしない。異種停止では失敗を消去しない。遮断を確認できない場合のみFrontend objectを隔離する。照合自体の失敗は元の境界失敗と対象ID付き型付き原因を保持する。置換開始失敗でも未完の旧worker停止票と予約を既存reaperへ移管し、新規backendは投入しない。

Frontend停止phaseの観測は既存`FrontendWorkerContext`とslotに従属し、backend停止結果を変更しない。製品tune/scanの`finish_backend_session_after_worker_body`とdevice補助workerを同じ観測入口へ接続する。phaseは診断専用で、標準エラーへの書込み失敗を停止・回収失敗として扱わない。回収完了・隔離・置換可否は従来のcleanup ownerの結果だけを正とする。

TS AVCのAU framingとHRD時刻対応は`demux/src/av/video_timestamp.rs::VideoTimestampAssociation`とその従属`avc_timing.rs::AvcTiming`を`FilterRuntime`が所有する。構文のbit readerはrecord indexと同じ`demux/src/parser/bitstream.rs`を使用する。snapshot、stream type変更、queue cleanup、packet gap、origin境界は既存filter ownerのAV reset入口へ接続する。TIS、AIDL façade、別workerへ解析状態を置かない。公開意味は正本のpresentation timestamp契約を参照する。

Frontend closeの待機は`frontend_worker_txn::close_frontend_workers_and_live_data_with_sink`が既存reaperの待機とworker joinを接続する。予約解放待機の`WorkerRuntimeReaperPending::wait_until_released`は有限の`Duration`を必須とし、Frontend closeの製品呼出元は既存期限の残時間を渡す。期限の意味は`../TUNER_HAL_DESIGN_JA.md`の「Frontend closeの回収完了」に従う。


Filter遅延配送の終端observerはaidl_service/src/filter_callback_delivery.rsが所有し、既存WorkerFailureClassifierとTunerServiceRuntime::mark_shared_service_criticalへ接続する。汎用workerのcatch_unwind・terminal生成を複製しない。共通reaperのlane終端observerは既存WorkerReaperFailureStateへ最初の失敗を保存し、pendingの照会・受付・待機が同じ失敗を参照する。異常時の公開意味はTUNER_HAL_DESIGN_JA.md「共通回収laneとFilter遅延配送の異常終了」を正とする。

### Filter flushの実処理と診断

queue_cleanup_use_caseはpipeline、FMQ、未配送event、payload状態、PCR anchor、producer drain、source generationの実処理だけを診断stepとして記録する。配送済みAV allocationの所有は変更せず、AvSharedBackingへ空のflushを呼ばない。実処理を伴わないAvBackingFlush成功stepとAvBackingNotPresent skipは持たない。公開flushの資源寿命はTUNER_HAL_DESIGN_JA.mdのAV契約を維持し、未配送eventの破棄と配送済みtokenの明示解放を分離する。

### AV組立領域の割当入口

AVと汎用PES filterの組立は同じ`PesAssembler::push_observed`を使用する。PacketPipelineが配送対象の用途を渡し、AVはサイズ上限なし、汎用PES filterは既存の`MAX_PES_BUFFER_BYTES`の上限を適用する。別のparser ownerを作らない。AVCの開始コード・NAL・AUD境界は`avc_timing.rs`の共有iteratorで走査し、境界配列を割り当てない。`VideoTimestampAssociation`内の走査位置・未完AUD位置でPES追記分と未確定prefixだけを調べ、drainで位置を補正し、既存AV resetで失効させる。`AvcTiming`は未使用NALのRBSP変換を省き、SEIをactive SPS確定後に順次処理する。共有`nal_to_rbsp`とSPS/PPS保持の予約失敗は既存`VideoTimestampFailure::AllocationFailed`へ渡す。AVCの保持・完成payloadコピーは既存`VideoTimestampAssociation`、配送領域は`AvSharedBacking`が所有する。割当失敗は`PesDropReason::AllocationFailed`または`VideoTimestampFailure::AllocationFailed`から既存reportの`OVERFLOW`へ接続する。同一入力内で旧PESの取り出し・中間PESの中断・新規PESの組立が続く場合、既存診断欄は最大3件を発生順に保持する。確保失敗を後続の破棄理由で上書きせず、該当FilterにOVERFLOWを1回通知する。局所的なAV時刻対応の失効は、完成PES間の発生位置を既存PacketPipelineの内部イベント列で伝え、DemuxのAV処理で順に消費する。内部失効イベントを公開配送しない。受付・破棄・資源予約の意味は`../TUNER_HAL_DESIGN_JA.md`のAV割り当てを正とする。
