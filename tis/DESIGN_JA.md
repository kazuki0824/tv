# TIS 設計判断

## 実TSによるホスト結合試験

`RealTsHalSiIntegrationTest.realTsProducesServiceAndProgramFacts`を、保存した実TSを使う1件のRobolectric結合試験として設計する。入力は`tests/fixtures/real_ts/test.ts`、独立した期待値は同じ場所の`expected.json`とする。この節の全判定を同じ1件へ組み込み、一部だけを通して結合試験完了とはしない。

### 接続する実処理

入力からの経路は、HAL側のホスト実行器 → 完成したsectionと配送確認結果 → `SectionIngestController.onSection()` → `AribSiEngine` → `NativeAribSiParser` → 製品のRust JNI／SI解析 → `ServiceListBuilder`および`livePlaybackSnapshot().programs`とする。HAL側の注入位置、実処理、置換する部分は`../tuner_hal2/DESIGN_JA.md`の「実TSホスト試験のHAL接続」を正とする。

Robolectricの試験本体が、その実行時にHAL実行器へ`test.ts`を与える。実行器の出力を読み、PIDを`TsPid`へ検証変換して、記録順のまま`SectionIngestController`へ渡す。保存済みsection列、tsduckの実行時出力、模擬サービス一覧でHAL処理を代替しない。JNIは既存`arib_si_engine_rs/host_ci/Cargo.toml`の`cdylib`から生成した`libmaleicacid_arib_si_engine_jni.so`を読み込む。`NativeAribSiParser`のnative methodを模擬結果で置換せず、取得不能・リンク失敗は試験失敗にする。

この1件では、受信機器とAndroidのプロセス間接続を必要としない、HAL内部の実TS処理とTISのSI受信以降の結合を確認する。`TunerController`の`Filter.read()`／世代検査、動的PMTフィルター追加、Tuner SDK、Binder、TRM、実FMQ／EventFlag、TvProviderへの永続化、実decoder／Surface出力を通過したという結果にはしない。これらの既存製品経路と実機確認条件は維持する。試験用のHAL接続を製品TISから呼び出す入口は追加しない。

### データと判定

期待値はTSDuckで元データを解析して固定し、試験対象のHAL／SI解析結果から自動更新しない。数値とsectionのSHA-256／出現回数の正本は`expected.json`に置く。TS入力自体と期待値の両方をレビュー対象とする。

| 判定 | 確認内容 |
|---|---|
| 入力同一性 | ファイル全体のbyte数とSHA-256、188-byte TSの完全packet数、末尾byte数が一致する |
| HAL配送 | PID／table IDごとのsection数、byte数、各sectionのSHA-256と出現回数が参照値に一致する。キューに確定したbyte列と配送eventのbyte列が一致し、予期しないoverflow・CRC破棄・配送失敗がない |
| TIS取込み | 全sectionの取込み結果を確認し、負のstatus、例外、collection上限到達を成功へ変換しない。許容する非負の未対応table通知はPID／table IDと件数を明示して照合する |
| サービス事実 | ONID／TSIDと、全4サービスのSID、名称、service type、PMT／PCR PID、ES PID／stream typeが一致する。service集合を非空判定だけで済ませない |
| TIS採用判断 | ISDB-T profileで`serviceRegistrationSnapshot()`の意味factを`ServicePolicyEvaluator.evaluate()`へ渡した`registrationReady`判断がTBS1／TBS2とNIT Partial Reception Descriptor (0xFB)に列挙されたワンセグSID 1432を採用し、GガイドSID 1183を採用しない。NITの部分受信SID集合は元TSから独立に確認した`expected.json`の`partial_reception`と照合し、受信した4サービスと登録可能な3サービスを区別する |
| CA事実 | SDTのfree_CA_modeがfalseでも、PMTのCA descriptorを消去しない。TBS1／TBS2のsystem ID／ECM PIDを照合する。packetが平文であることをCAS不要・復号成功・ライブ再生成功の根拠にしない |
| 番組 | 選択SIDのEIT p/f actualについて、event ID集合、開始時刻、継続時間を参照値と照合する。ARIBのJST時刻からUnix時刻への変換も照合し、試験実行日の壁時計で番組を落とさない。scheduleから補完しない |
| 終了 | HAL終了報告、終了コード、全出力取込み、JNI closeを確認する。途中までの一致、欠落した終了報告、時間切れを成功にしない |

`AribSiEngine`は入力前にISDB-T profileへ設定する。PAT／PMTがNIT／SDTより先に来る元の受信順を保存し、表を種類別に並べ替えて解析の依存不整合を隠さない。終了時にservice／program snapshotを取得して照合する。録画停止で生じた可能性がある末尾の短いpacketは補完せず、完全packetから得た事実を維持しながらHAL側の境界処理結果を確認する。原因そのものはTSだけから断定しない。

### 試験実行の所有と失敗

HAL実行器は1試験につき1プロセスとし、出力をその試験専用の一時ファイルへ、診断を別ファイルへ出す。section記録はPID、配送順序、長さ、byte列を持ち、最後に処理packet数・末尾byte数・キュー照合・停止解放結果を持つ終了報告を1個だけ出す。出力形式は試験専用とし、製品APIや別のSI意味モデルにしない。

実行器出力は最大1MiB、section数は`expected.json`の合計数、個別section長は既存のTIS受信上限で検査する。記録順序の重複・逆行、終了報告後の追加データ、余分なPID、余分または不足したsectionを拒否する。出力をpipeへ溜めて子プロセス終了を待つ構造を避ける。実行器の待機は30秒、超過時は強制終了と回収まで行って試験を失敗させる。Robolectricのこの試験全体には60秒の期限を設ける。SI解析器はHAL実行器終了後に作成し、既存のcollection寿命をビルドや子プロセス待ちで消費しない。

初期化の途中失敗でも、取得済みの実行器、ファイル、HALフィルター、JNI解析器を各所有者で解放する。主失敗と解放失敗の両方を試験結果へ残す。読めないfixture、欠けた実行器／JNI libraryを`assume`やskipで回避しない。

### 同一実TSによるAVC AU・PTSホスト回帰

同じ`tests/fixtures/real_ts/test.ts`は、#116が所有する`tuner_hal2/demux/src/av/video_timestamp.rs::captured_transport_frames_have_individual_timestamps`の入力にも使用する。この試験は製品の`PesAssembler`／`VideoTimestampAssociation`を呼び、AVC PID `0x281`のAU分割と個別PTSの対応を確認する。解析ロジック・試験本体・期待するAUおよびPTS間隔は#116側の既存実装を正とし、#123側に同等のparserや期待値判定を複製しない。

#123が所有するのは、GitHub-hosted runnerから既存の`#[ignore]`付きRust試験を明示実行する接続だけである。CIでfixtureのSHA-256と長さを独立期待値へ照合し、絶対パスを`AVC_CAPTURE_PATH`として指定する。`cargo test`の`-- --ignored --nocapture`で対象試験を1件実行し、結果が1件成功・0件失敗・0件ignoredで、実AU計数が出力された場合だけCI成功とする。通常のRust単体試験における`#[ignore]`は変更しない。ログは同じRobolectric host workflowのartifactに保存する。

本節のAVC試験は前述のSI/EPG結合試験とは独立した追加検査であり、SI/EPGを1件のRobolectric試験で全判定する契約を変更しない。どちらもhostでの検証であり、Tuner SDK、実FMQ、Binder、実機Codec/MediaSync、最終Surface表示、VTSを検証済みとは扱わない。

### HEVC TSによるAV配送・初回投入のホスト結合試験

既存のHAL試験実行器とPlaybackFilterAdmissionTestを使い、合成した有効なHEVC TS（PMTのstream_type=0x24、明示PTS付きPES）を製品demuxに注入する。sectionは既存の独立期待値へ照合し、AVは製品のevent-local backingから配送descriptorのrangeを読む。ホストではdma-buf確保だけをmemfdに置換し、既存のhandle/data ID解放契約を通す。取得した元rangeとPTSをAndroid境界のMediaEventへ写像し、非key pictureから受信を開始して最初のIDR/CRAからの投入順・構成・元LinearBlock・PTS・解放を検査する。入力同一性、各配送payloadのハッシュとPTS、CSDのハッシュはfixture作成時に独立抽出した期待値へ照合する。合成TSの映像・音声全体の放送適合、実機dma-buf/Binder、実decoderの復号やARIBの非IRAP再捕捉適合を立証するものではない。

## AOSP 標準経路

TIS は `TvInputService` としてシステムTVアプリから呼ばれ、Tuner HAL には Tuner SDK API 経由でアクセスする。HAL binder を直接呼ばない。
TIS の setup / boot EPG sync / user unlock drain は、固定文字列や package 名を inputId とみなしてはならない。`TvInputManager.tvInputList` から自 `MaleicacidTvInputService` に一致する `TvInputInfo.id` を一意に解決し、その inputId だけを scan / sync / TvProvider writer へ渡す。解決不能または複数一致の場合、boot EPG sync は pending のまま延期し、setup scan は開始しない。

### Runtime identity / generation の枯渇契約

TISがstale callback fence、owner世代、runtime tokenとして使用するgeneration / IDは、silent wrap、saturating increment、live identityとの無検査reuseを行わない。単調世代（Tuner tune generation、scan generation、playback generation、broadcast-clock discontinuity generation、caption presentation epoch）はchecked incrementを使い、最大値到達時は現在のowner/stateをfail-closedにfenceして新しい世代を発行しない。枯渇後のsentinelを有効世代としてcallback比較・publish・playback開始へ使用しない。

有限live-set内で再利用可能なtoken（caption frame token、Timing=10 pending/arm token）は正数空間を明示的に巡回してよいが、再利用候補が現在のlive-setに存在しないことを発行時に検査する。使用中tokenとの衝突がない候補を取得できなければ発行を失敗させる。wrapそのものをgeneration更新の代替にしない。

SI parser内部のcollection generation / ingest sequence / parser handleは `../arib_si_engine_rs/DESIGN_JA.md` の枯渇契約を正とし、TISは `IDENTITY_EXHAUSTED` / internal failureを空snapshot、未観測SI、通常のcollection timeoutへ読み替えない。

### SI収集の期限と失敗境界

JNIの実行失敗と正常な空値の契約は`../arib_si_engine_rs/DESIGN_JA.md`の「実行失敗と正常な空値の区別」を正とする。TISはJNIの実行失敗を呼出し元へ伝え、SI事実なし・番組キーなし・JSON内容不正へ変換しない。走査・番組更新では当該操作の失敗として扱い、失敗したスナップショットを登録・更新・削除判断へ使用しない。具体的な呼出しと受取補助関数の使用規則は、`CODE_CONVENTION.md`を正とする。

走査の待機時間・安定待ち・最大期限は`SystemClock.elapsedRealtime()`の差で測り、端末の時刻補正に依存させない。SIの内部保持・表ごとの失効・実保持量の上限は`../arib_si_engine_rs/DESIGN_JA.md`を正とする。反復入力の回数・累積byte数・一律の経過時間でsnapshot全体を破棄しない。保持量を増やす入力が上限により拒否されても、無関係な既存の有効なSI事実と放送時計は保持する。拒否された入力を新たな登録完了・EPG完了・Program削除権限の根拠にせず、矛盾を観測した表の旧完成根拠は失効させる。継続視聴のdecoder資源寿命はSI collectionの再同期とは独立している。

candidateのSI収集期限と、section filter停止後に受信済みfactを確定するfinal snapshot取得期限は別の有限区間とする。収集期限到達後は新しいcollection snapshot attemptを開始しない。section filter停止完了時点からfinalization専用の`finalSnapshotWaitMs`を開始し、同じnon-blocking typed snapshot入口を有限retryする。初回BS setup scanではSI収集用の`maxWaitMs`のみ44秒とし、`finalSnapshotWaitMs`は他のscanと同じ12秒を維持する。これにより、収集期限を使い切ってfilterを停止した正常経路を理由にfinal snapshot attemptを0回にしない。finalizationでもdeadline一致・超過後は新規attemptを開始せず、lock busyを空snapshotへ読み替えない。

scan用Tunerのcurrent tune generationに対して`OnTuneEventListener.SIGNAL_NO_SIGNAL`または`OnTuneEventListener.SIGNAL_LOST_LOCK`を受けた場合、当該candidateのSI collectionを信号利用不能で終端し、そのcandidateの未完了snapshotをchannelまたはProgramのpublishへ使用しない。setup / explicit rescan / boot EPG sync / background maintenanceでは、資源喪失または取消しによるtask全体の終端が確定していない限り、次のcandidateへ進む。`OnTuneEventListener.SIGNAL_LOCKED`はSI collectionの終了条件とせず、既存の最短待機・安定待ち・最大期限を変更しない。SI collectionの終了が先に確定した後に到着したtune eventで、確定済みcollectionまたはpublish結果を遡って変更しない。

scanのtune eventはtune generation付きで扱い、current candidateのgenerationに属する信号利用不能eventだけを当該collectionへ適用する。`Tuner.tune()`の結果をscan側が受け取ってgenerationをactive化する前に同世代eventが到着する競合は保持し、active化後のcollectionで観測できるようにする。後続candidateがactiveになった後の旧generation eventは後続collectionへ作用させない。active generation、resource-lost generation、信号利用不能eventの世代fenceは`ChannelScanController.ScanGenerationFence`に集約し、同じscan generationの第二の状態ownerを追加しない。

### 再生開始途中の例外とSDT読取診断

同期再生開始で実行時例外が発生した場合も、既存の再生executor上で停止処理へ接続し、部分生成済みFilter・Decoder・MediaSyncを回収する。解放失敗は`ResourceCleanup`へ保持し、開始失敗と回収失敗の双方を開始結果の診断へ返す。同期要求の失敗通知は呼出元Sessionが所有する。

SDT読取数は、controller所有者がFilter実体・選局世代の現行性と正常長を確認した後、解析前に加算する。同一世代で置換済みのFilterによる後着は含めない。不正長・過大長・読取例外もowner上で現行性を照合してから診断する。有限data受付の拒否は既存Filterハンドルの閉鎖状態と世代をcallback側で確認し、現行入力だけを配送喪失数へ記録して読取数には含めない。callback側からowner専用のFilter集合を参照しない。診断のために別worker・queueや非同期control通知を追加しない。

## BS と CS110 の選局契約

BS/CS110の通常scan候補、channel保存、再選局でTISが生成する周波数・typed stream selectorの規範値は `../開発規則.md` の日本向けscan/選局契約を唯一の正本とする。TISはその候補をAOSP Tuner SDKのtyped settingsへ変換し、px4の相対slot、Linux DVBの`DTV_STREAM_ID`、HAL内部backend種別・能力を取得・推測・保存しない。AOSP公開`FrontendInfo.type`と`statusCapabilities`はfrontend選択とBS候補source選択に使用できる。

CS110では `../開発規則.md` が定めるselectorなしの製品requestをTIS内部モデルでも明示し、Android Tuner API builderではselector setterを呼ばない。SDK default表現をHALがどう正規化し、どの入力を拒否するかは `../TUNER_HAL_DESIGN_JA.md` を正とする。ONID / TSID / service_idはchannel/service identityとして保持してよいがHAL frontend selectorへ転用しない。BSについてもTISはdriver固有slotへ変換せず、typed selectorの検証とbackend ABIへの写像はTuner HALへ委ねる。

TvProviderのchannel internal provider dataへ保存するtune情報は、`arib_si_engine_rs`のprovider-data schemaと `../開発規則.md` の日本向けscan/選局policyに従う。TISはHAL内部表現やdriver固有selectorを永続channel identityへ保存せず、schema上の具体値域・sentinelを本書で第二定義しない。


## 製品 scan 候補表の保持者

製品scanの選局対象、周波数帯、CATV中心周波数、VHF除外、BS/CS110 selector境界を含む規範値は、tv直下の`開発規則.md`の「製品 scan 候補の規範値」を唯一の設計正本とする。

TISの物理候補表は製品scan実装データのSSOTであり、`開発規則.md`の規範値に従うRF候補と、dynamic discovery非対応frontend用の固定RF→absolute TSID候補を保持する。BS setup/rescanの候補source選択は`開発規則.md`の「製品 scan 候補の規範値」を正とする。TISは`Tuner.getAvailableFrontendInfos()`でISDB-S frontendを列挙し、`FrontendInfo.statusCapabilities`の`FRONTEND_STATUS_TYPE_STREAM_IDS`を持つ候補を優先して`Tuner.applyFrontend()`で確保する。確保したfrontendが同capabilityを持つ場合は物理RFごとにstream selector未指定の`IsdbsFrontendSettings`で`Tuner.scan()`を実行し、`ScanCallback.onInputStreamIdsReported()`で得たcurrent stream IDをtyped `STREAM_ID` explicit tune candidateへ変換する。 選択したfrontendはBS setup/rescanの候補source lifetime中保持し、RFごとの`cancelScanning()`後に`closeFrontend()`しない。explicit tuneと次RFのdynamic scanは同じ選択frontendを継続使用する。同capability frontendを確保できず、非対応frontendを確保できた場合は固定RF→absolute TSID候補を使う。dynamic scan開始後の失敗、timeout、空報告から固定候補へ切り替えない。候補を実際にtuneした後、PAT/NIT/SDT actualからONID/TSID/SIDとcurrent transportを確認できたserviceだけを登録・公開する。driver固有slotまたはlegacy数値域への写像はTuner HALへ委ねる。

TunerControllerは同一Tuner SDK instanceへ最後に要求したFrontendSettings.typeを `frontendLeaseType` として保守的に追跡する。これはFrontendの実取得・リース存在・物理Frontend IDを示す事実ではない。Tuner.scan()/tune()は失敗時にもFrameworkがFrontendを確保済みの場合があるため、呼出し直前に要求typeを記録する。BS候補sourceのTuner.applyFrontend()成功時もそのtypeを記録する。異種typeの次回要求では、Framework JNIが既存Demuxへの再接続結果を公開しないため、旧Tuner.closeFrontend()の成功後だけclose()でDemux等を解放し、同じtvInputSessionId/useCaseでTunerを再生成してからscan/tuneする。closeFrontend()失敗時もFramework native参照が破棄されるため、one-shot失敗として元原因を保持し、同じ公開APIの再試行を拒否する。正常な停止の完了待ちはHALのcloseが所有し、TISへHAL workerの回収を移さない。closeFrontend()成功時はFrameworkがFrontend/TRM leaseを解放する。アプリ側の他資源cleanupも完了してからclose()を一度だけ実行する。後段close()失敗時はLineageOS 22.1のfinallyでmClosed=trueとなるため、元失敗と既存owner/executorを保持して再close・旧Tuner利用・新Tuner生成を拒否する。Frontend成功をDemux/client/native後始末成功に読み替えない。公開API経路の不成立証拠がない新規Framework cleanup APIは導入しない。通常選局への再利用や参照破棄による成功偽装はしない。LiveSessionのResourceCleanupおよびscanのactiveTaskは未解放義務を保持し、成功扱いでownerを解除しない。他資源の再試行可能なcleanup失敗では既存executorを維持して同じcleanup入口で再試行する。close成功時には追跡値を消去し、再生成失敗時にはTuner不在を失敗として返す。ただしController自体は解放せず、後続の選局・BS探索・BS候補source確定時に同じtvInputSessionId/useCaseでTuner生成を再試行する。閉鎖済み旧Tunerへ操作を戻さない。FrameworkによるonResourceLost()後、およびTuner.close()成功時も追跡値を消去する。物理Frontend選択・T/S専用機の能力判定・資源調停はFramework/TRMが担当し、TISでは再実装しない。

通常の同type再選局・RF切替では既存Frontendを解放せず再利用する。ただしBS候補sourceの最初の確定では、特定のFrontendInfo.id/capabilityを指定するTuner.applyFrontend()が既存Frontend確保中にINVALID_STATEを返す。既存TunerにFrontend要求履歴があれば同typeのISDB-SでもTuner全体を再生成し、旧Demuxに残るFrontend再接続へ依存せず選び直す。要求履歴のない初回だけcloseFrontend()で準備する。通常の同type RF切替はTunerを再生成しない。source確定後は同じISDB-S frontend leaseを保持し、BS RFごとのcancelScanning後には解放しない。

異種type切替時の解放失敗は通常選局ではTuneOutcome(success=false)、BS stream-ID探索ではStreamIdDiscoveryOperation内部のOutcome.START_FAILEDへ遷移したうえでStreamIdDiscoveryResult(success=false, resultCode, message, generation)を返す。失敗理由による資源調停の違いではなく、選局と非同期探索で呼出元が要求する結果の違いである。setup scanでのTuner.tune()またはBS Tuner.scan()の同期失敗はTUNE_REJECTEDで後続candidateを停止する。BSのscanが正常に受理された後の空stream-ID報告や収集timeoutは、受信未完了と区別して当該RFを登録せず次のRFへ進める。cancelとresource-lostの終端をこの同期失敗へ書き換えない。

## サービス登録・公開・再生policy境界

`arib_si_engine_rs/DESIGN_JA.md` が定義するservice / transport単位の `ServiceSemanticFacts` を入力とし、Android channel登録、EPG公開、ライブ再生へ接続するproduct policyの算出はTISが所有する。`ServiceSemanticFacts` のfield集合、放送意味、導出条件、包含・除外境界は同SI engine設計を唯一の正本とし、本書では再定義しない。

TISはcurrent `ServiceSemanticFacts`から`requiresCas`を意味事実として受け取り、SI段階では `../開発規則.md` が対象releaseで有効化したservice type / codec範囲とcurrent CAS状態から `channelRegistrationReady`、`epgPublishable`、`clearLivePlaybackStaticallyEligible`、`unsupportedCas` を算出する。`clearLivePlaybackStaticallyEligible` はdecoderを開く前の静的候補factであり、`clearLivePlaybackSupported`を表明しない。実decoder availabilityはlive playback開始時のMediaCodec選択・configure成功を正本とし、static eligibilityを満たしてもdecoderを利用できないserviceは再生成功扱いにしない。このpolicy結果はSI parserへ逆流させず、保存済みprovider-dataをcurrent policyのfallback sourceにしない。

SMDの通常受信対象判定では、`arib_si_engine_rs` がraw `broadcasting_identifier`から正規化したtyped broadcast system factと、TISが現在処理している`ScanCandidate.kind`を組み合わせる。candidateが期待するbroadcast systemとSI engineのtyped factが一致しないserviceは、そのcandidateでは`channelRegistrationReady` / `epgPublishable` / `clearLivePlaybackStaticallyEligible`にしない。raw SMD数値codingは `../arib_si_engine_rs/DESIGN_JA.md` を唯一の正本とし、TISで再解釈しない。ONIDから放送方式またはSMD期待値を推定せず、ONIDはnetwork/service identityとしてのみ用いる。

partial snapshot はサービス単位の登録可能判定に使ってよい。ただし partial snapshot を無条件に channel 登録へ出してはならない。地上デジタルの部分受信サービスは、ARIB `service_type=0xC0`だけでは判定せず、同一transportのNIT Partial Reception Descriptor (0xFB) に当該SIDが列挙されている`ServiceSemanticFacts.partialReception=true`を必須とする。この条件を満たし、通常のPMT/PCR・対応codec・物理選局条件を満たすserviceはchannel登録対象に含め、TvProviderでは`TYPE_1SEG`として通常ISDB-Tと分離する。登録可能条件はONID / TSID / SID、PMT/PCR、更新用internal key、および `../開発規則.md` が対象releaseで有効化したservice type / codec範囲を入力として本節のpolicy evaluatorで判定する。video-only / audio-onlyというruntime track構成をTvProviderのservice-type列へ逆流させず、同列のcodingは `../ARIB_SI_EPG_TvProvider投影方針.md` を正とする。audio-only時のTIF通知はchannel登録可否と分離し、音声・映像の欠落または未対応はtrack別診断に残す。scrambled serviceのrelease上の視聴成功scopeは `../開発規則.md` を参照する。登録可能未満のpartial snapshotは診断情報 / ライブ更新 / debugに限定し、channel insertに使わない。

`TvTrackInfo` の `trackId` はAndroid/TIS runtimeの識別子であり、TISがcurrent serviceのcomponent identityからcurrent session内で一意になるよう決定する。ARIB意味objectや永続`internal_provider_data`に`trackId`を保存せず、Rust SI parserへ返さない。

Audio track metadata はPMTとEITの責務を混同しない。実際にfilter/decoderへ渡すPIDと`stream_type`はcurrent PMT ESを正とし、current EITの音声component事実は同一`component_tag`のESにだけ相関する。 受信済みp/f actualの安全なpresentを現在番組として優先し、未確認時だけp/f actualの時刻が定義されたeventを照合する。presentが空または曖昧なら過去の時刻候補を現在番組へ昇格しない。`audio_component_descriptor`のraw bitfield、sampling code、accessibility bit、audio modeの意味解釈は `../arib_si_engine_rs/DESIGN_JA.md` とSI engine実装を正とし、TISで再解釈しない。descriptorが欠落・不正・`component_tag`不一致の場合、EIT由来の項目は未設定とする。音声モードの補完は後述の二重音声判定に従う。

トラック一覧の投影では同じ番組表スナップショットと判定時刻で現在番組を決め、その番組の有効な音声記述子を `component_tag` で照合する。全トラックの主副選択可否・言語・表示用メタデータにこの番組の事実を使う。SI更新時に、現在のPIDに対応する有効なEITの主副情報を既存の再生所有者へ明示的に渡す。ESに対応する音声記述子が無ければAAC補完を使う。主副モードの適用・解除はEIT更新、現行AAC入力の受信・失効、PCM出力変更、明示的な音声選択の各更新時に行う。適用拒否後は後続の有効な入力・EIT更新・選択要求で再試行する。出力照会と一覧投影は実適用済みの値だけを読み、AudioTrackの変更や音声失敗処理を起こさない。現PIDが最新PMTに無ければ出力を公開しない。選択要求で希望のモードを拒否しても、同じ要求内で既定モードの適用に成功した場合は、その実出力を一覧の後に通知する。

SI engineが返すtyped audio factからAndroid `TvTrackInfo`へ自然対応する値だけを投影する。ISO 639 languageは`setLanguage()`、PMT `stream_type`から一意に決まるMIMEは`setEncoding()`、typed `sampleRateHz`は`setAudioSampleRate()`、typed `channelCount`は`setAudioChannelCount()`、textは`setDescription()`、typed accessibility factは`setAudioDescription()` / `setHardOfHearing()`へ投影する。SI engineが意味を確定できない値は未設定のままにし、TIS側でraw値から推測しない。dual monoはSI engineのtyped `dualMono` / `channelConfiguration` factを1 ESのpresentation stateとして`AudioTrack.setDualMonoMode()`へ接続する。二重音声の放送factを確認し、現行出力で主と副を独立して選択できる場合、主／副／主副を同一物理ESに対応する別々の論理`TvTrackInfo`選択肢としてTIFに通知する。track IDは選択modeを表すが、別PID、追加音声ES、別decoderを捏造しない。受信した放送factにない音声言語は補完しない。物理ESを替えないmode選択は既存AudioTrackへ適用し、成功した選択を`notifyTrackSelected()`で通知する。SI更新時は再生ownerが現行構成との照合からEITの適用、公開に使う出力の取得までを続けて行う。PMTのASC変更時に構成照合を確定できない間は旧選択を通知しない。同じESで構成一致を確定したら、同じ更新のEITを反映し、EITが不変でも一覧と選択を再評価する。一覧や選択の照会による出力確認は読み取りに限る。音声track一覧を更新するときは先に `notifyTracksChanged()` で現行IDを公開する。選択済みの物理IDまたは論理IDが消えたら、現行一覧の既定選択を実出力に適用できた場合だけそのIDを通知し、有効な選択がなければ `notifyTrackSelected(TYPE_AUDIO, null)` で旧IDを解除する。route変更や出力PCM形式の変更でAudioTrackを再生成した場合も、既存の再生世代と現行AudioTrackの適用結果を照合する。一覧と論理IDが同じでも、従来の選択は新しい出力で成立条件を満たし再適用に成功した場合だけ有効とする。有効な選択を適用できなければ `notifyTrackSelected(TYPE_AUDIO, null)` で選択を解除する。この通知は一覧変更を条件にしない。PMTで判明した音声・映像trackの`notifyTracksChanged()`はCAS確立や再生開始を待たずに発行し、字幕言語trackは有効な字幕管理PESで判明した後だけ追加する。 音声専用サービスでも字幕ESと有効な字幕管理PESがあれば字幕trackを通知・選択し、映像寸法がない場合の字幕描画は既存overlay全体を領域として使用する。

### 同一PIDの二重音声判定

設定済みASCと現行AAC入力の主副配置は、SI engineが返す同じ型の周波数index・前方第1 SCEタグ・前方第2 SCEタグを直接比較する。

現在番組のEITに選択中のPMT音声ESと同じ `component_tag` の有効な音声モードがある場合は、その事実を優先する。得られない場合は、再生中のMPEG-2 AAC ADTSに対するSI engineの構造判定で補う。言語名は取得できた放送情報だけを使う。 論理トラック一覧の展開は出力側の選択可否で決め、副言語は展開する音声ESのEITから取得する。出力未生成・能力未確定の間もPMTの物理音声ESを直ちに公開する。論理トラックの追加は現行出力で左右独立PCMが確認できた時点で行う。別PIDの音声はPMTによる既存のトラック列挙に従う。

AACの判定は再生世代・音声PIDに加え、受付時のFilter実体と既存の `inputIdentity` に結び付ける。解析結果をSessionの一覧・選択へ反映する時点まで同じ入力であることを照合する。PID交替・入力失効・不連続・再選局・停止では確定済みの判定も失効し、A→B→Aと戻っても引き継がない。連続した有効入力の一時的な未判定だけでは直前の判定を覆さない。同一入力のAAC判定でJNI実行失敗を受けた場合は世代と失敗理由を既存の再生診断に記録し、AAC由来の判定だけを失効させる。解析が未確定の間も、現行EITとPMT ASCおよびPCM出力から独立に確認できる主副選択を維持する。現入力で配置の矛盾を確定した場合は、その選択を解除する。補助判定の失敗だけで当該圧縮入力や通常デコードは停止しない。同じFilter入力に属する設定済みASCも保持し、再生成時は新入力との通常の構成照合に使う。有効なEITが優先されている間も入力や音声構成の変化で失効させる。EIT優先を終える時点で現行構成に対応するAAC判定を確認できなければ、新しい有効な判定まで補完しない。同一PIDでも二重音声から別の音声構成へ切り替わったことを確認したら、旧判定に基づく副音声の選択肢を取り下げる。現行のAudioTrackに適用できる同一ES内の音声モード変更は `setDualMonoMode()` の成功後に選択を通知し、判定・選択を理由にAVデコーダを再作成しない。判定は既存の音声入力経路を用い、音声PIDやPESフィルタを増やさない。

現在の世代・音声PIDに有効な判定を既存の再生所有者へ渡し、二重音声を選択できるかを更新する。デコーダ生成時の判定値で以後の選択を固定しない。AACでの確定・失効や有効なEITへの切替では、同一の実効デコーダ構成・出力PCM形式なら再生世代を維持する。現在のAudioTrackがあるときだけモード適用の成否を確定し、生成前の要求や適用失敗を選択成功として通知しない。二重音声が失効したら論理選択肢を取り下げ、適用中の主・副モードは現在のAudioTrackで解除する。利用者が要求したモードへの切替に失敗し、旧モードが現在も有効なら、旧選択を維持する。旧モード自体が失効し、その解除に失敗した場合は、片側だけの出力を継続せず、既存の再生所有者で当該音声出力を停止して音声失敗処理へ渡す。現行の音声失敗処理は、音声・映像サービスでは映像のみの新世代へ移行し、音声専用サービスでは再生不能を通知する。通常出力への切替成功は、旧片側出力の停止と有効な通常出力への切替を確認した場合にだけ通知する。

製品HALはCRC欄付きのMPEG-2 AAC-LC ADTSを、1 raw_data_blockの完成フレームごとに1件のMediaEventとして配送する。HALの配送条件にはMPEG ID、LC profile、CRC欄、周波数、ブロック数、buffer fullnessが含まれる。TISはHALの完成フレームを前提に、イベントのoffsetとdataLengthが示す読み取り範囲を確認して構成を照合する。TISが受領したイベントの所有権は既存の共通経路で処理し、配送形式または読み取り範囲が不適格なイベントは構成判定へ渡さず一度返却する。起動キュー満杯時は「audio codec」の構成照会に従う。本文の破損やPMTの明示ASCとの構成矛盾は、配送条件を満たすイベントに対して引き続き照合する。起動時に明示ASCと完全ヘッダの矛盾が確定した場合は、矛盾した入力をCodecに渡さず、既存の構成エラーで終了する。断片を後続イベントへ持ち越さず、受理した入力は元のLinearBlock・範囲・PTSで投入する。再生へ渡す入力には受信順を適用する。世代の終了などで独立した未投入イベントをまとめて破棄する場合は、イベントごとの所有権と1回返却を保証する。独立したイベント同士の返却順は規定しない。

Codec構成済みで同一FilterがMPEG-2 AAC-LCの固定ADTS構成1〜6を確認した場合、ヘッダが同じで先頭PCEがなければ直前の判定を保持し、全量コピーと補助構文走査を省く。この条件で配送されたAUは本文未検査のまま元のブロックをCodecへ渡す。起動時などに補助構文走査を行って破損が確定したAUは返却する。構成0はヘッダが同じでも配置が変わり得るため、音声要素を照合する。入力の変更や先頭PCEも既存の解析経路に渡す。

初回選局と出力先変更では、固定ADTS構成のヘッダまたは構成0の有効な先頭PCEからASCを取得する。音声要素の種類・タグ・順序、重複または欠落がPCEと矛盾すると確認した場合や、高さ拡張のCRCが不正な場合は構成候補から除外する。後続入力で取得または継承候補との照合を続け、タグ解析後の破損によって確定済みの矛盾を取り消さない。再生中は同じ構成probeを用い、固定構成なら先頭PCEの有無にかかわらずヘッダから構成を比較する。

デコーダ構成待ちで保留したAACは、実際に採用したASCと、受入時に確認した周波数・構成・要素配置を照合する。完全なフレーム自身の確認済みASCまたは音声要素配置との不一致が確定した場合、最初のCodec投入前に既存の再生所有者で拒否を記録し、MediaEventとLinearBlockを返却する。照合のJNI失敗は既存の再生診断に記録して未判定として扱う。一致・未判定の保留入力は順序を維持する。

AACの二重音声判定と、MediaCodecが入力を構成して主・副を独立したチャンネルとして出力できるかは別に扱う。主／副／主副の選択成功には、対象の製品・デコーダ構成で第1 SCEの主音声が左、第2 SCEの副音声が右の独立したPCMとして出力されることが確認済みであり、現在の実出力がそのステレオ形式に一致し、要求モードの設定が成功することを要する。起動したCodecのASCから前方SCEの対を認定するJNIが失敗した場合は既存の再生診断に記録し、左右対応を未確認として扱う。同じCodecの後続の有効な2 SCE入力で認定を再試行し、現行出力で配置が一致すれば主副選択を回復する。1ch、ダウンミックス済み、左右対応不明の出力では二重音声の放送factを保持し、既存のSession経路で論理選択肢を一覧から取り下げる。通常再生可能な物理ESを一覧に残し、一覧変更を通知した後、通常出力に適用済みなら物理ID、選択未確定ならnullを通知する。TISで再デコード・分離・ミックスは行わない。PCEも有効なASCもない入力も、二重音声の判定だけで再生対応とみなさない。

Android 15の [C2SoftAacDec](https://android.googlesource.com/platform/frameworks/av/+/c30f7ec5218ef5be1892b666e2c887f8181336ac/media/codec2/components/aac/C2SoftAacDec.cpp) はASCをFDKへ渡す。[FDKのPCE処理](https://android.googlesource.com/platform/external/aac/+/refs/tags/android-15.0.0_r1/libMpegTPDec/src/tpdec_asc.cpp) は前方SCEをタグで配置する。第1 SCEと第2 SCEが独立した左右PCMに対応することは、対象製品のデコーダとAudioTrackを含む統合出力で確認する。

AudioTrackへ渡すPCM topologyはdecoderの実出力を正本にする。対象LineageOSのC2 AAC decoderは3ch・4chではAudioFormatで表現できる水平・高さ位置をFDKの出力に従って通知し、同じチャンネル数で配置が変わる場合にもマスクを更新する。decoder output `MediaFormat`に有効な`KEY_CHANNEL_MASK`がある場合はその`AudioFormat` positional maskを最優先で使用する。`KEY_CHANNEL_MASK`が無い場合だけ、SI engineが返すtyped `channelConfiguration`をAndroid `AudioFormat` channel maskへ写像し、decoder outputの`KEY_CHANNEL_COUNT`と一致する場合に使用する。それも確定できない場合はAOSPの`audio_channel_out_mask_from_count()`相当のcount→canonical maskをfallbackとして使用する。このcount fallbackはcontent channel mask不明時の便宜的配置であり、ARIB raw `component_type`をTISで再解釈した結果ではない。Android 13以降のdefault AAC decoderが3ch以上を出力するにもかかわらずoutput `KEY_CHANNEL_MASK`を提示しない場合は、fallbackで再生継続できてもCDD §5.1.2 C-7-2の適合を満たしたとは扱わず診断する。AudioTrackのPCM16バッファ容量は既存の下限から出力1フレーム単位に切り上げる。AudioTrackはdecoderのcurrent output formatに対して構成し、sample rate / channel count / channel maskが変わるoutput-format changeでは旧AudioTrackをそのまま使わず、既存のplayback generation / MediaSync再生成契約に従って新しい実出力形式へ同期する。

Video track metadataもPMTとEITの責務を混同しない。filter/decoderへ渡すPIDと`stream_type`はcurrent PMT ESを正とし、current EIT `component_descriptor`は同一`component_tag`のvideo ESへだけ相関する。有効descriptorの`text_char`は`TvTrackInfo.setDescription()`へ投影してよいが、ARIBの`component_type`から得る480i/720p/1080i、aspect、scan等の放送形式factを、対応するexact Android標準fieldがない場合に別意味へ変換しない。特に`component_type`の「1080i」等だけから`1920x1080`等のpixel width/heightを推測して`setVideoWidth()` / `setVideoHeight()`へ設定しない。exact pixel geometryはdecoder output `MediaFormat`またはcodec headerから実値として確定したwidth/heightを正本とし、EIT descriptor factはprovider-data / diagnostic側で保持する。

## 録画・予約のrelease境界

録画・予約を製品機能として有効化するrelease境界は `../開発規則.md` を正とする。同正本で録画機能が有効化されていないreleaseでは、TISは録画capabilityを広告せず、`onCreateRecordingSession()`から録画sessionを公開しない。具体的なpackage / manifest / receiver / test moduleの組込み条件は `INTEGRATION.md` を正とする。

録画機能を有効化するreleaseでは、`rec/DESIGN_JA.md` にmodule固有runtime契約を確定してから、本節とTIS runtimeをその契約へ接続する。

SI段階のproduct policyが出す`requiresCas`は放送由来のCA要否であり、既存の`ServicePolicyDecision.requiresCas`を唯一の型付き判断材料とする。`reasons`へ`CAS_REQUIRED`等の同義文字列を複製しない。SI段階ではMediaCas pluginの配置、初期容量通知、ECM処理、key token、Descramblerの結合状態を観測しないので、`requiresCas=true`のみを根拠に`CAS_NOT_IMPLEMENTED`やruntime失敗を宣言しない。`clearLivePlaybackStaticallyEligible=false`も非スクランブル静的候補ではないという別意味を維持する。r51のスクランブル視聴非対応宣言は`開発規則.md`のrelease契約を維持する。r52の視聴可否は既存の`livePlaybackEligible(currentCasLinkageReady())`とCasControllerのtyped failureを正とし、SI診断文字列を成功・失敗の代用にしない。

## CASの失敗診断

ECM/EMMのCAS固有状態例外は公開APIのerrorCodeとdiagnosticInfoを既存messageへ保持し、元の例外もcauseへ残す。空の例外messageだけを失敗原因の証拠にしない。statusの記録だけからMediaCas instance無効化や利用者の契約状態を推測しない。

## CAS / descrambler の現行境界

CAS plugin内部のfactory/backend/key lifecycle契約は `../cas_plugin/DESIGN_JA.md` を正とし、本書ではTISからMediaCas/Tuner SDKへ接続するruntime境界だけを定義する。

CA system IDの数値と方式の対応は`../開発規則.md`の「CA system IDの正本」に従い、`CasController.SupportedCasSystemIds`はその実装表現とする。

製品で採用するCASの構成と対応範囲は、`../開発規則.md`と`../cas_plugin/DESIGN_JA.md`を正とする。TIS は Tuner SDK API の filter 経由で PMT/CAT/SDT/ECM/EMM section payload を取得し、PMT/CAT から得た CA_descriptor と SDT 等から得た free_CA_mode / サービス識別子補助情報を arib_si_engine_rs の意味解析結果として受け取る。TIS はcurrent `ServiceSemanticFacts`とcurrent CAS capabilityに基づいて ECM/EMM セクションフィルターと MediaCas/CAS bridgeを型付きAPIで制御し、実keyトークンが得られた場合だけTuner descramblerへ不透明な参照値を渡す。仮実装や診断専用結果は復号成功を意味しないため、`setKeyToken()`へ渡さない。Tuner HALが未接続診断を返した場合も成功扱いにしない。

PROGRAM/ESのCA_descriptor `private_data_byte` はB25/B1をTIS側で解釈せず、対応するMediaCas Sessionの `setPrivateData()` へopaque bytesとして渡す。B1でもこのsession-private-data投入を通常のsession setupとして行い、成功後にECM配送へ進む。CAT由来private dataをMediaCas plugin-level `setPrivateData()`へ渡す経路はEMM対応CA systemだけに限定し、現行のB1では起動しない。CA方式固有のprivate data意味解釈はCAS plugin側の責務とし、TISにB1専用parserやprivate-data抑止分岐を追加しない。

各CasController instanceは、実際にscrambled serviceを再生するlive受信context内でCA system IDごとに1個のMediaCas pluginを所有し、EMMをそのpluginへ配送する。別のTvInputService Sessionは独立したCasControllerを所有し、session間のplugin共有やprocess全体のsingletonを要求しない。setup scan、boot EPG sync、background maintenanceはCA descriptorとfree_CA_mode等の意味情報だけを収集し、CasController、MediaCas session、Descrambler、ECM/EMM filterを生成しない。ECMのsessionとDescramblerはpluginの内側で複数所有する。sessionの共有条件は、ONID/TSID/service_id、CA system ID、ECM PID、CA descriptor private dataのbyte列が全て一致することとする。同一条件の複数ES PIDは1 session/Descramblerへ接続でき、条件が異なる場合は別sessionとする。private dataを鍵値として解釈せず、入力の同一性だけを比較する。ECM PIDまたはprivate dataの変更時は旧sessionを退役させてから新sessionを開き、旧tokenを引き継がない。

初回の正常なECMで未結合のsessionだけを `setKeyToken()` へ接続し、以後の同一sessionの鍵更新はCAS側の参照先更新を利用する。確定前の通常ECM失敗は診断として記録し、既に成立したECM成功状態・鍵結合・再生を失効させない。初回ECMや初回結合が未成立なら再生開始を許可しない。MediaCas無効化、資源喪失、session退役は、それぞれの既存終了経路で配送と再生を停止する。CAS側の鍵更新・失効の成立条件は `../cas_plugin/DESIGN_JA.md` §10〜§13を正とし、TISに鍵状態の再検証や複製を追加しない。

地デジのPMT第2ループで`CA_PID=0x1FFF`が指定されたESは非スクランブルであり、ECMは送出されない。Rust SI engineが同じCA方式のES優先、0x1FFF除外、PROGRAMの未上書きESへの展開を一度だけ判定し、`requiresCas`と実効CA metadataへ投影する。TISは実効metadataを選択中serviceとCAS Session/Descramblerへ束縛し、PMTを再解釈しない。同じCA方式で有効なES専用ECMが指定された場合も、当該ESにはES専用ECMを優先してPROGRAM側を重複割当てしない。あるPROGRAM ECMについてその方式の全ESが明示指定済みなら、放送由来PROGRAM CA_descriptorはRust snapshotへ保持するが、実行時の空PROGRAM sessionやreadiness要件には加えない。未解決のES構成へPIDを推測して結合しない。現在サービスのRust由来`requiresCas=false`では、CATのSI受信・放送fact保持は維持しつつCAS runtimeへEMM用CATメタデータを配送せず、不要なMediaCas plugin確保失敗で平文再生を止めない。第1ループの`0x1FFF`単独も実ECMとは判定しない。放送由来raw CA descriptorは保持し、実行時のCA metadataだけを選別する。ARIB TR-B14 6.0-E1 第5編 §4.8.2・§4.10.3（https://www.arib.or.jp/english/html/overview/doc/8-TR-B14v6_0-5p5-E1.pdf）を根拠とする。ESに具体化された同一service/CA system/ECM PIDのCA情報がある場合、PROGRAM情報だけから重複したsessionを生成せず、ESごとのprivate dataでsessionを選ぶ。ES対応をまだ持たないPROGRAM情報は独立したECM sessionとして保持し、PIDを推測して接続しない。異なるsession条件が同一ES PIDを同時に要求する入力は診断付きで拒否し、同じPIDを複数Descramblerへ登録しない。

Descrambler bridgeの単一所有者はCasControllerとし、TunerControllerにcacheしない。AOSP `Descrambler` は1 instanceにつき1 key slotだけをlinkするため、各session専用bridgeにはそのsessionのES PIDだけを登録する。ECM PIDから対応session集合を引き、同じplugin内でも別ECMの鍵を上書きしない。liveはtune generationを必須入力とするTunerController.updateCasMetadataAndFilters()を使う。同controller executor内でtuneAcceptedとgenerationを照合し、必要なsession専用bridgeの生成、metadata更新、ECM/EMM filter更新の成功後だけ配送indexを公開する。CasControllerは独自executorを持たず、TunerControllerの同じexecutorに状態を閉じ込める。MediaCas Handlerからのcallbackだけを同executorへ非同期に渡し、callback側とcontroller側の同期待ちを作らない。資源喪失は同executorで直列化し、旧世代・失効済み要求ではfactoryを呼ばない。scan系はCAS非依存のPMT filter更新入口だけを使い、ECM/EMM filterを開始しない。

metadata更新では配送indexを先に失効させ、全obsolete systemを物理解放前に退役させる。解放は全件試行し、survivorのprivateData・PID bindingとdescrambler PID更新が全て成功した場合だけ配送indexを公開する。途中失敗から旧bindingを再公開しない。metadata診断error・例外・filter更新失敗は同じcontroller transactionでCAS解放、ECM/EMM filterの空集合への置換、再生停止を全件試行する。PMTは判断更新用に維持し、caption終了と利用不能通知はLive sessionが行う。

通常終了、再選局、metadata/filter失敗時はCasController.clearForResourceLoss()がCAS state清掃とbridge closeを行う。利用可能なMediaCasのsession由来のcurrent key tokenがdescramblerへリンクされている場合、そのsession close前に同じbridgeへ `Tuner.VOID_KEYTOKEN` を渡してunlink成功を確認する。VOID失敗時は当該session/pluginを先にcloseせず、token link、session/plugin、descrambler/PID所有を保持して次のcleanupで再試行する。VOID成功後にsession closeとそのDescrambler/PID解放を行う。通常経路では所有する全sessionの解放が成功した後にpluginを閉じる。FrameworkがMediaCasを無効化した場合は、後述の「MediaCas無効化後の終了」に従う。

AOSP Tunerの `onResourceLost()` はFrameworkが `releaseAll()` でDescramblerを閉じた後に届く。TunerControllerはこの通知に限ってCasController.onTunerResourcesReclaimed()へ渡す。同処理は配送を失効させ、所有するbridgeをcloseする。DirectTunerDescramblerBridgeは初期化済みhandleへ冪等な公開 `Descrambler.close()` を呼び、閉鎖完了を確認してからtoken/PID所有を除去し、MediaCas session/pluginを解放する。閉鎖済みhandleへのVOID再投入も、新handleの生成も行わない。失敗した所有は保持し、別systemの解放も試行する。再選局、metadata失敗、信号喪失からこの入口を呼ばない。

通常経路ではclose成功後だけ所有参照を落とし、失敗中はclosingとして保持してECM/EMMを配送しない。資源喪失時はbridge全体を閉じるため個別removePidで遅延生成を起こさない。CAS session/pluginも退役時に配送対象から外し、各closeの成功を記録して未解放資源だけを再試行する。次のbridge生成前またはclose()で退役資源の解放を再試行し、成功するまで新bridgeを生成・attachしない。MediaCas無効化時の個別sessionは、後述の終了手順が完了したときに無効化による退役として所有を除去し、session close成功とは記録しない。失敗時に独立したretry queueや新しい世代は作らない。DirectTunerDescramblerBridge.close()は未生成handleを生成せず、実close失敗を伝播し、閉鎖開始後のsetKeyToken/addPid/removePidと再利用を拒否する。CAS全体のclose失敗でも既存所有を残し、TunerControllerの同じexecutorからclose再試行を可能にする。

MediaCas Session/Plugin adapterは公開close()が返す例外をそのままCasControllerへ伝播する。CAT由来EMMだけのsystemは既存system台帳にpluginのみを所有し、processEmmにSession生成を要求しない。同systemにPROGRAM/ESのECM bindingが現れた時点で同じpluginから対応条件ごとのSessionを開く。個別ECMがなくなればそのSessionとDescramblerを閉じ、CATだけ残る場合はpluginを保持する。openSession失敗時も同じ台帳で退役・解放する。rollback close失敗は元のsession-open失敗へ添え、成功するまでpluginのownerを除去しない。Framework内部で握り潰され公開APIへ返らない失敗までTISが検出できるとは扱わない。

ES PIDの物理所有はsession専用Descramblerごとに管理する。addPid成功済みのPIDだけを当該sessionのdescramblerPidsへ記録し、binding消滅後のremovePid成功またはDescrambler close成功で除去する。descramblerPidsとactive PID集合の差が未解放PIDであり、別のpending集合を持たない。解放失敗は診断を残して所有を保持し、次のmetadata更新・clearで再試行する。退役sessionの解放が終わるまで、同じPIDを新sessionへ移さない。

### MediaCas無効化後の終了

MediaCas instanceが再利用不能になった場合の終了は、そのinstanceを所有するTISの責務とする。AOSP `MediaCas` は通信失敗時、またAndroid 15のtyped `openSession()`でAIDLの`ServiceSpecificException`を受けた場合に内部接続を消去して`IllegalStateException`を返す。以後の`Session.close()`もFramework内の状態検査で失敗し、CAS pluginへ到達しない。この状態を個別session closeの再試行で回復可能とは扱わない。

MediaCas adapterは、実際のFramework呼出しから返ったinstance無効を示す`IllegalStateException`を、同じMediaCasと全Session adapterで共有する不可逆な無効状態へ記録する。CAS固有statusを表す`MediaCasStateException`は同じ例外階層でも区別し、単独sessionの閉鎖、入力不正、未契約、一時的な資源不足、Descrambler操作失敗からMediaCas全体の無効化を推測しない。例外messageの文字列分類やFramework内部fieldのreflectionは使わない。元の例外は失敗として伝播し、無効化の記録後は当該instanceへの通常操作を呼ばない。`MediaCas.close()`は終了処理として引き続き呼び出せる。

CasControllerはplugin-level private data、session生成、session private data、ECM、EMM、個別session closeの各境界で無効化を検出し、同じpluginと全sessionを退役させて配送indexを失効させる。無効化を検出したmetadata更新で新plugin/sessionへ再試行せず、失敗を返す。ECM/EMM配送で検出した場合もTunerControllerの既存executorでCAS解放、ECM/EMM filter停止、再生停止、利用不能通知を全件試行する。PMTは後続の正規metadata更新用に維持する。別CasControllerの所有へ作用させない。

無効化後の後処理では、当該pluginの全sessionに対応する既存Descramblerをcloseしてtoken/PID参照を解消し、その完了後に`MediaCas.close()`を呼ぶ。既に成功した個別session closeは繰り返さず、無効instanceの未閉鎖Sessionにもcloseを再投入しない。通常解放中に無効化を検出した場合も、残りの個別session close成功を待たずこの経路へ移る。Descrambler閉鎖は全件試行し、失敗した資源の所有は保持する。全Descramblerの閉鎖とMediaCas.closeが完了するまで新しい接続を作らず、後続cleanupでは未完了の処理だけを再試行する。

MediaCas.closeの完了はFramework側の後処理完了を表し、無効化した個別sessionのclose成功、到達していないplugin releaseの成功、または鍵失効の確認へ読み替えない。TRM登録済みのr52接続では同メソッドによる登録解除を含む。鍵の失効と後着更新の排除は`../cas_plugin/DESIGN_JA.md`の所有契約に従い、TISから鍵状態を操作しない。元の操作失敗と無効化の診断を残し、後処理失敗は追加の失敗として保持する。終了完了後の再接続は後続の正規metadata更新または再選局で行い、無効instanceや旧tokenを再利用しない。TRM回収通知は別の終了理由として後述の契約に従う。

この契約は現行の診断用MediaCas接続にも適用する。確認対象は、各MediaCas操作での無効化、複数sessionの一括退役、session close中の無効化、Descrambler/MediaCas close失敗と再試行、CAS固有状態例外の非誤分類、ECM/EMM停止と再生停止、終了完了後の再接続とする。根拠は[AOSP Android 15 MediaCas](https://android.googlesource.com/platform/frameworks/base/+/android-15.0.0_r1/media/java/android/media/MediaCas.java)の状態検査、例外処理、closeによるTRM登録解除である。

### r52のMediaCas資源回収

r52でB25/B1の実復号を有効化するlive TIS接続では、service Context、同じ受信contextのframework由来TvInputService session ID、LIVE priority、EventListenerを指定するMediaCas constructorを使用し、TRM管理へ接続する。setup scan、boot EPG sync、background maintenanceではMediaCasを構築しない。アプリ独自IDをframework session IDとして捏造せず、登録失敗時に `MediaCas(caSystemId)` へ切り替えない。

session生成には `openSession(SESSION_USAGE_LIVE, SCRAMBLING_MODE_MULTI2)` を使う。採用AOSPで生成sessionがMediaCasのTRM管理対象に記録されることを結合確認する。引数なしopenSessionをpluginが提供するABI契約と、TISがTRM管理用に選ぶ呼出しは別の判断とする。Contextを渡さない診断用 `MediaCas(caSystemId)` / 引数なしopenSession経路を製品の受信contextから使用しない。診断用経路の検証をこのr52接続の検証へ読み替えない。

Framework/TRMへのsession数通知方針とbackend枯渇時の結果は`../cas_plugin/DESIGN_JA.md` §3.1を正とする。TISがpluginごとの空き数を集約してTRMへ通知する経路や、独自の容量調停器を追加しない。

初期容量の反映前にsessionを要求しないため、B25/B1の接続開始は次の順序にする。CAS側が固定上限のない構成でも初期通知を行うため、TISへ容量値や有限/無制限の判定表を持ち込まない。

1. 既存controllerのplugin所有台帳で、その接続を初期化中として所有し、受信generationと正の有限な初期化予算から`SystemClock.elapsedRealtime()`基準の期限を一度だけ確定する。TRM serviceを取得できない場合は開始に失敗する。MediaCasの構築完了だけではsession生成を許可しない。
2. EventListenerを指定したMediaCas構築を、そのlistenerに指定する既存HandlerのLooperへpostする。構築中に同Looperのevent処理へ制御を戻さず、構築結果をcontrollerへpostしてから初期化taskを終える。plugin生成中のstatus eventはconstructor内のTRM登録完了後に処理される。構築後のlistener登録を使わず、constructor直後の同じtaskでopenSessionへ進まない。
3. AOSP MediaCasは`PLUGIN_STATUS_SESSION_NUMBER_CHANGED`を処理すると、`updateCasInfo()`が正常に戻った後に`EventListener.onPluginStatusUpdate()`を呼ぶ。このcallbackは、通知元instance・status・argを既存controller executorへpostして戻る。controllerは、所有中の同じinstance・有効な受信generation・初期化中・期限内・正の容量通知という条件がすべて成立した場合だけ、接続を利用可能にして期限処理を解除し、session生成の続きを一度再開する。再開時には現在のmetadataから必要sessionを再確認する。別status、重複通知、旧instanceの通知で重複openを起こさない。
4. callbackとcontrollerのどちらも、通知待ちでHandler Looperやcontroller executorを同期waitしない。初期通知の処理完了まで、当該pluginのopenSession、session用Descrambler生成、ECM配送indexの公開へ進まない。期限処理は既存Handlerからcontrollerへpostし、controllerで同じownerが初期化中であることと現在の単調時計を確認する。callback再開時にも期限を検査し、遅延したtimerだけに期限判定を任せない。

期限切れ、非正の容量通知、構築・TRM登録失敗、再選局・取消し・資源喪失・closeでは初期化中の接続を失敗または退役へ確定し、待機の続きと期限処理を無効化する。作成済みMediaCasは既存の退役資源cleanupで閉じ、close失敗時は所有を保持する。失効後に構築結果が届いた場合も、そのinstanceをcleanupへ渡し、所有なしで捨てたりsession生成へ進めたりしない。期限後の通知で接続を復活させず、後続metadataや重複通知で期限を延長しない。無通知を無制限とみなす処理、引数なしMediaCasへのfallback、即時再試行loopを追加しない。初期化予算の未設定・0・無期限はr52接続の成立条件を満たさない。待機状態と再開処理は既存plugin所有へ含め、別の容量台帳・待機queue・専用workerを作らない。

容量の反映自体はAOSP MediaCasが所有し、TISの`onPluginStatusUpdate()`から`updateCasInfo()`を重複呼出ししない。根拠は[AOSP MediaCas](https://android.googlesource.com/platform/frameworks/base/+/android-15.0.0_r1/media/java/android/media/MediaCas.java)のstatus処理順序と、[TunerResourceManager](https://android.googlesource.com/platform/frameworks/base/+/android-15.0.0_r1/media/java/android/media/tv/tunerresourcemanager/TunerResourceManager.java)の初回session要求前に容量を更新する契約とする。通知にCAS鍵素材を含めない。

FrameworkはTRM管理対象sessionを先にcloseしてから `EventListener.onResourceLost(mediaCas)` を通知する。通知を受けたTISは次の手順を行う。

1. 通知元MediaCasのinstanceを所有中のpluginと照合する。退役済みinstanceの遅延通知を、同一CA system IDの新pluginへ適用しない。
2. 対象受信generationとECM/EMM配送を失効させ、受信contextの再生・ECM/EMM filterを停止し、利用不能を通知する。CasControllerの既存所有台帳で回収対象pluginと全sessionを退役させ、旧sessionのprivate data更新・ECM・再利用を拒否する。新session生成との競合がある場合も当該plugin全体を退役させる。
3. MediaCas回収はTuner Descramblerの閉鎖を意味しないため、対象pluginに対応する既存Descramblerをcloseしてtoken/PID参照を解消する。既にcloseされたMediaCas sessionを再closeせず、先行VOID成功をこの後処理の条件にしない。Tuner回収とも競合した場合は冪等なDescrambler closeで閉鎖を確認する。閉鎖失敗時は所有を保持して再試行する。
4. Descramblerの閉鎖後、MediaCas.close()でpluginを退役させ、TRM登録を解放する。回収と競合して作られたsessionもpluginの寿命終了へ含め、閉鎖済みと推測して再利用しない。同じ受信contextの他pluginは通常の解放手順で閉じる。別CasControllerの所有には作用させない。

通知を既存controller executorへ渡す際は、MediaCas callbackとcontroller間に相互の同期待ちを作らない。再試行には既存の退役資源所有とcleanup経路を使い、専用の回収queueや別の資源管理器は作らない。終了済みgenerationのmetadataでCASを自動再取得せず、旧所有の解放後に新たに受理した受信開始から確立する。鍵のrevoke確定点と通知前の鍵参照拒否は `../cas_plugin/DESIGN_JA.md` §13を正とする。

r52の結合確認には、TRM登録とtyped sessionの管理、初期statusの処理を遅らせた場合のopenSession未呼出し、通知後の再開一回、無通知・期限切れ・非正容量・TRM不在の失敗、待機中の再選局・closeと遅延通知の排除、固定上限のない構成の初期通知、MediaCas回収通知前の鍵失効、通知後の配送停止、閉鎖済みsessionを再closeしないこと、Descrambler close失敗の再試行、通常close/Tuner回収との競合、旧pluginの遅延通知、別受信contextの継続を含める。実復号を有効化する前にこの経路を成立させる。

## Tuner SDK API 呼び出し

`openDescrambler()`、`setKeyToken()`、`addPid()`、`removePid()` は reflection を使わず、対象 build の system/privileged API として直接呼ぶ。本製品buildはこれらのAPIを提供するplatformと一体で構成することを恒久的なintegration prerequisiteとし、欠くbuildを本製品構成として成立させない。runtimeでreflection、代替API、HAL binder直呼びへfallbackしてこの前提を回避しない。

## 再生経路

製品ライブAVのアーキテクチャは、`../開発規則.md` のproduct-level invariantどおり **clear-memory / non-passthrough** のAOSP Tuner標準経路に固定する。TISはTuner media filterが返す各`MediaEvent`について`getLinearBlock()`と`getOffset()` / `getDataLength()`で示された有効rangeを、そのまま`MediaCodec.CONFIGURE_FLAG_USE_BLOCK_MODEL`の`QueueRequest.setLinearBlock()`へ渡す。AOSP Tuner Frameworkが同じnon-passthrough media filterについてデータ形式をESまたはpartial ESとしつつ`MediaEvent.getLinearBlock()`を直接MediaCodecへqueueする利用フローを規定しているため、TISは`MediaEvent`境界の上にcodec別access-unit parser、AU再構成、PES再解析を追加しない。

TISはMPEG-2 Video / H.264 / HEVC / AAC / MPEG audioのstart code、NAL、slice、ADTS frame、MPEG audio frameを通常入力経路で再解析してqueue境界を作らない。`MediaEvent`がpartial ESを含み得ることはTuner→MediaCodec境界の契約として受け入れ、`BUFFER_FLAG_PARTIAL_FRAME`の手動付与、TIS所有`LinearBlock`への再構成、ES全体またはAU単位のcopyを標準経路にしない。対象decoder/device profileがこのAOSP direct-input契約を満たさない場合は、その組合せをplayback capability qualificationで非対応にする。runtimeでcodec parser/reassemblerへfallbackしてAOSPの責務境界を複製しない。

各`MediaEvent`のtimestamp metadataはevent単位で透過的に扱う。producerが`MediaEvent`へ設定するPTSのpresence/value、明示PTSの適用先、PTS-sparse時のassociation、fallback禁止条件、成功対応profileの成立条件は `../TUNER_HAL_DESIGN_JA.md` の「clear non-passthrough MediaEvent presentation timestamp 契約」を唯一の正本とし、本書では再定義しない。

TISは同正本から受け取った`isPtsPresent()`をprovenanceとして扱い、queue可否やtimestamp validity flagへ読み替えない。non-empty `MediaEvent`ではproducerが提供した`getPts()`をrange検証して`PtsNormalizer`へ渡し、同じeventの`QueueRequest.setPresentationTimeUs()`へ設定する。`MediaEvent.getOffset()`をPTS適用位置またはPES header位置と解釈せず、TIS側で0、直前PTS、PCR、wallclock、frame rate、sample rate等からtimestampを生成したり、別event/codec AUへ再関連付けしたりしない。

TIS側の最低試験は、HAL正本が生成した各timestamp/provenance組を変更せずqueueすること、`isPtsPresent()==false`だけを理由にdrop/fatalしないこと、TIS側にtimestamp推測・AU/PES再解析fallbackがないこと、および33-bit wrap前後を`PtsNormalizer`が正しく扱うことを固定する。HAL producer側のPTS生成・association試験は `../TUNER_HAL_DESIGN_JA.md` の最低テストを正とする。

`PlaybackPipeline` はplayback generationごとに1個の`PtsEpochCoordinator`と、active compressed trackごとの`PtsNormalizer`を持つ。これはcodec framingやAU identityを所有せず、**producer contractで有効な`getPts()`を持つ全non-empty `MediaEvent`のtimestamp変換だけ**を担当する。`PtsNormalizer`の`rawPrev` / `extendedPrev`はtrack別とし、33-bit wrap epochだけをgeneration内で共有する。`M = 2^33`、`H = 2^32`、`signedDelta(rawNew, rawRef) = ((rawNew - rawRef + H) mod M) - H`を`[-H, H-1]`の差とし、半周期差は`-H`に固定する。generationで最初のproducer-authoritative `getPts()`を共通extended seed `H`へ置き、後から開始または置換されるtrackはそのtrackで最初のproducer-authoritative `getPts()`をcurrent coordinator referenceに対してsigned-moduloで同じepochへjoinする。seed済みtrackはtrack-localにunwrapする。`isPtsPresent()==false`でも`getPts()`は通常どおりcoordinator / normalizerへ入力し、provenance bit自体はunwrap状態やqueue可否を変更しない。PTS deltaの大小、通常wrap、presentation-order reorderだけから独自discontinuityを推定しない。

plain `Filter.flush()`はAOSP契約どおりfilterが生成済みで未消費のdataをclearする入力側操作とし、未queue `MediaEvent` / `LinearBlock`と対応claimだけを破棄する。plain flushだけでは`PtsEpochCoordinator`、seed済み`PtsNormalizer`、decoder、MediaSync、AudioTrack、playback generationをresetしない。decoder再生成、AudioTrack切替 / 再生成、audio route変更、Surface変更、またはcodec / PID / track graph変更を伴うretune・track切替は、[音声PIDのみの切替](#音声pidのみの切替)の例外を除き、後段のlifecycle契約どおりfull playback generation resetとし、coordinatorと全normalizerを新seedから開始する。filterのstop/reconfigure/restartに伴う`RestartEvent`は旧configuration eventを捨てるevent-validity境界であり、Codec構成前でplayback graphが変わらない場合はそれ単独ではgeneration resetにしない。構成済みCodecでは後述の「圧縮AVの入力欠落」に従いfull generationを再生成する。任意のPTS jump検出器としては使わない。

`MediaEvent.getOffset()` / `getDataLength()`は`long`のまま境界検査し、`offsetLong >= 0`、`dataLengthLong > 0`、`offsetLong <= Int.MAX_VALUE`、`dataLengthLong <= Int.MAX_VALUE`を先に満たすことを要求する。次に`offsetLong + dataLengthLong`をchecked additionで算出して`long` overflowを拒否し、`LinearBlock`のqueue可能range / capacity以下であることを確認する。すべて満たした後だけ`Math.toIntExact()`相当でoffset / sizeを`int`へnarrowし、`QueueRequest.setLinearBlock()`へ渡す。implicit cast、truncate、narrow後のoverflow検査は禁止する。`getLinearBlock()`がnull、block model configureまたはQueueRequestが利用不能、range / narrowing検査違反、decoderがAOSP direct-input契約を満たさない場合は成功を偽装せず型付き診断へ落とし、当該playback profileを成功対応として表明しない。

source `MediaEvent` / `LinearBlock`は、`QueueRequest.queue()`成功後も同じdecoderの入力indexに結び付けて保持し、そのindexの次の`onInputBufferAvailable`またはdecoder解放成功後に一度だけrelease/recycleする。Android 15のFrameworkによるC2Buffer複製は元MediaEventのdestroy通知の寿命を継承しないため、queue成功だけではHALのイベント専用DMA-BUF領域の解放を許さない。queue失敗・未投入の破棄は即時返却し、構成前の古いイベントを破棄した場合は既存のstartup入力損失診断に記録する。TISはCodec入力用のES payloadを`LinearBlock.map()`から`ByteArray`、別`LinearBlock`、通常ByteBuffer input modelへ複製しない。header / MediaFormat確定のためのread-only参照と有限な構成入力取得は起動契約に従い、AAC補助解析の一時コピーは[同一PIDの二重音声判定](#同一pidの二重音声判定)に従う。

secure-memory handle、tunneled playback、platform passthroughは本製品が提供しない恒久的なplayback capabilityであり、時点依存の一時除外ではない。TISはsecure `MediaEvent`をclear-memoryへcopyできると仮定せず、その経路をadvertiseしない。r52のCAS対応もdescramble後のclear ESをこのdirect non-passthrough経路へ接続できるサービスだけをライブ視聴成功対象とする。

デコード後のA/V同期とSurface提示はAndroid標準`MediaSync`だけを使用する。decoder output の `BufferInfo.presentationTimeUs` をMediaSyncへ渡すmedia timeの正本とする。video decoder出力は`MediaSync.setSurface(sessionSurface)`後の`createInputSurface()`へ接続し、output timestampをMediaSyncへ渡す。audio decoder出力PCMは`MediaSync.queueAudio()`へpresentation time付きで渡し、`MediaSync.Callback.onAudioBufferConsumed()`を受けるまでaudio output bufferの所有権を保持する。独自media clock、PCR→wallclock変換、独自future render / late drop schedulerを設けない。

入力障害通知後のDecoder資源回収も既存Pipeline停止が所有する。Decoderから重複closeせず、MediaSync解放失敗時のCodec・投入済みsample保持を迂回しない。

MediaCodecの入力可能callbackは、playback ownerがFilterの複数イベントを処理中にも到着し得る。Codec callback threadは入力indexだけをthread-safeに引き渡し、Codec callback処理自体とDecoderの状態更新は既存playback ownerだけで行う。Ownerは各MediaEventの予算判定に入る前に受信済み入力indexを消費し、Codecが返却したindexに紐づく旧MediaEvent/LinearBlockを解放してpending入力をdrainする。Filter callbackの1バッチ終了までCodec入力返却の通知を待たせて人工的な48件飽和を起こさず、MPEG-2 48件上限などの実メモリ保護とcodec世代照合を維持する。映像の`QueueRequest.queue()`は既存の映像出力workerで実行し、native待機が共通playback owner上の音声消費callback・制御を停止させない。decoderごとの投入中呼出しは1件とし、それ以外は既存pendingSamplesに保持する。この1件は同期呼出しの直列性を保つための実行状態であり、新しい入力容量ではない。投入中sampleも既存pending件数・byte予算に含める。音声のCodec投入は従来のowner上で実行する。追加worker、payloadコピー、別の入力queue、容量上限の引上げは行わない。

映像入力workerはnative呼出しと完了結果だけを扱い、入力所有・進捗・再生開始・失敗処理はplayback ownerへ戻す。native投入の完了前に入力index返却callbackが届いても、元MediaEventを解放しない。完了結果をownerが取り込んでからindex返却を処理する。成功入力は従来どおりindex返却またはCodec解放まで保持し、投入失敗・worker配送拒否・停止で未実行となった入力は一度だけ返却する。後着完了はgenerationとCodec identityを照合し、停止済み世代の再生開始や次の入力投入へ使わない。

Codec構成前のAV overflowの局所flushでは、既存playback ownerがflushを開始する時点で当該Filterの入力identityを閉じる。既にdecoderで保持する未queue入力に加え、ownerで待機する旧MediaEvent/RestartEventも失効させる。overflow通知後・owner実行前の受理分もflush前の入力として破棄し、flush実行中のMediaEventはdecodeせず個別に解放する。flush成功後だけ新identityで受付を再開し、失敗時は既存診断を通知して受付を閉じたままにする。新しい有効sampleをdecoderの保留queueに受理するまでの重複OVERFLOWだけを集約し、構成前でも新しい入力を受理した後のOVERFLOWは再びprobe・保留入力を破棄してflushする。別Filterの入力、decoder/MediaSync/AudioTrack、playback generationは変更しない。PESのFMQ read通知とは異なり、個別所有するMediaEventの破棄であるため、捨てた通知に対応する未読PES bytesを後続readへ持ち越す経路は作らない。

圧縮AVの入力欠落（現行FilterのOVERFLOW / RestartEvent、ownerのcallback受付拒否、構成済みdecoderのsample拒否）では、構成済みCodecの参照pictureを保持したままFilter.flushだけで配送を再開しない。PlaybackPipelineが旧generation、Filter、Codec、MediaSyncを停止・解放し、後掲「再生障害後の再開判断と予約」に従ってSessionへ通知する。構成前だけは保留入力・構成probeとFilter.flushの局所回収を維持する。AU解析、random-access構文判定、PTS補間は追加しない。

Codec入力欠落後の再生成は、旧generationの停止・解放を一度だけ実施し、その完了後は再生開始入口で重複停止せずに新generationを作る。停止未完了時は再生成を拒否する。CAS事実未確定の通知は再生中の資源が存在するときだけ停止し、同じ未確定状態の繰り返しで未起動の再生世代を進めない。

AV callbackの未処理permitはpayload KiB切上げとcallback 1枠・event各1枠の予約から算出する。ただし合法な単一eventのpayloadが16MiB以下の場合は共有16,384枠で予約を上限化し、最大近傍からちょうど16MiBまで受付枠数が逆転せず単調非減少になるようにする。単一eventのpayloadが16MiBを超える場合と複数eventの予約はこの上限化を適用せず、上限超過を受付拒否する。MediaEventは実dataLengthを共有予算と比較し、単一または複数eventのpayload予約が収まらない場合は容量拒否として入力寿命を閉じる。制限はAOSP要請値ではなく製品の有界メモリ保護であり、AOSPが最大イベントの受理を義務付けたという意味ではない。

映像decoderのowner受付過負荷期限、decoder内queueの過負荷期限、header取得上限による構成不能は、既存の映像decoder失敗と同じ停止入口へ接続する。再生不能通知だけでdecoderを閉じてFilterを残さず、既存stopで世代失効・Filter参照解除/close・待機callback回収・decoder解放を行う。音声側も停止完了をSessionへ通知し、audio-onlyの終了またはvideo-onlyの再開判断は後掲の統一方針に従う。

再生世代の終了では、入力Filter停止とcallback失効後、未実行の映像出力投入を非描画返却へ切り替え、未実行の映像入力投入を取り消し、実行中のnative入力・出力呼出しをflushで起こして完了を待つ。その間はMediaSyncをpauseせず、完了後にpause・flush・出力切断・releaseしてから、保持PCM出力を返却しCodecを停止・解放する。MediaSyncの入力バッファ返却待ちをCodec停止より先に解除し、借用PCMを消費中のままCodecへ返さない。flushまたは切断が失敗してもreleaseを試行し、成功時は同じMediaSyncに属する前段の解放義務を完了する。release失敗時は既存ResourceCleanupに解放義務を保持し、PCM・Codec・入力Surface・AudioTrackの解放へ進まない。後続の同じownerでのcleanup再試行がMediaSync releaseを完了した後にのみ、残る停止処理を続ける。入力・出力の待機が既存の制御期限を超えた場合はMediaSync、Codec、投入中sampleの参照を保持して停止失敗を伝播し、後続停止で回収を再試行する。独立した停止workerや待機期限延長は追加しない。

### MediaSync Framework-private final-output observation

stock Android 15 / LineageOS 22.1 の `MediaSync` はvideo scheduling/dropをnative側で所有し、late frameをinputへ返すdrop分岐と、render対象frameをcurrent outputへattachして`queueBuffer()`する分岐を区別する。一方、公開Java APIにはそのfinal-output成功をvideo clientへ通知するcallbackがない。この不足だけを閉じたい製品構成では、対象LineageOS platformの`android.media.MediaSync`へ、既存public `MediaSync.Callback`とは別の `@hide OnFirstVideoFrameQueuedToOutputListener` と、arm識別子を同時に設定する `@hide setOnFirstVideoFrameQueuedToOutputListener(long armSequence, listener, handler)` 相当を任意に追加できる。Framework側は`armSequence`をTIF/TIS固有の意味を解釈しないopaque値として保持し、listener eventは`MediaSync` instanceと成功判定時に固定した`armSequence`を返す。TISのbuildと起動はこの追加APIを要求せず、public SDK、`@SystemApi`、`@TestApi`、Tuner AIDL/VINTFも変更しない。

availabilityをarmするたびに、`PlaybackPipeline`はimmutableな`AvailabilityArm`を作り、そのMediaSync instance専用の正の64-bit `armSequence`を1から単調増加で割り当てる。同じMediaSync instanceの寿命中は過去の`armSequence`を再利用しない。別MediaSync instanceではinstance identityとplayback generationが別の失効境界になるため、arm sequenceのglobal/session namespace、乱数nonce、live/retired token集合、collision checkは設けない。native MediaSyncはcurrent armの`armSequence`を保持するだけでavailability semanticsを解釈しない。arm中にvideo bufferがlate-drop分岐を通過し、current `mOutput`へのattachと`queueBuffer()`がともに成功した時点で、その**成功を判定したarmの`armSequence`をevent payloadへ固定してから**armを解除する。late-drop、attach失敗、queue失敗、output abandonment、inputへ返したbufferではeventを生成せず、arm状態も消費しない。re-arm後に旧eventのJava配送が遅延しても、event payloadのsequenceは生成時の旧armから書き換えない。64-bit sequence exhaustion／wrapを実運用上の回復経路として設計せず、これを理由に暗号乱数、永続retired集合、MediaSync再生成などの追加runtime recoveryを設けない。常時すべてのrender成功を通知せず、TISが必要な`AvailabilityArm`だけをarm/re-armする。

TISは**各accepted `onTune(Uri)`ごと**に新しいvideo availability obligationを生成する。videoを持つtuneではcurrent waiting armを取消してfresh `AvailabilityArm`を割り当て、各accepted `onTune(Uri)`ではcurrent waiting armを取消し、TIS playback graphを終了して新しいplayback generationと新MediaSync instanceのinitial `AvailabilityArm`を作る。TISはchannel同一性、frontend lock状態、pipeline healthを根拠に`Tuner.tune(settings)`の発行またはplayback generation再生成を省略しない。同一の正規化settingsで既存物理lockを安全に継続できる場合にbackend retuneを省略する判断は、frontend stateを所有するTuner HALだけが行う。当該tune受理後の新generationとfresh armに対し、Exactではcurrent final-output成功、Compatibilityではarm後のcurrent Codec入力Surface描画を根拠に、そのtuneの`notifyVideoAvailable()` obligationを満たす。audio-only serviceは既存契約どおり映像availabilityを偽装せず`notifyVideoUnavailable(VIDEO_UNAVAILABLE_REASON_AUDIO_ONLY)`で閉じる。Exactのcallback eventはMediaSync instance、playback generation、event payloadの`armSequence`を同executor上で照合し、sequenceがcurrent `waitingAvailabilityArm.armSequence`と一致し、current `sessionSurface`が有効、視聴制限でblockされておらず、同generationの`MEDIASYNC_ERROR_SURFACE_FAIL`がない場合だけ`notifyVideoAvailable()`を呼ぶ。受理またはarm取消し後はcurrent waiting armを無効化する。一度availableになった後、`VIDEO_UNAVAILABLE_REASON_BUFFERING`等のrecoverable unavailableへ遷移し**同じMediaSync instance/generationを維持して復旧する場合**もfresh armでre-armし、Exactではre-arm前の旧armで生成済みだった遅延eventをarm sequence不一致で破棄し、COMPATではTISがarm時刻より前に受信済みのcallbackを破棄する。fresh arm後のmodeに対応するcallbackだけで再びavailableへ遷移する。generation teardownを伴うunavailableは新MediaSync instanceのinitial armで閉じる。これによりper-`onTune()` obligationは常に新playback generationで閉じる。`available -> recoverable unavailable -> available`で同じMediaSync instance/generationを維持するre-armは、同一accepted tune内の一時的復旧だけに限定する。

Exact modeのcallbackは物理display/compositorへのpresent fence完了を意味せず、video scheduling/drop ownerであるMediaSyncがrender対象を選択しcurrent final outputへのqueueを成功させたことだけをcommitする。Exact modeでは`MediaCodec.OnFrameRenderedListener`、`MediaSync.getTimestamp()`、playback clock進行をavailability commitへ使用しない。native内部mutexを保持したままJavaへreentrant callせず、成功時に固定した`armSequence`を保持したままJNI/Java handlerへ非同期配送する。release済み、旧generation、旧MediaSync instance、またはTISのcurrent waiting armとarm sequenceが一致しない遅延eventはstate更新に使わない。

このcallbackは任意のplatform-private contractであり、TISはlistener型とsetterをruntime reflectionで解決する。利用できる場合は`MEDIA_SYNC_FINAL_OUTPUT_EXACT`として最終output queue成功を根拠にavailableを通知し、同じowner/generationのone-shotを再armして継続watchdogを更新する。不存在・解決失敗・登録失敗の場合は`MEDIA_CODEC_TO_MEDIASYNC_INPUT_COMPAT`へ移り、current CodecからMediaSync入力Surfaceへの公開OnFrameRenderedListenerを初回availableの近似根拠にする。COMPATは最終output queue/present成功の証明ではなく、診断にmodeを残す。両modeでcurrent generation、fresh arm、current Surface有効性、視聴制限とMediaSync Surface errorを検査する。COMPATはcallback入口で取得する単調時計の受信時刻をarm時刻と比較し、arm前に受信済みのcallbackを拒否する。中間SurfaceへのCCodec通知はrender要求のPTSを時刻引数に返す場合があるため、その引数を`System.nanoTime()`と比較しない。同じgeneration内でnativeからJavaへの配送自体がre-arm後まで遅れた通知の厳密な識別はCOMPATでは表明せず、各accepted tuneでは新generationとCodec identityで旧通知を拒否する。COMPATは最終出力の厳密な継続watchdogを開始しない。Exactからの降格では既存watchdogを取消し、実行待ちのwatchdogもcurrent modeがExactである場合だけ停止判断を行う。初回期限はmodeに対応するcallbackが届かない失敗とし、観測不能だけで正常再生を必ず停止させない。

## EIT と TvProvider

releaseごとのEIT収集範囲、短期補完、長期・他service・予約/追従利用の境界は、tv直下の`開発規則.md`を唯一の正本とする。本書はそのscopeを再定義せず、TIS runtimeにおけるfilter起動・停止、Programs書き込み契機、retry、現在番組解決、視聴セッション利用だけを定義する。`internal_provider_data` のfield集合・canonical encode・保存禁止項目は `arib_si_engine_rs/DESIGN_JA.md`、TvProvider標準列へ投影する項目と条件は `ARIB_SI_EPG_TvProvider投影方針.md` を正とし、本書では再掲しない。

TvProvider標準列への投影判断は tv 直下の `ARIB_SI_EPG_TvProvider投影方針.md` を正とする。`internal_provider_data` の schema、canonical encode、保存上限、parser/descriptor診断schemaは `arib_si_engine_rs/DESIGN_JA.md` と Rust serde 構造体を正とする。本書はTIS runtimeにおける取得、policy算出、書き込み契機、retry、現在番組解決、視聴セッションでの利用だけを定義する。

### 複数table instance収集と停止

複数のtable instanceを包括的・継続的に取得する必要がある操作では、TISは`TableInfo repeat=true`を使用する。Tuner HALに未知の全instance集合の列挙や終端推測を要求しない。

PMT本文を受信する前にPMT section filterを開くbootstrapだけは、`NativeAribSiParser.pmtPidsForSectionFilters()` を使用してよい。同入口は `arib_si_engine_rs/DESIGN_JA.md` が定めるcontrol snapshotのtyped投影であり、返却PIDをchannel identity、ServiceKey、登録可否、EPG公開可否、CAS判断、live playback可否へ使用してはならない。通常の意味判断とpublicationは同じnative transactionから得るbulk snapshotを正とし、bootstrap PID取得失敗を「PMTなし」の正常状態へ丸めない。setup scanは対象局が未確定のためPATの全PMT PIDを取得する。巡回局が固定された同期では、PATまたはSDTが届いた時点のcollection snapshotから対象ServiceKeyに対応するPMTだけを開く。PATとSDTのいずれが先に届いても、対象外のPMTは同期用Filterの枠を消費しない。

TISは`SiCollectionRequirements`で操作目的に応じた必要集合を作り、同一bulkのscope別table完成状態とEIT instance状態で判定する。global discoveryStageを操作完了の代理にしない。

| 操作 | 対象集合と必要instance | 更新・終了条件 |
|---|---|---|
| setup / explicit rescan | 同じcandidateのSDT actualに属する現在観測サービス。profileの必須SI集合のうち対象transportのSDT/NIT、対象サービスのPMT、およびPAT・profile必須補完表。EITは初期channel登録の必須にしない | 収集中のサービス追加・消失で集合を更新し安定待ちをやり直す。最短2秒かつ集合・完成状態が1.2秒安定し全必要instanceが完成すれば終了。登録可能な部分集合の安定による終了はSTABLE_PARTIALとする |

setup/rescanの登録可否は現在TSのサービスの`ServiceSemanticFacts.missing_components`により評価する。BS/CS110のSDT-other/NIT-otherの未受信はcollection全体の`table_requirements`と不完全診断へ残すが、現在TSのPAT・NIT actual・SDT actual・当該PMT/PCR/codec/SMDが独立に成立したサービスの`registrationReady`だけをfalseにしない。全collectionの完成要件を緩和せず、安定した登録可能な部分集合は既存の`STABLE_PARTIAL`条件で処理する。
| boot EPG sync / background maintenance | 開始時に問い合わせた既存channelのServiceKeyをfrequency/deliverySystem/selector/satelliteBandの物理候補ごとに固定する。現在のSDT actualの各ServiceKeyの送出フラグに従い、p/f actualと基本scheduleの先頭表の送出対象を待つ。送出有無が未確定の表も収集対象に残す。表示番号の違いで対象を落とさない | 対象の消失は未完成に残し、対象外サービスの到着で代用しない。EITを待たず安定部分終了せず、全必要instance完成または最大12秒で終了する。必要集合の完成とprovider transaction成功は別条件とする |
| live | 現在の選局世代のServiceKeyについてPSI/SI・EPG・CAの継続変化を監視する | 初回snapshotの完成を視聴中の更新監視の終了条件にしない。repeat=trueで監視を続け、選局変更・資源喪失・解放時に既存の終了処理でstopする。解析器の内部保持・表ごとの失効は`../arib_si_engine_rs/DESIGN_JA.md`を正とし、周期的なSI全消去で再生を停止しない |

live refreshは`LivePlaybackSnapshot`一つを取得し、その同じnative transactionから構成した`programs: ProgramPublishSnapshot`を含めてSessionが保持する。Program公開・rating・component/track・default component group・再生選択はその保持値だけを使い、処理途中に別bulkを再読しない。PMT filterは`pmtPids[currentServiceKey]`一件へ限定する。PAT/CAT等の共通SIとcurrent serviceのECM/EMMは既存scopeを維持する。CAS専用PIDのsectionはSI engineのadmission・SI更新通知を通さず、CasControllerへ直接渡す。不正・反復したSIは従来どおり有限予算へ算入する。

登録とliveで同じ`ServicePolicyEvaluator`および`TunerSelectionPolicy`の静的audio/video predicateを使う。`registrationReady`は許可service_type、current deliveryのSMD、PMT/PCR、codec signalingのresolved状態と対応種別、既存の識別・選局条件から決定し、CA descriptor解決状態は登録条件にしない。`caDescriptorsResolved`を独立した必須factとして判断結果へ渡し、`casDecisionReady = registrationReady && caDescriptorsResolved`、`clearLivePlaybackStaticallyEligible = casDecisionReady && !requiresCas`とする。CA未解決でも登録条件が揃えばchannel登録・EPG公開の候補にできるが、空metadataからclearを推測せずCAS処理・再生開始を抑止して旧再生を停止する。登録不適格時はEPG公開も抑止する。dynamic ECM/EMM PID集合はCAS判定を通った場合だけ採用し、不成立時は空集合へ置換して旧filterと配送を止める。PMTは判定更新に必要なので維持する。filter解放では配送sourceを先に失効させる一方、未解放artifactは既存handleのclosing状態で保持し、dynamic PID台帳はclose成功後だけ除去する。複数PIDやPMT/ECM/EMM群の途中失敗でも他の解放を試行する。失敗したPIDが再び必要になっても、旧handleの解放が成功するまで新handleを作らない。metadataとfilterの更新順序および失敗清掃は本書「CAS / descrambler の現行境界」の単一transactionに従う。CAS判断不成立時も空metadataと空ECM/EMM集合へ更新して再生を止め、caption終了・利用不能通知を省略しない。最初の失敗に後続失敗を添えて伝播する。free_ca_mode単独の診断は、構造が確定したPMTのCA有無を上書きしない。video付きserviceの未対応audioはvideo-onlyを許す。AVC descriptor不在は許容し、実SPSとの一致および実MediaCodec能力はlive configureで検証する。

現在番組がないことのauthorityはServiceKey全体のProgram key集合の空判定から導出しない。ARIB STD-B10 Annex 1.4.1に従い、current p/f actualのsection 0が現在版で受信済み・構造安全・無矛盾であり、同sectionのeventが存在しない場合にrating resolverへ型付き`AUTHORITATIVE_EMPTY`を渡す。section 1にfollowing eventがある場合や、following sectionが未受信の場合でも、確定した空presentをProviderの旧current行で上書きしない。section 0の未受信・構造不正・同版矛盾は`UNCONFIRMED`として既存Provider fallbackを維持する。eventの有無には通常候補と公開除外event factsの双方を使い、不正eventを空presentへ読み替えない。authorityが確定した空presentならUNRATED/no-current identityへ進む。同sectionにeventを観測した場合は型付き`PresentObserved`へそのeventを渡し、時刻区間の有無に依存せずProviderより優先する。単一の`DEFINED`/`UNDEFINED_TIME` presentの受信済みrating descriptorは既存mapperで写像し、未対応・欠落ratingはUNRATEDとして扱う。`UNDEFINED_TIME`ではServiceKey/eventIdを保持するが、start/endは両方nullとし、時刻を推測した一時解除を許さない。複数presentまたは診断専用の不正eventだけの場合はUNRATED/no-current identityとし、古いProviderへ戻さない。全体の削除用key集合と削除区間の既存policyは独立して維持する。

有限走査の反復判定では、`AribSiEngine` の単一owner lockとnative parser state mutexのいずれについても、取得待ちをdeadline内のpoll入口に持ち込まない。`AribSiEngine` の通常APIは従来どおり単一ownerによるblocking直列化を維持する一方、有限scanの反復snapshot入口は外側owner lockが使用中なら待機せず「snapshot未取得」として扱う。外側owner lockを取得できた場合もnative parser state mutexが使用中なら待機せず同じ結果とする。同じcandidateの事実は未取得のまま保持し、残りdeadline以内だけpollを継続する。busyを空snapshotまたは未完成SIへ読み替えない。deadline到達後は新しい反復snapshotを開始せず、section filterを停止して入力を遮断した後も同じnon-blocking snapshot入口だけを使って最終snapshot取得を有限retryする。各試行は開始直前にdeadlineを確認し、deadlineと一致または超過していれば新しいsnapshot取得を開始しない。lock busy待ちは期限外へ持ち越さず、busy後にdeadlineへ到達した場合はsleepや次試行へ進まずscan失敗として伝播する。deadline直前に開始できた軽量projectionについてはRust projection→JNI DTO構築→Kotlin mappingの途中preemptionまでは契約せず、その試行自体がdeadline後に完了することは許容する。busyを空snapshotへ読み替えず、blocking lock待ちへ戻さない。単一owner・相互排他・通常APIのblocking semanticsは変更せず、別owner、cache、shadow state、別parser executorは追加しない。

有限走査では成功・timeout・cancel・例外のいずれでも、最終snapshotを使う前に全section filterをstop/closeして読取りcallbackを無効化する。setup scanで通常channelを新規insertする間は、`../ARIB_SI_EPG_TvProvider投影方針.md`が定義する初期可視性pending投影でstagingする。one-segは同投影正本が定義するnon-browsable / non-pending投影を用い、通常一覧への初期自動露出対象にしない。既存channel更新では初期可視性pending状態や確定済みのユーザー可視性を再scanで上書きしない。

scan全体の終端意味は`ScanResult.terminal: ScanTerminal`を単一正本とし、`COMPLETED / CANCELLED / RESOURCE_LOST / TUNE_REJECTED / INTERNAL_FAILURE`を型付きで保持する。cancel/resource-lostのbooleanやnullable failure文字列をcallerが組み合わせて終端意味を再構成してはならない。setup scanの候補選局またはBSのstream-ID探索の開始時にframework/HALが同期失敗を返した場合は`TUNE_REJECTED`として保持し、`ChannelScanManager`は`Completed`ではなく`Failed`へ遷移する。`SIGNAL_NO_SIGNAL` / `SIGNAL_LOST_LOCK`による候補単位の非受信とは区別する。

setup terminalが`COMPLETED`のときだけ、そのscanで正常に処理した初期可視性pending rowを、投影正本が定義する確定済み可視状態へcommitする。channel insert/updateまたはProgram publishのいずれかに失敗があれば、setup terminalを`INTERNAL_FAILURE`として後続候補を停止し、初期可視性finalizationをrollback側へ流す。前回process終了などでfinalizeされなかったpending rowは、次のsetupで同serviceを正常に再確認した場合にcommit候補へ復帰する。setupがcancel/resource-lost/tune-rejected/internal-failureで終端した場合は当該setupで新規insertしたrowだけをrollbackし、既存pending rowはhiddenのまま残す。可視化commit失敗時も当該setupの新規insert分だけをrollbackし、terminalを`INTERNAL_FAILURE`へ変換する。新規insertに成功した行IDは、後続SI/JNI処理およびProgram公開の前に、当該scanが所有するrollback集合へ直接引き渡す。upsert処理途中の例外も同じ集合でfinalizationする。具体的なTvProvider列値は`../ARIB_SI_EPG_TvProvider投影方針.md`を正とし、本書では再定義しない。

filter停止後はservice registration用の最終snapshotを一度だけ取得し、その同一snapshotからcomplete・registrationReady・terminal outcome・setup channel publish対象を導出する。terminal reasonがcancel/resource-lost/signal-unavailableの場合は最終snapshotで成功へ昇格させない。timeout系では最終snapshotにregistration-ready serviceがあればTIMEOUT_PARTIAL、なければINCOMPLETE_NO_REGISTRATION_READY_SERVICEへ双方向に再評価し、判定後に別のregistration snapshotを再読してpublish可否を変えてはならない。stop/close失敗は伝播し、収集完了成功に読み替えない。timeoutの部分成果から開始時のrequired ServiceKey全件を完了扱いしない。受信中に版・必要集合・完成状態が変われば同じsnapshotから再評価する。

## 字幕・文字スーパー表示の責務

ARIB 字幕と文字スーパーは TIS 側のcaption presentation pathで `libaribcaption` を使用する。PMTのdata componentから放送由来のservice kindを確定し、字幕はユーザー選択可能な`TvTrackInfo.TYPE_SUBTITLE`として通知して`onSetCaptionEnabled()` / `onSelectTrack()`へ接続する。文字スーパーは字幕とは独立したpresentation serviceとして保持し、同一ES/track stateへ畳み込まない。字幕と文字スーパーが同時に存在する場合は互いを排他にせず、独立overlay layerで同時表示可能にする。trackまたはpresentation serviceをadvertiseする場合は、対象ARIB PESをlibaribcaption C API経路で実際にdecode/renderできることを対応宣言条件に含める。

PMT `data_component_id=0x0008`は字幕と文字スーパーの共通値であり、それ自体をservice kind判定に使わない。`arib_si_engine_rs`がData Component Descriptorの`additional_arib_caption_info`を`DMF:4bit / reserved:2bit / Timing:2bit`として構造化した放送factを正とする。現行日本向けprofileでは`Timing=01`をprogram-synchronous caption、`Timing=00`をasynchronous superimpose、`Timing=10`をtime-synchronous superimposeとして扱い、`Timing=11`はreservedとして成功分類せず診断する。DMFはcaption/superimpose分類値ではなく表示modeであり、raw 4bitと受信時automatic-presentation等の導出factをservice kindとは別に保持する。固定byte値や`component_tag`範囲からTiming/DMFを推測しない。

caption management dataの`num_languages / language_tag / ISO_639_language_code / DMF / DC / Format / TCS / rollup_mode`等、TIF track discoveryとpresentation policyに必要な有限の管理fieldはTIS caption pathのRust JNI boundaryで構造化する。KotlinにSTD-B24のbinary parserを第二正本として持たず、字幕本文・DRCS・文字組版・renderingはlibaribcaptionへ委ねる。caption management dataのlanguage setを字幕/文字スーパー言語のSSOTとし、PMTのgeneric ISO639 descriptorを代用しない。STD-B24のgeneric syntaxとして`language_tag=0..7`は放送factとして保持できるが、現行ISDB-T/BS/CS110運用profileでplayableとしてadvertiseするのはTR-B14/TR-B15の同時最大2言語かつ現行JNIが選択可能な`language_tag=0/1`だけとする。parseできてもdecode/select不能な`language_tag=2..7`を`TvTrackInfo`としてadvertiseしない。management data更新でlanguage setが変化した場合は安定したtrack identityを維持できる範囲で`notifyTracksChanged()`を更新する。

字幕入力ごとのRust parserは、国内運用で1 PESに収まるリンクなしの管理データ1グループについて、CRC、データユニットループ長と1～2言語の構成を検証する。32 KiB以内の有効な管理PESペイロードを受信したバイト列のまま1件保持し、対応する字幕言語を公開する。通常字幕・文字スーパーとも、CRCが一致しないPESはデコーダーへ渡さない。最後の有効な管理データから、スリープを含む経過時間で3分を超えた場合は、後続PESがなくても表示・公開言語・旧管理情報を失効させる。Rustは3分を超える最初のミリ秒までの間隔を管理受理結果に含める。TISはその値を受信時刻に加え、端末を起こさないAlarmManagerのelapsed realtimeで期限を通知する。AV停止後も同じ字幕入力を再開する余地がある間は有効な管理と期限を保持する。期限に達した管理だけを破棄し、表示はその管理に対応する入力が選択中の場合だけ初期化する。同じ字幕入力で管理の再取得を待つ間は利用者の言語選択を字幕入力と管理言語IDだけで保持する。別入力の字幕が公開中でも、選択中の入力が同じ確定PMTに残る間は公開・描画の選択を解除し、管理再取得用の入力と利用者の選択意図を維持する。確定PMTで退役した入力は同じ公開IDで戻っても通常の選択に戻し、明示OFFでは選択意図を消去する。現行入力で確定した管理の受理・失効はAV停止後に通知が届いても公開に反映する。字幕本文は現行の再生世代で描画に配送し、トラック一覧を再評価しない。有効期間中は言語選択後に生成したdecoderへ管理PESを渡し、再送を待たず次の本文を受信時の書式で描画する。初期投入の想定外の失敗はデコーダー初期化失敗として扱い、途中状態を公開しない。入力の置換・連続性喪失・受信終了ではparserのresetまたは解放とともに破棄する。

字幕PESはprogram-synchronous経路として`TYPE_TS / SUBTYPE_PES`、字幕PID、ARIB利用設定の`streamId=0xBD`（`private_stream_1`）で取得し、独立PES dataの`data_identifier=0x80`を検証する。文字スーパーPESはasynchronous経路として同じAOSP PES filter APIを使うが、文字スーパーPID、`streamId=0xBF`（`private_stream_2`）、`data_identifier=0x81`を別契約として検証する。captionとsuperimposeを同じparser/filter pathへ流用しない。これらはTISが選ぶARIB利用設定であり、Tuner HALのPES capability・受理値域・wildcard契約は `../TUNER_HAL_DESIGN_JA.md` を正とし、本書では再掲しない。

字幕入力の有効性は、ControllerのPID索引が指す入力identityで決まる。入力構成は現サービスの確定PMTで照合し、同じPID・構成が復帰しても、索引から外れたidentityは復活しない。管理PESを持つparser・公開言語・期限はこのidentityに属する。再生ownerはSDK Filterと入力identityを組にして所有し、データ到着と容量拒否ではFilterと再生世代も照合する。Section側は確定PMTの照合で失効を確定し、SI更新は再生ownerを待たずに通知する。Sessionへ配送済みのPESと期限通知も利用前にidentityを検査する。

サービス登録条件が未充足の間はトラック一覧を空に保ち、字幕の有効設定を更新しても選択IDを公開しない。PMTの再評価で登録条件を失った場合も直ちに取り下げる。非null IDの選択は拒否し、選局確定後の字幕の明示解除はES情報の到着前から受理する。登録可能に戻ったら既存の選択意図を適用する。字幕選択は受付時点で直前の要求とトラックID・パーサー同一性を比較し、変更だけを字幕ownerの制御キューに投入する。公開IDが同じでもパーサーが変われば再結合する。

| 操作と入力の状態 | 論理上の確定点 | 再生ownerと資源回収 |
|---|---|---|
| 確定PMTが不変。候補のみ、開設中、稼働中、管理保持中のいずれでも同じ | PID・受信内容が直前と同じなら既存の照合を利用する。異なるPMTでも入力構成が同じidentityは有効 | Filterと期限を保持。未解放義務がある場合は既存の再試行を投入する |
| 確定PMTで未開設の候補を追加・削除・置換 | 開設要求を確定PMTで照合。未開設の候補には稼働中の資源がない | Filter操作なし。未開設の入力だけを対象とするcloseは発生しない |
| 開設中にPMTが入力を削除・置換・復帰 | SDK開設前にidentityを登録し、失効時に索引から外す。SDK開始後に同じidentityを再検査し、失効済みの登録を拒否 | 取得済みFilterは巻き戻して閉じる。復帰した入力は別のidentityで開設する |
| 稼働中または管理保持中にPMTが削除・置換 | 索引からidentityを外す時点で配送・管理PES利用・言語公開・期限通知が失効 | 旧identityに結び付いたFilter・parser・期限を非同期で回収する。別identityの資源には作用しない |
| 確定PMTを維持した通常AV停止・再開 | Filterの配送は停止し、同じ構成を開設すると有効なidentityと管理を引き継ぐ。入力不連続時は管理をリセットする | 新しいSDK Filterで開き直す。期限は同じidentityに対して継続する |
| 退役済みの構成がPMTで復帰、または再選局 | 復帰・次の選局では新しいidentityを開設時に登録する。再選局は新規開設を止め、全入力と照合を失効させる | 旧Filter、管理PES、アラームのcallbackやclose完了は新しい入力に遷移させない |
| 各回収で再生ownerが使用中／空き、close成功／失敗 | いずれも既に確定したPMTの照合結果、track通知、入力identityに影響しない | 使用中なら既存のcontrol投入を待ち、空き次第回収する。成功で解放完了、失敗で既存ResourceCleanupに義務を保持し、PMT再送や既存の再開・停止処理で再試行する |

稼働中と管理保持中の差はFilterの有無であり、管理の有無は入力を退役させる条件にしない。SDK操作中にPMTが変わり得るため、Controllerは再生ownerとの相互待機をせず、SDKのopen/start/closeは索引のロック外で行う。AVの再開条件が変わらなければ字幕PES Filterだけを交換し、開始成功時に再開用の字幕選択を更新する。別の音声・映像trackの通知には、この交換や旧Filterの枠回復を要求しない。PMT購読の終了時には次回のPMT照合を再度行う。

字幕再開の最新要求と再生ownerへの未着手予約は別々に保持する。要求の取消しは予約を解放せず、次の要求は同じ予約へ置換するため、未着手の制御タスクは高々1件となる。ownerの着手時だけ当該予約から最新要求を受け取り、処理中に届いた要求は次の予約にまとめる。実行前に現行PMTと再生世代を照合し、失効世代からFilterを開かない。投入失敗や解放で破棄するときは当該予約だけを消去し、着手済み処理の完了は後続予約に触れない。呼出し元はFilter交換を待たず、退役Filterの解放義務は既存のResourceCleanupが保持する。

`arib_si_engine_rs` の自前ARIB文字列decoderはサービス名・番組名・番組説明など字幕以外のSI/EPG文字列に限定し、字幕/文字スーパーPES本文を渡さない。libaribcaptionはC APIのみを使用し、独自C/C++薄層は書かない。Kotlinから直接C APIを呼ばず、TIS Kotlin → Rust JNI boundary → 安全なRustラッパー → libaribcaption C APIの順に接続する。BML / data broadcast実行環境、双方向データ放送UI、データ放送UIは恒久対象外である。


ARIB字幕・文字スーパーownerのexecutorもlifecycle/controlをPES・clock等のdata callbackより優先し、data callback未処理数と同期control待ちを有限化する。caption presentation boundaryは1 layer当たり64件・RGBA payload合計8 MiB・current media timeから60秒先まで、Timing=10文字スーパーのpending PESは64件・2 MiB・broadcast deadline 60秒先までを製品liveness budgetとする。上限超過した新規presentation/PESは保持せず字幕診断へ計上し、既存pendingの順序とownerを維持する。clock未確定中に受理したpresentationは、時計確定・再arm時と新規入力の容量判定前にも同じ60秒horizonを再検査し、超過Displayとその従属Clearを診断付きで除去する。clock未確定中は時間上限を判定できないため件数・bytes上限で保持し、時計確定後の通常字幕の枠を遠未来入力が占有し続けない。これらはARIB規格値ではなく停止clock・遠未来STM・入力burstでmemoryを無制限保持しないための製品runtime上限である。

## libaribcaption renderer runtime 契約

ARIB字幕・文字スーパー表示は、repoで供給される `libaribcaption-android` の製品forkをSoong build graphに入れ、renderer有効の `libaribcaption` moduleを正式経路として使用する。build/link/partitionの統合条件は `INTEGRATION.md` を正とし、本書はTIS内部runtime、renderer viewport、PTS、native lifecycleだけを所有する。out-of-graph prebuilt、renderer無効build、`dlopen()`確認だけ、decoder API呼び出しだけ、Canvas文字描画だけを字幕対応宣言条件にしてはならない。

`libmaleicacid_arib_caption_jni` は Rust JNI boundary + 安全なRustラッパーから libaribcaption C APIを直接利用し、TISは字幕/文字スーパーPESをservice kind、language、timing factとともにdecoderからrendererへ渡してRGBA8888 renderer出力を対応overlay layerへ接続する。字幕PESを受け取ってもrenderer表示に到達できない状態を字幕対応成功として扱ってはならない。renderer結果は、PTS、duration、image metadata、RGBAを含む長さ検査済みのone-shot packed result 1個としてRust-owned bufferからKotlin/Bitmap所有へ渡す。frame handle registry、imageごとのJNI往復、永続serializationは設けない。Kotlinへlibaribcaptionのraw pointerや借用寿命を漏らさず、caption/result/imageのcleanupはRust FFI境界で完結させる。

Rust JNIの表示用出力は文字列ではなくrenderer結果を表し、次のmodelを保持する。

```rust
struct RenderedCaptionFrame {
    pts_millis: i64,
    duration_millis: Option<i64>,
    images: Vec<RenderedCaptionImage>,
}

struct RenderedCaptionImage {
    dst_x: i32,
    dst_y: i32,
    width: i32,
    height: i32,
    stride: i32,
    rgba8888: Vec<u8>,
}
```

libaribcaption所有bitmapはRust-owned `Vec<u8>`へcopyしてからcleanupし、JNIを越えた後はKotlin/Bitmap側が所有する。非同期UI queueへlibaribcaptionの借用bufferを露出しない。`CaptionOverlayView`はRGBAのchannel順を明示的にAndroid ARGB pixelへ変換してBitmap化し、後述viewport originを一度だけ加算して`drawBitmap()`する。`caption.text` / `Canvas.drawText()`を字幕表示正式経路に残さない。strideを無視して `width * 4` の密な配列と仮定せず、Bitmap生成前にwidth/height/stride/buffer sizeの整合を検査する。

### renderer viewport / 座標契約

libaribcaption rendererはrender前に `aribcc_renderer_set_frame_size()` を必ず成功させる。固定1920x1080、字幕plane size、端末display sizeを代替値として推測使用してはならない。

TISはplayback generationごとに `CaptionViewport` を一つ所有する。`CaptionViewport` はcurrent session Surfaceに対応して実際に字幕を重ねるvideo content viewportをoverlay座標系で表し、次を一組として持つ。

```text
CaptionViewport:
  overlayWidthPx   > 0
  overlayHeightPx  > 0
  contentLeftPx
  contentTopPx
  contentWidthPx   > 0
  contentHeightPx  > 0
```

`contentLeftPx/contentTopPx/contentWidthPx/contentHeightPx` はletterbox / pillarboxを含むoverlay全体ではなくcurrent video content表示矩形を表す。videoを持たないaudio-only serviceでは映像座標のrenderer viewportを成立させず、その経路で字幕表示成功を表明しない。

renderer frame sizeは `contentWidthPx x contentHeightPx` に設定する。libaribcaptionが返す `dst_x/dst_y/width/height` はrenderer frame左上を原点とする座標として扱い、overlayでは `contentLeftPx/contentTopPx` を一度だけ加算する。別の独自scale、ARIB planeからの再計算、Canvas text layoutを追加しない。

viewportが未確定、幅/高さが0、generation不一致の場合は `aribcc_renderer_set_frame_size()` / renderへ進まず字幕表示成功にしない。同一playback generation内の純粋なviewport size/position変更ではdecoder continuityを壊さない。subtitle schedulerを一旦止め旧bitmapをclearし、renderer frame sizeを新 `contentWidthPx/contentHeightPx` へ更新する。current media timeで安全に再renderできる場合だけ新viewportへ再表示し、できない場合は旧bitmapを拡大縮小して流用せず次の有効captionまでclearを維持する。

### program-synchronous字幕PTS scheduling / NoPTS / clear ownership

`Timing=01`のprogram-synchronous字幕について、字幕のmedia clockはvideo/audioと同じcurrent MediaSyncのcanonical clockだけとする。TIS、Rust JNI、`CaptionOverlayView`はPCR/wallclockから別media clockを作らず、固定delayや周期的な`getTimestamp()` polling loopも持たない。字幕PESにrendererへ渡せるauthoritativeな33-bit 90 kHz PTSがある場合だけ、video/audioと同じcurrent playback generationのunwrap規則でcanonical `timeUs`へ変換し、その時刻をdecoder/renderer/schedulerの同一caption時刻として使用する。PCR、wallclock、受信時刻、固定delay、直前caption PTS、nominal frame rateから字幕PTSを生成しない。

libaribcaptionの `ARIBCC_PTS_NOPTS` / `PTS_NOPTS` をrendererへappendしない。rendererが使用できるauthoritative PTSがないcaptionは、0へ丸めず、直前PTSをcarry-forwardせず、PCR / wallclock / MediaSync current position / 受信時刻 / nominal frame rateからcaption PTSを生成せず、renderer queueへappendせず、そのcaptionを表示成功として扱わず型付き診断へ記録する。NoPTS入力だけを理由に既に表示中の有効captionを即時clearせず、その既存caption自身のduration / clear / lifecycle契約に従う。現行製品profileが字幕表示対応を表明するには、字幕filter / producerが表示対象caption PESについてrendererに渡せるauthoritative PTSを供給できることをqualification条件に含め、満たせないbackend/profileはdecoderが文字列抽出できてもr51字幕表示成功対応として表明しない。

字幕display/clearは、MediaSyncの`getTimestamp()`が返すmedia time / anchor time / playback rateを唯一の時間基準とするevent-driven one-shot subtitle schedulerが担当する。新caption、finite-duration clear、明示clearのうち次の1境界だけをarmし、予定時刻到達時にcurrent MediaSync timestampを再読して境界到達を確認する。earlyなら同じ境界へre-armし、dueならdisplay/clearして次境界だけをarmする。周期polling、独立free-running clock、PCR→wallclock clock、video frame release/drop判定を実装しない。

libaribcaptionが有限`wait_duration`を返すcaptionは `PTS + duration` を同じcanonical timeline上の明示clear境界とする。`DURATION_INDEFINITE`は有限値へ推測変換せず、次caption、ARIB/libaribcaptionの明示clear、字幕track無効化、generation終了までcurrent imageを保持する。次captionはそのPTS境界で旧imageを直接replaceする。既表示captionのdurationを後から別clockで補正しない。

このschedulerはA/V clockやvideo schedulerを複製するものではなく、MediaSyncが所有するcanonical playback positionに字幕presentation eventを従属させるUI dispatch層である。

### 文字スーパー Timing / DMF / clock 契約

`Timing=00`の文字スーパーはasynchronous presentationとして扱い、PESにPTSが無いことを異常としない。受信・data-group構文・management/statement decodeがcurrent presentation epochで成功し、DMFが受信時automatic-presentationを指定する場合は、0、直前PTS、PCR、MediaSync position等の擬似PTSを生成せずcurrent overlayへ即時presentationする。non-automatic / selectable等のDMFはraw値とpolicy factを保持し、broadcaster指定のautomatic modeとユーザーの字幕enabled stateを同一booleanへ潰さない。文字スーパー用の表示可否policyは字幕track選択とは独立に扱う。

`Timing=10`の文字スーパーはSTD-B24のtime-synchronous modeとして、caption statement dataのTMD/STMをauthoritative presentation timeとする。STMをMediaSync PTSへ変換・捏造せず、TDTまたはTOTで校正された既存broadcast wall-clock authorityへ接続する。STD-B10の運用どおりPID 0x0014のTDT(table_id=0x70)とTOT(table_id=0x73)を同一のJST date/time authority入力として扱い、TOTではsection CRC_32を検証してから時刻factを公開する。STMは時刻fieldであるため、現在のbroadcast dateとの結合、日跨ぎ、TDT/TOT更新または不連続をbroadcast-clock generationで一意に扱い、OS受信wallclockを無条件な代替正本にしない。

同一generationの判定は、直前のbroadcast date/timeを受信monotonic経過時間だけ進めた予測値と、新TDT/TOTのbroadcast date/timeとの差で行う。TDT/TOTの時刻fieldは1秒単位なので、製品側continuity判定は2,000ms以内を同一generationとし、それを超える差またはmonotonic受信時刻の逆行をdiscontinuityとして新generationへ進める。この2,000msはARIBの放送時刻値を置換するclock精度ではなく、1秒量子化された連続sampleを同一authority generationへ束ねるreceiver policyである。通常更新と日跨ぎは同一generationのままpending STMを最新sampleでcancel/re-armし、discontinuityでgenerationが変わった場合は旧generationのpending STMを新clockへ再解釈せずfail-closedで破棄する。handler wake時にも同じgenerationを再確認してから表示する。clock authorityが未確定、STM構文不正、reserved TMD/Timingの場合はtime-synchronous presentation成功を表明せず型付き診断へ落とす。独立したfree-running clock、周期polling、caption用PCR clockを追加しない。

文字スーパーmanagement dataも字幕と同じcaption management構文factを取得し、最大2言語の現行日本profile capabilityへ接続する。superimposeであることを理由にmanagement parseを省略しない。DMF / Timing / language set / TMD / STMは同一PES presentation epochのbroadcast factとして扱い、libaribcaption decoder/renderer stateと別の永続SSOTを作らない。

### decoder / renderer / scheduler lifecycle

字幕と文字スーパーは別のpresentation layerとしてそれぞれnative state、scheduler state、overlay stateを一つのpresentation epochに閉じる。両layer間でselected track、DMF、language、current frame、pending eventを共有せず、同時表示を許す。各layer内ではdecoder queue用generationとUI runnable用epochを別々に所有せず、全失効イベントで単一epochを進める。

```text
CaptionPresentationEpoch:
  playbackGenerationToken
  selectedSubtitleTrackId
  CaptionViewport
  libaribcaption context
  decoder
  renderer
  pending one-shot event
  current rendered frame
```

状態変更はsession/subtitleのserial executor上に直列化し、旧epoch callback/result/eventはepoch不一致で破棄する。

字幕がenabledかつsubtitle trackが選択され、current playback generationと有効viewportが揃った場合だけnative renderer pathをactiveにする。新subtitle generation開始時はcontext/decoder/rendererを既知の初期状態から構築し、renderer initialize後にcurrent viewportで `aribcc_renderer_set_frame_size()` を成功させてからcaption inputを受け入れる。

`onSetCaptionEnabled(false)` はpending scheduler eventをcancelし、overlayを即時clearし、`aribcc_renderer_flush()`相当でrenderer queue/current render stateを失効させる。disabled中のPESを表示用renderer queueへ蓄積しない。再enable時にdisable中に停止・flushされたsubtitle filterのcontinuityを仮定せず、native decoder/renderer state継続可否が証明できない場合は新subtitle generationとして再初期化し、古いdecoder stateの暗黙再利用より再初期化を既定とする。

`onSelectTrack(TYPE_SUBTITLE, null)` は即時にscheduler cancel、overlay clear、renderer flushを行ってcurrent subtitle generationを終了する。別subtitle trackへの変更も旧generationを終了し、新track用context/decoder/rendererを新規初期化して旧trackのcaption/result/eventを持ち越さない。

字幕filter自身のflush、stop/reconfigure/restartによりdata-group continuityが失われ得る場合はpending scheduler eventとoverlayをclearし、rendererをflushし、decoder/rendererを新subtitle generationとして再初期化する。A/V filterだけのplain flushは字幕generationを変更しない。

字幕ownerのreset controlが待機dataを追い越しても、reset前に受理した通常PESとTiming=10 PESはreset後のdecode/pendingへ復活させない。continuity・再生世代・track・enableの変更要求は共通受付境界で順序番号を確保し、PESも同じ短いlock内で現在の受付番号を保持して既存ownerへ投入する。ownerは実際に状態が変わった要求の番号を入力失効の下限とし、それより古いPESだけを破棄する。変更のない要求では下限を進めず、要求後・owner実行前の新PESも保持する。controlとdataの優先度が異なっても下限は戻さない。受付番号はchecked incrementとし、枯渇時は既存の投入失敗経路でownerをfenceして解放する。UI clearのpresentation epochと混用せず、状態変更判定・renderer操作は既存owner内に保つ。別owner・queue・retry機構やowner完了待ちは設けない。

物理retune、service/codec/PID graph変更、playback generation変更、Surface/MediaSync generation変更では旧subtitle generationを終了し、pending event cancel、overlay clear、renderer flush、decoder/renderer/context解放を行う。新playback generationでは新viewportとtiming epochが確定するまで字幕inputを表示成功にしない。playback rate変更時はcurrent canonical clockに対してpending subtitle eventをcancel/re-armするが、それだけを理由にdecoder stateを破棄しない。

session releaseはpending event cancel、overlay clear、renderer flushの後、renderer → decoder → contextの依存関係を壊さない順で解放し、subtitle executor上のqueued stale workをreleased flag/generation tokenで破棄する。release後にnative callback/resultがUI stateを変更してはならない。

最低試験には、valid viewport確定前のrenderを成功扱いしないこと、valid viewportでRGBA8888 + dst rectがoverlayへ出ること、stride/buffer size検査、viewport変更で旧bitmap座標を流用しないこと、`Timing=01` captionが`0xBD / data_identifier=0x80`とauthoritative PTSでcanonical timelineに表示されること、caption NoPTSを0/前値/PCR/wallclock等で補完しないこと、NoPTS captionをrenderer append/display successにしないこと、`Timing=00/10/11`をcaptionへ誤分類しないこと、`Timing=00` superimposeを`0xBF / data_identifier=0x81`で受理して擬似PTSなしにDMFどおり表示すること、`Timing=10`でvalid STMとbroadcast-clock authorityを使い日跨ぎ/clock generationを処理すること、`Timing=11`をfail-closedにすること、caption/superimpose management dataからlanguage_tag 0/1だけをplayable trackとしてadvertiseし2..7を誤広告しないこと、字幕と文字スーパーを同時表示できること、NoPTS入力だけで既存有効captionを根拠なくclearしないこと、disable/deselect/track change/filter continuity loss/retune/playback generation/Surface generation/releaseの各境界でlayerごとのstate ownershipが成立すること、A/V-only plain flushではcaption/superimpose generationをresetしないこと、release後のstale resultが描画しないことを含める。

## ライブ playback 実装方式

TIS のライブplaybackは、Tuner AV filterのclear-memory `MediaEvent.getLinearBlock()`が示す各有効rangeをAOSP標準どおりMediaCodec block modelへ直接queueする。TISはCodec搬送のためのaccess-unit境界の再解析、fragmented ESの再構成、payloadのコピーを行わない。AAC補助解析は[同一PIDの二重音声判定](#同一pidの二重音声判定)に従う。video decoder出力を`MediaSync.createInputSurface()`へ、audio decoder出力PCMを`MediaSync.queueAudio()`へ渡す。MediaSyncはsession SurfaceとAudioTrackを所有し、A/V同期、映像提示時刻、音声clock追従を担当する。TISはMediaSyncの外側に独自clockまたは独自frame schedulerを置かない。

本productはnon-tunneled MediaCodec + MediaSync経路を採用する。任意patch利用時のExactと、公開Codec callbackによる近似Compatibilityを区別し、Compatibilityを最終output queue/present成功と表明しない。

setup scan の channel registration は global discovery complete を必須条件にしない。ただし partial snapshot を無条件に channel insert に使ってはならない。TvProvider のサービス単位の登録可否は本書の「サービス登録・公開・再生policy境界」を唯一の正本とし、この節で video ES 必須などの追加 gate を重複定義しない。正本release scopeで有効なservice typeについて同節のregistration policyを適用し、audio-only serviceへvideo ESを要求しない。登録可能未満の partial snapshot は診断情報 / ライブ更新 / debugにのみ使い、channel insertしない。scrambled サービスはchannel登録してよいが、CAS仮実装のまま平文ライブ視聴成功対応宣言してはならない。

## codec header / A-V sync / publish mode の固定

releaseごとの対応codec、対象transport profile、対応service type集合、恒久的な製品scope外は `../開発規則.md` を唯一の正本とする。本書ではr51/r52等のcodec一覧、service type数値集合、製品scope外方式を再掲しない。

TIS runtimeは、正本release scopeで有効なvideo/audio codecを同じgeneric Tuner→MediaCodec経路へ接続し、PMT / descriptor認識、MediaFormat、MediaCodec capability照合、decoder起動、MediaSync first-output gate、typed unsupported診断を一つの再生契約として扱う。codec追加を別の専用再生経路へ分裂させない。

channel登録・live viewableのservice分類は、本書「サービス登録・公開・再生policy境界」のruntime policyを正とする。TvProvider上の `COLUMN_SERVICE_TYPE` codingは `../ARIB_SI_EPG_TvProvider投影方針.md` を正とし、本節では数値codingを再定義しない。audio-only / audio-video / video-only時のTIF通知、codec不成立、PMT不整合、fallback可否は本書のruntime状態契約として扱うが、どのcodec・service typeを対象releaseで対応宣言するかは `../開発規則.md` を参照する。

PMTからcodec family、audio/video種別、PIDを確定した後、AV filter開始前に変更不能な`PlaybackBudget`（codec別の不変policy値）を作る。snapshotは当該playback generationでCodec未投入の`MediaEvent`に適用する有限受付予算として、`singleEventLimitBytes`、`startupQueueBudgetBytes`、`startupQueueMaxSamples`、`pendingQueueBudgetBytes`、`pendingQueueMaxSamples`、`decoderStartupDeadlineMs`、`steadyBackpressureDeadlineMs`を持つ。codec headerをまだ受信していないこと、またはdecoderが未構成であることを理由に開始済みgenerationの値を動的変更しない。値はcodec familyごとのTIS製品メモリ・待機時間policyであり、decoderが保持できる容量またはCDD/VTSの能力値を表明しない。したがってdecoder/device名別のprofile表やoffline測定結果をruntime入力として要求しない。実decoder/deviceとの適合は、`MediaCodecList.findDecoderForFormat`、configure、block-model queue、startup/steady deadlineの実結果で判定し、満たさない組合せはfail-closedにする。offline実機qualificationはrelease完了証拠として別に実施するが、その結果を固定queue上限へ転記して成功を捏造しない。snapshotはTIS側の保持量制御であり、最大上限相当の物理メモリをAV filter開始前に事前確保する契約ではない。

有限な`PlaybackBudget`（codec別の不変policy値）を確定した後にAV filterを開始し、上限内の`MediaEvent`から、`../開発規則.md` が対象releaseで有効化したcodecに必要なconfiguration metadataだけを取得して`MediaFormat`を構成する。header解析に必要な最小rangeだけ`LinearBlock.map()`でread-only参照してよいが、通常payloadのqueue境界を作るcodec parserやES/AU copyへ拡張しない。AAC以外の起動構成用`CodecHeaderProbe`は`DecoderPipeline`が所有する。decoder生成・構成・起動が成功して`codec`が確定した時点でprobeをresetし、探索中のheader・構成NAL・部分受信状態を論理的に破棄する。decoder未構成のまま保持入力を破棄する場合（closeを含む）も同じprobeをresetする。resetはCodecへ渡した構成情報、元の`MediaEvent` / `LinearBlock`の所有・解放条件、起動期限を変更しない。decoder構成成功後は同じsnapshotのsteady-state上限へ遷移し、startup queueのうち投入対象と確定した各`MediaEvent` / `LinearBlock`は元rangeのままblock model QueueRequestへ渡す。queue成功後も元の`MediaEvent`と`LinearBlock`参照は同じDecoderPipelineの`queuedSamples`に保持し、そのCodec入力indexが再び利用可能になった場合、またはdecoderの解放成功が確認された場合だけ解放・recycleする。runtimeで観測したdecoder block capabilityは各eventの投入可否と製品profile検証の診断にだけ用い、開始済み世代のsnapshotを書き換えない。AOSP direct-input契約を満たさないdecoder/profileではfilterを停止し、保持中のHAL handleを解放してtyped診断へ落とし、成功対応として表明しない。

MediaEvent payloadは、`offset >= 0`、`dataLength > 0`、加算overflowなし、`offset + dataLength <= LinearBlock capacity`を満たす場合だけstartup queueまたはblock model QueueRequestへ渡す。TISは共有領域方式とイベント固有fd方式の両方を受け付け、HALの`avPerFilterLiveBytes`、`avRuntimeBudgetBytes`その他の未解放payload集約台帳を公開・複製・1イベント上限化しない。

HEVCの起動用構成は、`CodecHeaderProbe`がAnnex-B開始コードと受信境界を一度だけ解析し、終端済みのVPS/SPS/PPSを同じprobeが所有する`HevcConfigParser`へ渡す。`HevcConfigParser`は検証済みparameter setと構成選択用の解析データを所有し、その寿命をprobeのresetに従属させる。Android APIには依存せず、`MediaEvent` / `LinearBlock`、Filter、MediaCodecの資源寿命・停止・解放は所有しない。`CodecBitReader`をAVCと共有して構成に必要な構文を読む。構成NALを連結して架空の終端を付け、別のAnnex-B parserで再走査する中間表現は設けない。`CodecHeaderProbe.find()`は通常headerまたは型付きHEVC構成を返し、映像の構成取得と形式通知は`VideoDecoderPipeline`が所有する。共通基底は探索とprobeの寿命・起動・資源管理を担当し、映像固有の`MediaFormat`投影を行わない。保存したparameter setは前掲のcodec共通probe寿命に従って破棄する。AOSP内部の`HevcParameterSets`は公開Java APIではなく、TISはMedia3に依存していないため、この起動用抽出にnative接続やMedia3一式を追加しない。

HEVCのVPS/SPS/PPSは後続開始コードで終端を確認した時点で、それぞれのNAL header、空payload、emulation prevention、構成に必要な構文と値域を検証する。ほかのparameter setが未到着でも、この検証を遅延させない。SPSはVPS参照ID、SPS ID、profile/tier/level、寸法・cropまで、PPSはPPS IDとSPS参照IDまでを読む。VPS/SPSとIRAP（予約IRAP種別を含む）のTemporalIdは0を要求し、基本層TSA/STSAでは0を拒否する。PPSのTemporalIdは参照するslice以下であることを確認する（H.265 V11 §7.4.2.2、§7.4.7.1）。区切り済みの構成不正は`IllegalArgumentException`から既存の`VIDEO_CODEC_ERROR`と再生停止・資源解放へ渡し、起動期限切れへ丸めない。開始コード・構成NALの受信途中と参照先未到着は、既存の起動予算・期限の範囲で待つ。

起動時に使うparameter setは、基本層のsliceにある`slice_pic_parameter_set_id`からPPS→SPS→VPSの順に選択する。受信順やNAL種別ごとの最後の1件では選ばない。IDはVPS/SPSの0〜15、PPSの0〜63を索引にし、同じIDの再送は検証成功後に置き換える。最大96件と各構成NALの16 KiB上限で保持量を制限し、独立した可変容量・世代・資源台帳は設けない。基本層の構成抽出では`nuh_layer_id != 0`のNALを2byteのheaderで識別して読み飛ばし、同じIDの基本層を上書きせず構成保存量も消費しない。参照の根拠は[ITU-T H.265 (01/2026)](https://www.itu.int/rec/T-REC-H.265-202601-I/en)の§7.3.6.1、§7.4.2.2、§7.4.2.4.2とparameter setの意味規定とする。拡張層の復号能力をこの抽出器から表明しない。

sliceから保存するのは2byteのNAL headerと、それに続く最大2byteだけである。先頭sliceフラグ、IRAPの追加フラグ、PPS IDの有効範囲はこの有限prefixで読み取れ、NAL本体の終端を待たずに構成を選択できる。構成収集と初回投入の可否を区別する。MediaCodecのStream Boundary and Key Frames契約に従い、HEVCは基本層のIDR/CRAのfirst_slice_segment_in_pic_flag=1を構成選択条件とし、当該eventが完全なAnnex-B開始コードから始まり、最初のVCLがこのsliceである場合だけ初回投入を許可する。開始コード・sliceがevent境界を跨ぐ場合や同じevent内に先行VCLがある場合は、そのeventを初回投入しない。未構成時に投入対象とならなかったevent本体は解放し、検証済み構成表と有限な走査状態だけを既存probeに保持する。構成待ちは既存起動期限内に限定し、期限を延長しない。HALの対象HEVC PES/frame配送契約に依存し、TISで元rangeを再構成しない。ARIB STD-B32 3.11-E1 Attachment 5 §4.3、§4.4.2、§4.6が規定する1080/Iの非IRAP再捕捉点は、Android公開契約のIDR/CRAとは区別する。当該再捕捉方式の実decoder適合確認はr52の受入で必須とし、この実装のみでその受入完了を宣言しない。適合が確認されるまではIDR/CRAを待ち、期限切れは既存構成失敗にする。現行日本語原文4.1との差分は未証明とする。全slice構文・画像本体の解析やGOP/AUの再構成には使用せず、入力の`MediaEvent` / `LinearBlock`は元rangeのまま既存のblock model経路へ渡す。入力の3/4byte開始コードと末尾zeroを受け入れ、選択したVPS・SPS・PPSにそれぞれ`00 00 00 01`を付けた`csd-0`を一度だけ生成する。CSDの根拠は[MediaCodecのCodec-specific Data契約](https://developer.android.com/reference/android/media/MediaCodec#codec-specific-data)とする。

このHEVC解析の保証範囲は、構成のNAL境界・header・escape、parameter setのIDと参照関係、SPSのprofile/tier/level・寸法・crop、使用するsliceのPPS参照までである。SPSのgeneral_profile_space、general_tier_flag、general_profile_idc、general_level_idcを取得し、選択した構成のMain/Main10・Main tierのprofile/levelを`CodecFormatPolicy`でAndroid公開定数へ写像して`MediaFormat.KEY_PROFILE`と`KEY_LEVEL`を能力照合前に設定する。製品対象は開発規則のHEVC範囲を正とし、level 4.1以下の規格値を写像する。写像不能値は`UNSUPPORTED_VIDEO_STREAM`とする。bit depth・VUI・parameter set全構文の適合判定は行わず、解析成功のみでHDR・実復号・HEVC全体への適合を表明しない。実decoderの選択・configure・入力・初回出力による既存の対応判定を維持する。

TISはCodec未投入の`MediaEvent`（`pendingSamples`と投入中の`inputSubmission`）についてevent数とpayload byte数をsnapshotの有限上限内に制限する。Codecへ投入済みの`queuedSamples`は同じDecoderPipelineが入力indexの再通知またはdecoder解放まで別の寿命で所有し、未投入予算へ二重課金しない。未投入予算だけで両者の合計保持件数・byte数を上限化できたとは主張せず、製品受入では`queuedSamples`の保持ピークと返却時刻も別途測定する。presentation timestamp spanは拒否原因ではなく診断値としてのみ記録する。PTSはメディア時刻であってownerの待機時間・物理メモリ量ではないため、合法なPTS間隔やreorderのみを根拠に圧縮sampleを欠落扱いしない。range検証後にsingle-eventまたはqueue上限を超えるeventは原因別に`SAMPLE_TOO_LARGE`または`PENDING_QUEUE_FULL`を記録してHAL handleを直ちに解放する。保持量はbounded queueから算出しても、同じqueueに従属するO(1) counterで管理してもよく、独立した資源台帳や別generationを設けることを要求しない。generation変更、stop、releaseでは保持中eventを解放して保持量を0へ戻す。TISはAU再構成用の追加bufferを持たず、HALの`avPerFilterLiveBytes`または`avRuntimeBudgetBytes`等のAV backing/resource ledgerを公開・複製しない。

first frame前はcodec-specificな`decoderStartupDeadlineMs`を用い、必要なsequence header、SPS/PPS、audio config、reorder用入力を収集している間の一時queue増加を通常backpressure失敗へ写像しない。Codec構成前のheader probeはESの固定長履歴窓を持たず、MPEG-2 Videoのsequence headerの必要byte、MPEG Audioの固定長header、AVC/HEVCのSPS/PPS/VPS等のconfiguration NALと、前掲のHEVC参照ID用prefixだけを保存する。これらのstart codeや構成ヘッダがMediaEvent境界を跨ぐ場合は有限な走査状態で継続し、映像本体やGOP/AUを再構成しない。構成NALは1件当たり16 KiBを安全上限とし、超過を構成不能の入力失敗として扱う。前掲のHEVC参照ID用prefixを除き、非構成NAL/通常ES payloadを配置・コピーして保持せず、sequence headerが先頭から256 KiBより後に現れても探索を継続する。構成前のMediaEventは世代開始時に確定したstartupQueueBudgetBytesとstartupQueueMaxSamplesの両方で有界に保持し、古いHALの固定slot数に由来する独立した3件閾値では破棄しない。HEVC構成前の実入力欠落（callback容量拒否、single-eventまたはstartup queue上限による拒否、現行受付の非空MediaEventのmaterialize失敗）では、連続した構成情報の根拠が失われるため、既存の`VIDEO_CODEC_ERROR`による停止・解放へ進む。callback容量拒否の発生時点、または現行受付で非空MediaEventの取得・range/PTS検証・LinearBlock mapに失敗した時点で当該Filterの受付identityを閉じ、旧callbackの処理を継続しない。構成済みHEVCの同じmaterialize失敗は既存の圧縮入力欠落による停止へ接続する。空通知と失効済みcallbackはこの条件に含めず従来どおり解放する。失敗eventと取得済みLinearBlockは既存の解放入口で一度だけ返却する。停止時は保持入力とprobeを破棄し、同じ再生世代の起動期限を延長したり、欠落前のparameter setを再利用したりしない。他codecの構成前の保持上限超過には既存の入力拒否と起動期限の契約を適用する。解放と診断は既存ownerで行う。構成前にMediaEventからコピーするのは構成情報を得るための有限範囲に限る。AACは分割ヘッダ探索器を使わず、製品HALから届く単一の完成ADTS MediaEventの有効範囲を一時的に読み、当該イベントの構成観測を使う。起動キューが元のMediaEventを保持しても、探索用のAACバイト列やフレーム断片は次のイベントへ持ち越さない。再生中のAAC判定用の読取りは「同一PIDの二重音声判定」に従い、通常payloadの再構成・別LinearBlockへの複製は行わない。各AV filter開始成功時を起点として、入力量・queue超過・callbackの到着から独立した単調時計のタイマーを設定する。`decoderStartupDeadlineMs`までに最初の非空decoder出力へ到達しなければ、無入力・少量入力・構成済み無出力のいずれも起動失敗とする。期限時に未構成なら`CODEC_CONFIG_TIMEOUT`、構成済みvideoなら`FIRST_FRAME_TIMEOUT`、audioなら`AUDIO_UNAVAILABLE`とし、診断`DECODER_STARTUP_TIMEOUT`に失敗段階を残す。video失敗は全filterと保持sampleを停止・解放する。audio-only失敗も停止して利用不能を通知し、audio-videoのaudio失敗は既存のvideo-only新generation再生成規則へ進む。最初の非空出力またはdecoder closeでタイマーを解除し、旧generationのタイマーは現generationへ作用させない。plain Filter.flush / RestartEventは起動期限を延長しない。first frame後も保持資源の件数とbyte上限を維持し、実際に圧縮sampleを拒否した場合は前掲の圧縮入力欠落契約で既存再生世代を再生成する。PTS spanだけを過負荷と見なすこと、失った参照pictureを保持して再生成功扱いにすることは禁止する。`steadyBackpressureDeadlineMs`は主にDecoder出力PCM等の保持上限が継続する時の単調時計による停止判定とし、PTS差分からの推定時間では延長・短縮しない。audioだけの超過はvideo-only継続可否を既存規則で判定し、無条件にvideo unavailableへ写像しない。

A/V同期方式はAndroid標準`MediaSync`に固定する。本productはnon-tunneled playbackを恒久architectureとして採用し、tunneled playback、platform passthrough、`avSyncHwId`をTIS capabilityとして提供しない。`PlaybackPipeline`のserial executorが、現generationのMediaSync、MediaSync input Surface、session Surface、AudioTrack、video／audio decoder、未返却audio buffer id、playback rateを単一所有する。decoder callback、MediaSync callback、AudioTrack／route callbackはstateを直接変更せず、同executorへ直列化する。

videoは`MediaSync.setSurface(sessionSurface)`の後に`MediaSync.createInputSurface()`を一度だけ呼び、そのSurfaceをvideo decoder出力先とする。decoded outputは元PTSをナノ秒へ変換してMediaSync input Surfaceへrenderする。TISは`AudioPlaybackClock`、`StandalonePlaybackClock`、`VideoFrameScheduler`、`AudioTimestamp.framePosition`由来の独自media position、独自future frame保持、独自late drop閾値、独自renderTimestamp算出を実装しない。

audioはsession固有Contextで作った`AudioTrack`を`MediaSync.setAudioTrack()`へ設定し、audio decoderの現generation output PCMをPTS付き`MediaSync.queueAudio()`へ渡す。block model audio outputの`OutputFrame.getLinearBlock()`は必要範囲をmapし、返されたByteBufferをMediaSyncへ渡す。MediaSyncから`onAudioBufferConsumed(sync, buffer, bufferId)`が返るまで、該当codec output index、OutputFrame、LinearBlock、ByteBuffer、budget claimを保持し、変更・再利用・releaseしない。callback後に対応するcodec outputを非描画releaseし、所有権とclaimを返す。

Android 15の `releaseOutputBuffer` は、実行状態違反・sticky error・回収・範囲外・無効な貸出しを拒否する。描画先喪失の `NO_INIT` が返る時点では貸出しは解除済みである。描画・非描画のどちらでも返却失敗後に同じindexを再返却せず、返った障害と既存callbackを使って回復区分を決め、元のCodecを停止・解放する。

MediaSyncの再生開始前は、Codecから貸与された映像出力indexとそのPTSだけを同じVideoDecoderPipelineで保持し、停止中のMediaSync入力Surfaceへ同期renderしない。保持数はCodecが貸与する未返却出力buffer数に制約され、TIS独自の枠数・payload複製・別workerを追加しない。既存startup gateでspeed 1.0の設定が成功した後に保持出力を順番に渡す。開始前の停止は既存Codecのstop/releaseで未描画出力も回収し、開始失敗では旧世代の出力を後続世代へ渡さない。これによりrate 0でのbuffer返却待ちが同じownerの音声準備・開始・停止を塞ぐ循環を除去する。再生中の同期`releaseOutputBuffer(renderTimestampNs)`はnative内部で待機し得るため、playback ownerおよびCodec入力callback HandlerThreadとは別の、セッション固有の直列native映像出力HandlerThreadへ委譲する。Codecが貸与した出力indexが同時実行の上限を規定し、独立した件数上限やpayload複製は設けない。映像出力結果・失敗と資源参照は同じplayback ownerへ戻して消費し、別threadはnative呼出し以外の世代/再生状態を変更しない。停止時はVideoDecoderPipelineのatomic停止フラグを先に立て、未実行の投入を既存worker上で非描画返却する。未完の投入があればMediaSyncをflushして実行中のnative待機を解除し、全投入の終了後にのみpause/flushと資源切断へ進む。フラグ検査直後に停止と競合した1件も、完了までMediaSyncの再生状態を維持するためpause後の入力待ちへ入らない。flushを後着frameの永続的な通行許可として扱わない。未完の出力がすべて終了するまでCodec・MediaSyncを解放しない。既存playback control待機期限を超えた場合は停止失敗として同じownerに未解放参照を保持し、次のreleaseで再試行する。外部stop・releaseは従来のatomic snapshotとCodec callback HandlerThreadからのflushを使って起床を促す。render workerが成功しても最終Surface present成功を意味しない。

MediaSyncは生成時のplayback rate 0を用いて必要な有限prefillを行い、視聴制限gate、Surface有効性、decoder開始、最小startup条件成立後に`PlaybackParams`のspeed 1.0で開始する。video-onlyではAudioTrackを設定せずMediaSync video経路を使い、audio-onlyではSurfaceとvideo decoderを設定せずMediaSync audio経路を使う。MediaSync errorは`MEDIASYNC_ERROR_SURFACE_FAIL`と`MEDIASYNC_ERROR_AUDIOTRACK_FAIL`を区別する。surface失敗はvideo経路を持つサービスだけでvideo unavailableへ写像する。audio失敗は、audio-videoサービスでvideo経路を継続可能な場合でも旧MediaSyncを再利用せず、旧AudioTrack/audio decoderを含む現playback generationを終了し、MediaSync・video decoder・video filterを新generationとしてvideo-only構成で再生成する。診断に`MEDIASYNC_ERROR_AUDIOTRACK_FAIL`を残す。audio-onlyサービスでは代替video経路が存在しないためvideo-onlyへ遷移せず、audio decoder、AudioTrack、MediaSyncと未返却bufferを回収して現generationを再生不能状態へ遷移し、`VIDEO_UNAVAILABLE_REASON_AUDIO_ONLY`は映像が存在しないというサービス属性の通知にだけ使用してAudioTrack失敗理由と混同しない。video-onlyサービスはAudioTrackを設定しないため`MEDIASYNC_ERROR_AUDIOTRACK_FAIL`遷移を持たない。

再生開始・切替に使う選択とCAS条件は `PlaybackStartRequest` に保持する。再起動の判定は[音声PIDのみの切替](#音声pidのみの切替)に従う。AudioTrack生成時にtyped `AudioRouting.OnRoutingChangedListener`を登録し、playback executorでcurrent generationとAudioTrack identityを照合する。初回のroute確定と停止中のnullは変更扱いにせず、実route IDの変更だけを既存full restartへ渡す。listenerはtrack release前に解除し、旧callbackは無効化する。route/PCM変更とvideo-only fallbackの新generation結果は同じtyped callbackでSessionの再生状態・字幕世代へ反映する。

accepted live `onTune()`、[音声PIDのみの切替](#音声pidのみの切替)の例外に該当しないservice・codec/PID graph変更、明示的playback generation変更、stop、Surface変更、AudioTrack切替／再生成、audio route変更、decoder再生成では、既存MediaSyncの内部anchorを再利用せず、playback rateを0へ戻して未返却audio bufferと旧decoder outputを回収し、MediaSync input Surface、MediaSync、decoder、AudioTrackを解放して新generationとして再生成する。TISはfrontend lock/healthやchannel同一性を観測してこのfull resetを省略しない。各accepted live `onTune()`でTuner SDKの`Tuner.tune(settings)`を呼び、同一settingsで物理frontendを継続利用できるかはTuner HALの既存frontend tune state machineに委ねる。plain `Filter.flush()`はAOSP契約どおり未消費filter dataのclearに限定し、未queue `MediaEvent` / `LinearBlock`と対応claimだけを破棄してMediaSync/decoder/AudioTrack/playback generationを再生成しない。PTS raw deltaの大小、通常33-bit wrap、presentation-order reorderだけでもMediaSync generationを再生成しない。旧generationのdecoder／MediaSync／route callbackはstate更新に使わず、旧bufferを非描画解放する。

TISが受け取る`MediaEvent.getPts()`は、producerが当該media outputへ対応付けて確定したauthoritative metadataとしてopaqueに扱う。HAL producerが対応codec headerを構造検証し、PESを跨ぐbounded residual、当該PES内で最初に開始するAU、actual sample rate、exact sample countからこのassociationを確定する経路は、TIS側で禁止するgeneric timestamp interpolationとは別のproducer責務である。TISはそのcodec parser／associationを再実行・複製せず、`isPtsPresent`を元PES headerのprovenanceとして保持したまま、`isPtsPresent=false`でも配送されたauthoritative `getPts()`を通常consumer pathへ透過する。本書はproducer側の個別実装が完成済みであることを主張せず、公開された値をTISがどう消費するかだけを固定する。

最低試験契約は、AOSP Tunerのclear non-passthrough media filterから得た`MediaEvent.getLinearBlock()`の有効rangeをcodec別AU解析なしでblock model `QueueRequest.setLinearBlock()`へ直接queueすること、ESまたはpartial ESのevent列をTIS側で再構成せず、Codec投入に元のイベントのblock・有効範囲を使うこと、`../開発規則.md` が対象releaseのライブ再生codec集合として有効化した各codecの選択decoder/deviceでこのdirect-input契約を満たすことを確認する。`isPtsPresent=true`では同じeventの`getPts()`だけをevent-level timestampとして使い、offsetをPTS位置と解釈しないこと、`isPtsPresent=false`のeventもpayloadをdropせず、0 / 前値 / PCR / wallclock等からPTSを捏造せず、別eventまたはcodec AUへPTSを再関連付けしないことを確認する。`PtsEpochCoordinator`は`isPtsPresent`をseed / advance / join条件に使わず、producer-authoritative `getPts()`を持つ全non-empty eventで進める。track-local `rawPrev` / `extendedPrev`とgeneration共有wrap epoch、`2^33-1 -> 0` wrap、`0 -> 2^33-1` reorder、半周期差=`-2^32`、generation最初のeventが`isPtsPresent=false`でもauthoritative `getPts()`を持つ場合、後発video/audio trackが`isPtsPresent=false`から開始する場合、generation開始時video=`2^33-100` / audio=`50`と逆順、双方が33-bit wrap近傍で開始する場合、後から開始／置換するtrackのjoinを検証し、A/V timeline差が本来の差を維持することを確認する。PTS deltaの大小だけではgeneration resetしない。plain `Filter.flush()`は未queue event / claimだけをclearし、coordinator / seed済みnormalizer / decoder / MediaSync / AudioTrack / generationを維持する。decoder再生成 / AudioTrack切替・再生成 / audio route変更 / Surface変更 / codec・PID・track graph変更を伴うretuneはfull generation resetにする。`MediaEvent`のlong offset / lengthについて負値、0 length、`Int.MAX_VALUE`境界、`Int.MAX_VALUE+1`、checked-add overflow、end==capacity、end>capacityをnarrow前に検査し、Codec入力のためにpayloadをByteArray・別LinearBlock・通常input-bufferへコピーしないことを確認する。AAC補助解析では[同一PIDの二重音声判定](#同一pidの二重音声判定)の単一イベント内の有効範囲と固定構成の継続時に全量コピーを省く条件を検査し、Codecは元のblock・有効範囲・PTSを受け取ることを確認する。MediaSync rate-0有限prefillからstartup gate成立後speed 1.0へ遷移すること、開始前の映像出力がownerを塞がず停止またはstartup gate成立へ進めること、`MEDIASYNC_ERROR_SURFACE_FAIL`と`MEDIASYNC_ERROR_AUDIOTRACK_FAIL`の分離、audio-videoでAudioTrack failure時に旧MediaSync generationを破棄してvideo-only新generationへ再生成、audio-onlyでの再生不能遷移、video-onlyがAudioTrack error遷移を持たないこと、各accepted video `onTune()`でfresh availability armを作り、Exactではそのarm後のfinal-output成功前はvideo availableにしないこと、late-drop / attach失敗 / queue失敗でcurrent armを消費しないこと、成功event後だけ一回availability通知すること、`available -> recoverable unavailable -> available`で同MediaSync instanceを維持する場合にfresh armでre-armして次のfinal-output成功後だけ再availableにすること、arm Aの成功event配送を遅延させたままunavailable遷移とarm Bのre-armを行い遅延Aをarm sequence不一致で破棄すること、generation teardown後は新instanceのinitial armを使うこと、audio bufferのconsume callbackまでの寿命、A/V同期、video-only、audio-only、destructive retune / Surface変更 / AudioTrack切替・再生成 / audio route変更 / decoder再生成後のMediaSync再生成、各accepted `onTune()`で新playback generationを作り、そのgenerationのfresh initial arm後のmodeに対応した根拠でavailabilityを通知すること、同一MediaSync instance内で旧arm sequenceを再利用しないこと、route変更後の旧generation非利用、MediaSync error写像、stale generation非描画を含む。試験のqueue数値上限はcodec familyごとの`PlaybackBudget`（codec別の不変policy値）と一致させる。

未パッチOSではarm後のcurrent Codec callbackからavailableを一度通知し、旧generation/arm前に受信済みのcallback/無効Surface/確認済みSurface errorを拒否することを試験する。Exact modeではCodec callbackだけでは通知せず、最終出力成功・late-drop・attach/queue失敗とarm sequenceを検査する。Compatibilityでは最終出力watchdogを更新しない。

TvProvider公開モードは `PublishMode` で channel row 追加を setup scan / explicit rescan に限定する。ライブ tune refresh、boot EPG sync、background channel maintenance では既存 channel の番組・診断更新だけを許可し、新規 channel row は追加しない。

## ARIB SI/EPG のTvProvider投影

ARIB SI/EPG の標準列投影は tv直下の `ARIB_SI_EPG_TvProvider投影方針.md` を正とし、`internal_provider_data` の具体 schema / canonical encode は `arib_si_engine_rs` の Rust provider-data serde構造体を SSOT とする。TISは、同文書で標準列投影が固定された項目だけを TvProvider 標準列へ出し、標準列へ自然対応しないARIB意味情報は JSON v1 `internal_provider_data` のみに構造化保存する。TIS/product policy結果やruntime track identityはinternal_provider_dataへ戻さない。

genreを含む各TvProvider標準列への具体写像、直接設定可否、encode形式、写像不能時の扱いは `ARIB_SI_EPG_TvProvider投影方針.md` を唯一の正本とする。TISは同方針から得た投影結果を`ContentValues`へ適用するだけとし、Rust provider-dataへAndroid投影結果を戻さない。

## 視聴制限 / コンテンツレーティング契約

ARIB `parental_rating_descriptor` からAndroid `TvContentRating`および`Programs.COLUMN_CONTENT_RATING`への具体写像は `ARIB_SI_EPG_TvProvider投影方針.md` を唯一の正本とする。TISの`AribRatingMapper`は同方針のruntime実装であり、Rust側の意味fact/provider-dataへAndroid投影結果を戻さない。

ライブセッションは、現在番組のレーティングとsystem視聴制限設定を同期して扱う。`TvInputManager.isParentalControlsEnabled()` が true の場合、TIS は現在番組の `TvContentRating`、またはレーティング未取得時の `TvContentRating.UNRATED` を `TvInputManager.isRatingBlocked(...)` に渡して判定する。blocked の場合は video frame を表示する前に再生を停止または抑止し、`notifyContentBlocked(rating)` を呼ぶ。許可された場合は、同じ選局の初回許可と遮断から許可への遷移で `notifyContentAllowed()` を呼ぶ。同じ許可状態を維持するSI更新、視聴制限の再評価、最初の映像出力では許可通知を重複させない。選局準備で状態を未判定へ戻し、新しい選局の初回通知を抑止しない。有効な `onUnblockContent()` は指定レーティングだけを一時解除して現在番組の視聴制限を再評価する。番組全体の許可が確定した場合に許可状態を記録して通知し、遮断対象が残る場合はそのレーティングを通知して再生を抑止する。照会が失敗した場合は従前の状態を維持する。映像の利用可能通知は視聴許可通知とは独立に、既存の出力確認条件に従う。

TIS は `TvInputManager.ACTION_BLOCKED_RATINGS_CHANGED` と `TvInputManager.ACTION_PARENTAL_CONTROLS_ENABLED_CHANGED` を監視し、設定変更時に現在番組の視聴制限判定を即時再評価する。

## TIS/arib_si_engine_rs 固定事項

- LineageOS 22.1／Android 15の通常ライブセッション生成では`onCreateSession(inputId, sessionId, tvAppAttributionSource)`をoverrideする。framework由来`sessionId`は`Tuner(serviceContext, sessionId, useCase)`へ渡し、`tvAppAttributionSource`はsession固有Contextの生成へ渡す。2引数版`onCreateSession(inputId, sessionId)`と1引数版は明示的な互換経路だけに限定し、対象productの通常3引数入口を素のservice Contextへ委譲または後退させない。
- video codecのrelease別対応宣言対象は `../開発規則.md` を正とする。本書は、同scopeで有効化されたcodecをgeneric Tuner→MediaCodec playback selectionへ接続するruntime契約だけを所有する。
- ARIB視聴年齢制限からAndroid `TvContentRating`への値写像は `ARIB_SI_EPG_TvProvider投影方針.md` を正とする。TIS runtimeは同じ`AribRatingMapper`をTvProvider投影とライブ視聴制限に使用し、写像表を本書へ複製しない。現在番組に適用可能なratingが得られない場合のruntime fallbackだけは後段の視聴制限契約に従う。
- `notifyVideoAvailable()`はmodeに対応するcurrent callback、current Surface、generation、fresh arm、視聴制限、error gateを満たす場合だけ呼ぶ。Exact/近似Compatibilityの根拠差を診断に残す。
- ライブ tune refresh では新規 channel row を作らず、既存 channel の program 更新だけを行う。setup/rescan のみ channel row を作成できる。
- H.264 は SPS/PPS 検出だけでなく SPS 由来の width / height を MediaFormat へ反映する。SPS 解析不能時は固定 1920x1080 代替処理で成功扱いしない。
- PMT 由来の video/audio/subtitle track は `TvTrackInfo` として通知し、集合の値が変わった場合に一覧を再通知する。TIS runtimeがcomponent identityから`trackId`を生成して `onSelectTrack(TYPE_AUDIO, trackId)` 等へ接続する。`trackId`はsession/runtime identityであり、ARIB SI意味データやprovider-dataへ保存しない。字幕trackとlibaribcaption表示経路をrelease scopeへ含めるか、別video/data trackを対応宣言するかは `../開発規則.md` を正とする。本節は有効化されたtrack種別のruntime選択・表示契約だけを所有する。
- CS110 は stream selector `NONE` のみ許可し、TSID / relative selector を HAL tune request へ渡さない。Android Tuner builder では NONE 時に selector setter を呼ばない。
- r51のboot後EPG再同期は既存channelのp/fを最小更新範囲とする。r53の起動時同期は既存channelに対してp/fと受信できたscheduleを保存する。どちらの版でも新規channel rowは作成しない。`JapanIsdbScanPlan.defaultInitialScan()` は setup scan / explicit rescan 専用であり、boot EPG sync の既定候補に使わない。
- background channel maintenance は現行スコープ内の必須実装とする。ただし boot critical path から分離し、boot EPG sync 完了後または明示的保守タイミングで実行開始を試行する。実行開始は scan/maintenance が未実行で、かつライブセッションが存在しない場合に限る。active ライブセッションまたは scan 実行中の場合は開始せず、skip 理由を診断情報に残す。対象は既存 channel と既存 transport メタデータ refresh までに限定し、新規 channel insert は行わない。
- セクションフィルターはCRC protected sectionで`setCrcEnabled(true)`を使用し、Rust側CRC検査をdefense-in-depthとして維持する。TIS側にはPID / table / 状態別counterを持つ。


## 視聴年齢制限 / CAS current-state固定

- `Programs.COLUMN_CONTENT_RATING` とLive sessionの視聴制限判定は同じ`AribRatingMapper`を使う。具体的なraw値→Android rating写像は `ARIB_SI_EPG_TvProvider投影方針.md` を正とし、本節はcurrent Program/EITの選択、blocking、temporary unblock等のruntime policyだけを所有する。
- `MaleicacidTvInput` APK自身はrating-system XML / receiverを所有しない。productは独立した `AribContentRatings` APKを `/product` に組み込み、TIF標準 `ACTION_QUERY_CONTENT_RATING_SYSTEMS` / `META_DATA_CONTENT_RATING_SYSTEMS` 機構でexceptional ratingを公開する。このAPKはpublic APIだけで成立させ、platform certificateやprivileged permissionを要求しない。
- ARIB exceptional ratingのpolicy ownerはLive TV Appとする。rating定義は独立`AribContentRatings` APKがTIF標準providerとして公開し、System TV App本体へ直接patchを当てない。Android 15 / LineageOS 22.1系の既存`ContentRatingLevelPolicy`はTIF rating-provider XMLの`contentAgeHint`をpreset policyの入力として使い、`HIGH`は6以上、`MEDIUM`は12以上、`LOW`は各rating system内の最大age hint以上をblocked候補へ投影し、`NONE`は空集合にする。`ARIB_EXCEPTIONAL`は単一rating `BROADCASTER_DEFINED`を`contentAgeHint=12`で公開するため、既存policyでは`HIGH/MEDIUM/LOW`の各presetでblocked候補に含まれる。ここでの12はproduct preset policy分類用metadataであり、ARIB raw `parental_rating_descriptor.rating`を12歳へ解釈・変換した値ではない。raw ratingからAndroid canonical ratingへの写像は `../ARIB_SI_EPG_TvProvider投影方針.md` を正とし、本節では値域を再定義しない。`CUSTOM`はstock TV Appの通常blocked-rating編集を正とし、このextensionがprivate stateを読んで強制上書きしない。第二policy APK、TV App private state reader、System TV App source patchを追加せず、PIN認証済みcurrent contentの`onUnblockContent()`一時解除と他domain/ratingSystemのpolicyを変更しない。TISはraw値から独自policyを実装せず`TvInputManager.isRatingBlocked()`の結果だけに従う。
- Live session は、上記section 0の現在番組解決を先に適用する。present authority未確定の場合の時刻定義済みp/f actual（0x4e）とTvProvider current Programは、現在時刻の半開区間`start <= now < end`で絞り、`ServiceKey + eventId`とstart/endで同一番組・同一放送回を判定する。current generationのEITは、選局時にresetされgeneration違いのsectionがTunerControllerで破棄された後に受信した観測なので、同一放送回の保存済みProgramより新しいrating情報として優先する。eventIdが同じでもstart/endが変わった場合、またはeventIdが変わった場合も、旧Provider rowのratingを新しい放送回へ継承せずcurrent generationのEITを採用する。current generationに該当するp/f actualが無い場合はTvProvider current Programへfallbackする。現在の完成SDT actualがp/f非送出を示す局では、現在時刻に適用できる受信済み基本schedule、次いで保存済み基本scheduleを使い、旧p/f actual／other行は視聴制限の根拠から外す。SDT未確定時は既存の優先順位を使い、非送出だけで保存行を削除しない。補完scheduleの詳細から視聴制限を判定しない。保存行は現行形式で復号でき、選局中のServiceKeyと列のevent IDが保存キーに一致し、現在時刻が行の半開区間内にある場合に限って採用する。両方に現在時刻へ適用できる番組が無い場合は`TvContentRating.UNRATED`を使う。TvProvider query自体の失敗は情報不存在と同一視せず、直前のparental access状態を保持する。
- parental blocked の通知は `notifyContentBlocked(rating)` と AV停止を主とし、parental block の通知手段として `notifyVideoUnavailable()` を呼ばない。
- `onUnblockContent()` の解除範囲は同一 `channelUri + serviceKey + eventId + ratingString` の現在番組 / レーティングに限定する。start/end は stable identity ではなく、解除対象が現在表示中の同一 Program row であることを確認する補助条件としてのみ使ってよい。start/end/duration を provider-data `programKey`、unblock stable identity、または Program identity の SSOT にしてはならない。

一時解除はSession executor内の`TemporaryContentUnblocks`だけが所有する。時刻が確定した現在番組を`ServiceKey`とevent IDで照合し、現在番組のレーティングと一致する`TvContentRating`に期限を保持する。現在番組の変更・消滅、retune、releaseで失効する。解除の受理時点の番組終了UTCと、受理時の単調時計から換算した終了期限を固定し、いずれかに到達した時点で失効する。終了不明・期限算出overflow・既終了は解除を受理しない。番組時刻更新や同じ解除通知の重複では期限を延長しない。新たに観測した終了が早い場合は期限を短縮する。壁時計の後退でも単調期限を維持する。失効タイマーはsession executorへ再評価をenqueueし、旧タイマーは参照一致で除外する。期限通知を予約できない場合も解除を保持しない。これにより同一event_idの再使用に旧解除を引き継がず、番組の開始時刻は同一番組の照合には使わない。終了後の延長番組を解除する場合は新たなframeworkの認証済み通知を必要とする。
- CAS 未完成 / scrambled unsupported で再生成功にしない場合は `TvInputManager.VIDEO_UNAVAILABLE_REASON_CAS_UNKNOWN` を使う。具体的な CAS 状態 reason は CAS plugin 本実装まで使わない。
- `requiresCas`はcurrent `ServiceSemanticFacts`のCA descriptor等から得る放送由来意味事実とし、`unsupportedCas` / `clearLivePlaybackSupported`はcurrent product/CAS capabilityからTISがその都度算出する。既存channel/Program `internal_provider_data`の旧policy値をcurrent policyの代替参照に使わない。

## TIS / EPG 公開境界

現行の EIT publish/delete 対象は、TvProvider に channel が存在する `ServiceKey`、または同一 setup/rescan transaction で channel insert が成功して channelId が確定した `ServiceKey` に限定する。ライブセッション の `currentService` だけには限定しない。Channelの存在・所有権・ServiceKeyの一致を公開の前提とする。新規Programの作成は既存Program行の存在を要求しない。更新・削除はその所有Channelの既存Program行だけを対象とする。

EIT publish/delete対象のtable範囲は `../開発規則.md` のrelease scopeを唯一の正本とする。TISは同scopeで有効化されたtableだけをpublication transactionへ接続し、未採用tableから更新・削除区間を生成しない。

EIT 更新時の update/削除区間は、追加・変更・削除された event の既存 `[start,end)` と新 `[start,end)` の union とする。現行仕様では長期固定 lookahead window を導入しない。長期 EPG lookahead window を扱う場合は、EIT scope / version / event identity / authoritative 条件を設計正本へ固定してから併用する。EIT table scope の version 変更で既存 section が消えた場合は、消えた event の既存 window も廃止行削除対象に含める。

公開判断はKotlin `EpgPublicationPolicy`が所有し、`EpgSectionPolicy`の同じsection選択を収集完了判定と共有する。Rustのcurrent/next別instance事実からcurrent actual p/fを選び、地上波は0..last、BS/110CSは0..min(last,1)の受信・整合・safeSectionsを確認する。Program行の対象はDEFINED、削除のvalid identity集合にはDEFINEDとUNDEFINED_TIMEを採用する。両時刻未定義・構造破損・未完成・同版矛盾は削除権限を与えない。未知descriptorのUnsupportedValueだけでは削除を抑止せず、raw診断を保持する。`EventModelMapper`は同じpolicyの行採用判定を利用し、独立したscope/timing基準を持たない。

RustのSI parserはServiceKey・table_id・PID・current/nextをキーに受信、安全なsection、完成、取得開始順と退役を確定する。TISの公開policyは選局ごとに作り直し、継続中のp/f actual各PIDで安全に完成した表から現版・直前の完成版の時刻境界を保持する。表示用の重複排除はこの境界を変えない。送出停止・受信断・再取得で失効するのは同じ局・PIDの旧境界だけである。未完成表では新しい境界を集計せず、公開自体は安全なsectionから続ける。全必須PIDが完成し、全イベントのidentityが確定したとき、同一の受信事実から旧・新区間と現在のキーを導出する。時刻未定義は保護キーとして扱い、正常空の初回は区間を捏造しない。旧削除要求の再試行には、旧区間全体を覆う現在のauthoritativeなwindowが必要となる。

Direct Boot保留の正式状態を`DirectBootEpgPending`とする。`DirectBootGuard`がdevice-protected storage上のこの状態を唯一所有し、boot EPG sync要求を受理した時点または未完了・失敗終了時に設定する。`BootEpgSyncScheduler`が固定IDのジョブの照会と登録を担当する。`ChannelScanManager`は走査を管理し、解放時の再評価をschedulerに委ねる。全対象の結果に応じた保留の解除や延期は`DirectBootGuard`に依頼する。`BootEpgSyncJobService`は開始時に自TISのinputIdを再解決する。起動時のTvProvider準備照会と登録局の読取りは既存のscan executorで行い、各結果をメインLooperへ戻した時点で同じジョブが有効な場合にだけ巡回を進める。状態はprocess restartとuser unlockをまたいで保持し、background maintenanceは設定・解除しない。 視聴開始では起動後同期の中止を受理した場合だけ延期を記録する。 走査所有を実際に外した時点で、走査目的や解放の試行回数にかかわらず、アイドルなら保留中の起動後同期を再評価する。ジョブ停止では理由を記録し、中止判定後の保留状態を再試行に使う。全対象の完了後は資源の解放失敗だけで同期を保留に戻さない。

`BootEpgSyncJobService` は、解決済みの自 TIS `inputId` を使って既存 `TvContract.Channels` を必須問い合わせとして取得する。対象がある場合は `ChannelScanManager` が受け取った局の一覧から起動後EPG同期の必須対象を確定し、Tuner と SI collection を開始する。この必須問い合わせ自体が失敗した場合は channel なしとは扱わず `DirectBootEpgPending` を維持して再試行対象にする。問い合わせが正常終了し、自 TIS 所有の既存 channel が 0 件だった場合は、boot EPG sync に更新対象が存在しない `NO_WORK` 正常終了とする。この場合は Tuner、SI collection、Programs publish/delete を開始せず `DirectBootEpgPending` を解除し、JobScheduler の再試行を要求しない。setup / explicit rescan はこの `NO_WORK` 判定とは独立した channel 登録経路であり、boot EPG sync は 0 件状態から channel を作成しない。

既存 target channel が 1 件以上ある場合は、開始前のauthoritative `targetSnapshot`から得た`ServiceKey`集合をそのtaskのcompletion ledgerの正本として固定する。同一frequency/selectorへ複数channelをdedupしたscan candidate数をtarget完了数の代理にしない。同一boot EPG sync taskがcancelされず、送出対象の各required `ServiceKey`について`collectSiForCandidate()`の有効なcollection結果から対象Program transactionへ到達し、TvProviderの必須問い合わせと必要なinsert/update/deleteが成功したことをledgerへ記録し、開始時required集合の全局について公開のcommitまたは対象EITの非送出を確認した後に`DirectBootEpgPending`を解除する。1 candidate内でA/B serviceのうちAだけがcommitした場合、candidate自体が成功していてもBを完了扱いしない。provider query/write failure、公開行の準備失敗、cancel、target channel が存在するのにrequired serviceの登録可能事実が得られず、またはpublish可能Programと後述の正常空EITのどちらも確認できない場合は保留を維持する。既存行と保存予定の最終値が一致して書込みが不要な場合も、必須問い合わせと必要な削除が成功していれば当該serviceをcommit済みとする。candidate成功数、1件以上のservice commit、部分writeだけでは解除しない。したがって `NO_WORK` は「開始前のauthoritative channel queryが正常終了し、その結果が0件」の場合だけであり、受信失敗やSI不完全、policy不足を0件成功へ丸めない。

直接選局した局のp/f actualが送出対象または送出有無未確定の場合、現在の完成したp/f actualを根拠に番組公開、権限のある削除区間の確定、または正常空の確認が成功したときだけ、その局を起動時同期の完了に数える。scheduleだけを安全に部分保存できた場合も、p/f actualの根拠が揃うまで起動時同期の保留を維持する。

今回の直接選局で、現在の完成したSDT actualが当該登録局についてp/f actualのみ非送出と宣言した場合は、安全に完成した基本scheduleの先頭表に由来する必須行がすべて保存済みまたは同値確認済みのとき、その局を起動時同期の完了に数える。Writerは現在の完成SDT actualで非送出と分かる局では既存p/f行をscheduleの優先判定に使わない。非送出だけで既存行を削除する権限は与えない。直接選局の成功件数はp/fまたは基本scheduleの必須分が確定した局集合を使い、必須の問い合わせや書込みが失敗した候補は成功に数えない。対応する基本行のない任意の詳細を見送った場合も、必須の保存が成功していれば完了を認める。取得対象のEIT（p/f actualと基本scheduleの先頭表）をすべて非送出と宣言した場合は、局の登録を保持して巡回完了に数え、番組の書込み・削除や正常空EITのcommitを記録しない。SDTの未受信、未完成、旧版やotherから非送出を推定しない。

正常な空EITは受信失敗と区別する。同一taskで、required ServiceKeyの現在の登録可能事実と、矛盾・不正のない完成したp/f actual instanceを確認し、そのinstanceにeventが一件もない場合は、そのServiceKeyを検証済み空対象として扱う。以前の有効更新区間があれば通常のauthoritative削除を実行する。更新区間がない初回の空EITでは区間を捏造せず、所有channelとそのchannelの既存Programsの必須問い合わせが両方成功した後、書込み不要の確認済み対象としてcompletion ledgerへ記録する。既存Program行は区間なしの空EITだけでは削除しない。問い合わせ失敗・不完全なEIT・不正event・時刻未定eventを空成功へ丸めない。開始時channel 0件の`NO_WORK`とは異なり、対象ごとの受信とprovider確認を必要とする。boot時は同じ正常空EITの再確認にも現在taskのprovider問い合わせを省略しない。

最低試験は、(1) authoritative channel query failure では Tuner を開始せず pending を維持して再試行すること、(2) query 成功かつ自TIS所有channel 0件では Tuner / SI collection / Programs publish-delete を開始せず `NO_WORK` として pending を解除し再試行しないこと、(3) 送出対象のtarget channel が1件以上あるが全candidate失敗、またはpublish可能Program・検証済み正常空EITの両方がない場合はpendingを維持すること、(4) 送出対象局の公開がすべてcommit済みで、残る開始時対象局の非送出を確認した場合にpendingを解除すること、を含める。 衛星の別TSから取得した番組は部分公開できる。起動時同期の対象局として完了に数えるには、その局を直接選局して公開するか、別TSからの取得が直接選局を省略できる条件を満たす必要がある。

登録可能サービスは、`ServiceKey`、物理選局情報へ戻せるchannel provider-data、`Channels.COLUMN_INPUT_ID`として保存する自TISのinputId、表示名が揃い、TvProvider channel insert/update に進めるサービスとする。input ownershipのSSOTはprovider-dataではなく`Channels.COLUMN_INPUT_ID`とする。表示名は `ChannelRecord.displayName` が nonblank ならそれを使い、なければ SDT service_name、さらに無ければ `service-<onid>-<tsid>-<sid>` を使う。この代替表示名は登録可能判定上の有効な表示名と扱う。

## CAS plugin 仮実装境界

CAS plugin 仮実装のまま scrambled サービスを平文ライブ視聴再生成功として扱ってはならない。scrambled unsupported サービスでも、PMT/CAT/CA情報と診断を使って EPG / Programs / レーティング / provider-data は更新する。ただし CAS key トークンを提供できない状態では再生成功にせず、CAS起因の unavailable のみ `VIDEO_UNAVAILABLE_REASON_CAS_UNKNOWN` へ map する。初回映像到達timeout、filter start failure、非対応stream、codec失敗、audio失敗はCAS unknownにmapしない。

CAS可否はcurrent `ServiceSemanticFacts`とcurrent CAS implementation/capabilityからTISが算出する。provider-dataに保存するのはCA descriptor/free_CA_mode等の意味事実だけであり、旧`unsupportedCas` / `clearLivePlaybackSupported` / `publishStateSource`をcurrent判定へ再利用しない。

Descrambler API の `setKeyToken()`、`addPid()`、`removePid()` は戻り値が `Tuner.RESULT_SUCCESS` の場合だけ成功とする。非 SUCCESS result は CAS 診断 failure として扱い、成功扱いで握り潰してはならない。

## TvProvider failure semantics

TvProvider query failure と channel なしは別状態として扱う。既存 channel query が失敗した場合は `skippedNoChannel` として扱わず、failure診断とし、ライブ公開入力の更新・`DirectBootEpgPending`解除の根拠に使わない。

TvProvider query は必須問い合わせと任意問い合わせを区別する。チャンネル・番組の追加または更新、廃止行削除、既存チャンネル・番組検索、Direct Boot準備完了判定に使う query は必須問い合わせとする。必須問い合わせで `ContentResolver.query()` が null cursor を返した場合は `TvProviderQueryFailure` とし、empty resultとみなさない。 自TISのchannel検索・一覧は `TvContract.buildChannelsUriForInput(inputId)`、channel単位のprogram検索は `TvContract.buildProgramsUriForChannel(...)` のURI制約を使い、`ACCESS_ALL_EPG_DATA`を要求せずSQL `selection`を渡さない。`TvProviderQueryFailure` が発生したサービス/windowでは channel insert、program insert/update、廃止行削除、`DirectBootEpgPending`解除に進まず、再試行区間を保持する。当該公開をライブの正常評価として記録しない。provider-dataはcurrent policyのfallback sourceにしないため、policy判定のためのprovider-data代替参照queryを設けない。

setup scanで同一ServiceKeyの複数Programを公開する場合、既存行照合はProgramごとにTvProvider queryを繰り返さず、そのsnapshot内Program群とevent-id再利用guardを覆う一つの時間窓でService単位に一回indexを取得する。ただしunion windowはquery削減のための取得範囲に限り、既存rowのstart/endを保持して各新Program固有の24時間guardへ再filterした後にstable programKeyを照合する。union windowに含まれることだけを同一放送回の根拠にしてはならない。同一publicationの重複program keyはwrite構築時に拒否し、service batch全体を書き込まない。既存行indexは照合専用とし、書込み後に更新しない。 時刻付きindexのstore contractではstart/end不明のentryを同一放送回の根拠へ昇格させない。時刻付きindexを供給できないstoreはfail-closedとし、旧`programKey -> rowId`だけから更新対象を推測しない。

Programs publish/delete が provider failure になった場合は、`ProgramPublishCoordinator`のprocess-local queueに`ServiceKey + windowStartMs + windowEndMs`の再検証要求を保持する。entryはnotBeforeMsと診断用failure classだけを持ち、旧EpgUpdateWindow・旧validProgramKeys・旧deletionAuthoritativeを保存しない。固定cooldownは60秒。次回publish entrypointで期限到達した要求を取り出し、同じ入力snapshotのauthoritativeな更新区間が同一ServiceKeyの旧要求区間全体を含む場合だけ、その更新区間の現在のキー集合から削除権限を再構成する。ServiceKey単位のキー集合だけでは旧区間の範囲を証明できないため再試行しない。未処理の再試行がある間は前回ライブ入力との一致で公開を省略しない。実行可能な要求は、現在のauthoritative windowに対する必須問い合わせと必要な保存・削除の成功後に、その区間と一致する要求を除去する。同一区間の非authoritativeな通常upsert成功では、未実行の廃止行削除要求を除去しない。未完成・不整合・期限切れcollectionなどで現行の根拠がなければ削除せず要求を保持する。entrypointなしにwake-upしない。成功したkeyは削除、失敗したkeyは固定cooldownで末尾へ戻す。attempt段階、jitter、retention timer、failure class別queueは設けない。process restart時は破棄し、boot/background syncの再収集を正とする。失敗した公開をライブの正常評価や`DirectBootEpgPending`解除の根拠にしない。

再試行の回復時間には上限を保証しない。長時間同一番組を視聴しSIの内容が変化しなくても、受理したSI sectionの通知から `TunerController.onSectionIngestedCallback → MaleicacidLiveSession.refreshDynamicSiAndCasFilters → publishLiveProgramSnapshot` を経て再試行入口へ到達する。ただし登録可能な現在snapshotと旧要求区間を覆うauthoritative windowが必要であり、受信停止や根拠不足では実行しない。60秒はcooldownであって受信・JobScheduler・TvProviderの成功期限ではない。プロセスだけの再起動はboot broadcastと同一ではなく、旧process-local要求は復元しない。再作成されたlive sessionの受信、利用者のscan、既に登録されたboot/background job等による再収集を待つ。DirectBoot pendingがない状態ではBootEpgSyncSchedulerは新jobを登録しない。再起動だけで再収集が必ず始まるとは保証しない。

dirty-window queueは全体上限512 windowsの単一LRUとする。超過時は最古entryを破棄する。破棄済みServiceKeyの第二台帳は保持せず、再試行対象はこの有界queueだけで管理する。

SDT-other / NIT-other / BAT 由来で現在 candidate の actual transport に解決できないサービスは、現在 candidate の物理情報で channel insertしない。未登録で Program row が存在しない unresolved transport は scan/maintenance 診断情報に `skippedUnresolvedTransportCount` として記録し、Program provider-dataには書かない。unresolved transport はTISのpublish policy上の結果であって放送由来のProgram意味情報ではないため、解決済み・publish済みProgramについてもその否定値をprovider-dataへ保存しない。unresolved情報だけを根拠に現在candidateのONID / TSID / 物理情報を補完してChannel / Programを生成・更新せず、既存rowの失効・削除は通常のauthoritative snapshot契約だけに従う。

## provider-data と番組行の比較

`Programs.COLUMN_INTERNAL_PROVIDER_DATA` / `Channels.COLUMN_INTERNAL_PROVIDER_DATA` の具体schema、正規化、安定キー抽出、保存上限は `arib_si_engine_rs` のRust serde型・Rust validationと `arib_si_engine_rs/DESIGN_JA.md` を正とする。TIS は保存schemaを再定義しない。

TIS Kotlin は provider-data JSON を `JSONObject.put()` や文字列連結で直接構築してはならない。TIS Kotlin は Rust JNI の build / 正規化 / key extraction API で得たbytesをTvProviderに書く。TIS が JNI へ渡す JSON は Rust builder への入力 DTO であり、TvProvider に保存する provider-data schema ではない。

Program provider-data の top-level envelope、必須フィールド、検証規則、正規化、安定キー抽出は TIS では再定義しない。正本は `arib_si_engine_rs` のRust serde型・Rust validationと `arib_si_engine_rs/DESIGN_JA.md` とする。JSON fixtureは回帰試験ベクトルであり、正本として扱わない。

EIT文字列をTvProviderへ投影する際、TISはARIBの異なるlanguage codeを1つのtitle/descriptionへ連結しない。Rust snapshotが返す`shortEvents[] / extendedTexts[] / extendedItems[]`から`ARIB_SI_EPG_TvProvider投影方針.md`の単一言語選択規則に従って標準列用文字列を選び、候補列はprovider-data builderへ渡す。受信番組名が空の場合も`event-<eventId>`等の架空titleを生成しない。

TIS は `components.video[]`、`components.audio[]`、`components.subtitle[]`、`components.data[]` を provider-data schema として再定義しない。TIS は TvProvider 標準列、`TvTrackInfo`、MediaFormat / AudioTrack / 字幕表示経路へ接続する接着層に限定する。runtimeで選択したmain audio/video要約や`trackId`をprovider-dataへ戻さない。

番組行の不要な更新は、実際に保存する最終 `ContentValues` とTvProviderの既存行を比較して省略する。provider-dataはbytesを比較する。部分EITでは受信済みの列だけを比較し、既存値を保持する列を変更とみなさない。更新区間の廃止行削除と必須照会は既存の権限・再試行契約に従う。


## 現在番組選択

現在番組 resolver は `TvContract.buildProgramsUriForChannel(channelUri, now, now + 1ms)` の時間範囲URIを使用し、TvProvider queryのSQL `selection` / `selectionArgs` は渡さない。このURIが `END_TIME_UTC_MILLIS > now AND START_TIME_UTC_MILLIS < now + 1ms` のoverlapへ絞るため、整数ms時刻では現在番組の `START_TIME_UTC_MILLIS <= now AND END_TIME_UTC_MILLIS > now` と一致する。sort order は `START_TIME_UTC_MILLIS DESC, END_TIME_UTC_MILLIS ASC, _ID DESC` に固定する。サービス照合を通過した行は保存済み `table_id` でp/f actual、p/f other、scheduleなどの順に優先する。同じ優先度ではTvProviderのcursor順を維持する。部分EITの受信で番組行が重なっても、上位p/fの年齢制限を採用する。

ARIB `event_id` は `COLUMN_EVENT_ID` と JSON v1 `programKey.eventId` で扱う。

## CA descriptor / provider-data 直列化

CA_descriptor の raw bytes は Rust parser が元 section から保持し、JNI snapshot DTO に raw bytes として渡す。Kotlin 本番経路 code で CA_descriptor を再構築しない。malformed CA_descriptor は元記述子 / CASメタデータから除外し、サービス自体は保持する。診断情報には `malformedCaDescriptorCount` と table/PID/サービス context を残す。Kotlin側で修復してprovider-dataやCASメタデータに不正な元記述子を入れてはならない。

malformed CA_descriptor の詳細診断は、CAS検出snapshotまたはサービス / channel provider-data診断を一次保存先とする。Program provider-dataには、そのProgram公開時点で参照したservice / CAS意味診断のsummaryとして`malformedCaDescriptorCount`を保存してよい。ただしraw descriptor、table/PID/サービスcontextの完全情報をProgramごとに重複展開してはならない。Program側summaryはCASメタデータや再生可否判定の根拠ではなく、公開時点の診断参照結果として扱う。

## transaction DTO / provider-data SSOT / executor / setup / retry の固定

### Rust JNI provider-data API

TIS Kotlin は provider-data JSON を解釈せず、以下の Rust JNI API 相当だけを使う。

```kotlin
// Kotlin facade。実JNIはclosed JSON result envelopeを返す。
object ProviderDataBridge {
    fun buildProgramProviderData(
        program: ProgramRecord,
        existing: ByteArray? = null,
        updateOnlyExtended: Boolean = false,
        retainMissingShortEvents: Boolean = false,
    ): ProviderDataResult
    fun extractProgramKeyResult(rawBytes: ByteArray): ProgramKeyResult?
    fun buildChannelProviderData(channel: ChannelRecord): ProviderDataResult
    fun decodeChannelProviderData(rawBytes: ByteArray): ChannelProviderDataResult?
}

sealed interface ProviderDataResult
data class Success(
    val bytes: ByteArray,
    val schemaVersion: Int,
    val truncated: Boolean,
    val diagnosticsDroppedCount: Int,
    val descriptionMerge: ProgramDescription.Merge?,
) : ProviderDataResult
data class Failure(
    val errorCode: String,
    val errorMessage: String,
    val schemaVersion: Int,
) : ProviderDataResult

data class ChannelProviderDataResult(
    val canonicalBytes: ByteArray,
    val schemaVersion: Int,
    val serviceKey: ServiceKey,
    val tune: ChannelTune,
    val requiresCas: Boolean,
)
```

Rust JNIのclosed envelopeは`arib_si_engine_rs/DESIGN_JA.md`を正とし、facadeはfield集合・型・成功/失敗の整合を検査してSuccess/Failureへ変換する。入力不正・正規化失敗をIllegalStateExceptionに変換しない。現行requestのCAS根拠欠落もFailureとし、TvProviderWriterは当該serviceのchannel/program書込み・削除を開始せずerrorCode/errorMessageを診断へ渡す。準備に失敗したサービスはcommit対象から除外し、Direct Boot完了根拠にしない。

`ChannelTune` は `deliverySystem`、`frequencyHz`、`streamIdType`、`streamId`、`physicalChannel`、`satelliteBand`、`remoteControlKeyId` だけを持つtyped物理tune復元値とし、`inputId`、表示名、backend名、driver名、px4相対slot等を持たない。channelとTvInputServiceの関連付けはchannel rowのrequired fieldである`TvContract.Channels.COLUMN_INPUT_ID`を唯一のSSOTとする。tune復元前にrowの`COLUMN_INPUT_ID`がcurrent TISの`TvInputInfo.id`と一致することを検証し、不一致rowのprovider-dataを別inputの物理tuneとして使用しない。`decodeChannelProviderData()` は invalid UTF-8、malformed JSON、schema不整合を null または診断付き失敗へ落とす。現行String JNI surfaceではtyped resultを単一JSON envelopeで返し、Kotlinはこのresult envelopeだけを読む。保存済みprovider-data自体の解釈・修復やTAB/hexの第二wire protocolは設けない。

`inputJson` は Rust builder への入力 DTO であり、TvProvider に保存する provider-data schema ではない。最終JSONバイト列、正規化、安定キー抽出はRustが行う。provider-data単体のdigestまたはsignatureは返さない。

`rawBytes` は任意バイナリではなく、既存 TvProvider に保存済みの JSON v1 UTF-8 バイト列を指す。Kotlin は `String(rawBytes)` などで再解釈してから Rust へ渡してはならず、TvProvider から取得した `COLUMN_INTERNAL_PROVIDER_DATA` の BLOB バイト列をそのまま Rust JNI 境界へ渡す。TvProvider が文字列として返した場合の互換補助は、UTF-8 バイト列へ戻すだけに限定し、Kotlin側でJSON構造を解釈・再構築してはならない。

`extractProgramKey(rawBytes)`、`decodeChannelProviderData(rawBytes)`は、invalid UTF-8またはmalformed JSONをKotlin側で修復しない。Rustは診断付き失敗、key抽出失敗、またはchannel decode失敗へ落とし、通常実行経路で例外やpanicに変換しない。provider-data bytesだけのdigest APIと`ProviderDataResult.signature` / `contentDigest`は設けない。

### 診断情報 schema

Descriptor診断の機械検証規則は `arib_si_engine_rs` のRust serde型・Rust validationを正とする。TIS は `ProgramProviderDataV1.diagnostics.descriptorDiagnostics[]` 配下のオブジェクトを別 schema へ変換せず、Rust JNI が返した provider-data JSON 内の診断情報を保存する。ARIB視聴年齢制限は`ratings[]`にraw構造化値を残し、Android対応可否や写像結果はprovider-dataへ戻さない。TIS Kotlin は descriptor diagnostic JSON を独自生成しない。

### provider-data 保存上限

provider-data の soft limit / hard limit、診断情報・長文補助情報の切り詰め規則、切り詰め時の診断 key は `arib_si_engine_rs/DESIGN_JA.md` と Rust provider-data 実装を正とする。TISは保存前にRust JNIが返したbytesをそのまま扱い、Kotlin側で独自の切り詰めschemaを定義しない。

### SectionEvent 入力上限

TIS の PSI/SI section path は allocation 前に `SectionEvent.dataLength` を検証する。`MAX_SECTION_BYTES` は 4096 bytes とし、`dataLength` が 1..4096 の範囲にある場合だけ ByteArray 確保と `AribSiEngine` / CAS / Program publish への投入を許可する。section read size 不一致、0 length、負値相当、4096 bytes 超過は parser に渡さず診断カウンターに記録する。

### transaction DTO API

`AribSiEngine` 呼び出し側は複数 snapshot を合成してはならない。本番経路は用途別typed DTOを使う。Program/CAS等の完全snapshotはRust `BulkSnapshotDto`からcodegen生成Kotlin `BulkSnapshotDto` / nested DTOをJNIで直接構築する。`serviceRegistrationSnapshot()`は、Rust側の用途非依存な`SiCollectionSnapshotDto`をTISのchannel-registration用domain snapshotへ投影する。Rust側DTOは同じcollector stateから一回で構築し、event本文・event descriptor・CAT詳細等の反復SI判定に不要な大容量factをJNI objectへ投影しない。`SiCollectionSnapshotDto`はdiscovery stage / table requirements / transport facts / EIT instance / service semantic facts / parser diagnosticsだけを持ち、channel登録可否そのものはTISが判定する。Rust→TIS runtime境界は`../開発規則.md`の同時更新不変条件に従い、異なるRust/Kotlin版を組み合わせるための`schemaVersion` negotiation、旧snapshot DTO decoder、互換fallbackを持たない。DTO変更はRust/Kotlin/試験/設計を同一変更で更新する。engineから受け取るpolicy入力は`ServiceSemanticFacts`・event・EIT instanceの放送/受信事実であり、`ProgramPublishability`等のTIS product policyをRust側DTOに持たせない。

```kotlin
data class ExcludedEventDescriptorFacts(
    val serviceKey: ServiceKey,
    val stableIdentity: String?,
    val eventId: Int,
    val source: AribProgramSource,
    val descriptors: AribEventDescriptors,
)

data class ProgramPublishSnapshot(
    val discoveryProfile: Int,
    val authoritativeProgramKeysByService: Map<ServiceKey, Set<String>> = emptyMap(),
    val ingestSequence: Long,
    val events: List<AribEvent>,
    val updateWindows: List<EpgUpdateWindow>,
    val semanticFactsByServiceKey: Map<ServiceKey, ServiceSemanticFacts>,
    val descriptorDiagnostics: List<DescriptorDiagnostic>,
    val parserDiagnostics: List<ParserDiagnostic>,
    val malformedCaDescriptorCountByServiceId: Map<ServiceId16, Int> = emptyMap(),
    val eitInstances: List<EitInstanceState> = emptyList(),
    val excludedEventDescriptorFacts: List<ExcludedEventDescriptorFacts> = emptyList(),
)

fun takeProgramPublishSnapshot(): ProgramPublishSnapshot
```

```kotlin
data class TableRequirementStatus(
    val component: String,
    val originalNetworkId: Int?,
    val transportStreamId: Int?,
    val serviceId: Int?,
    val required: Boolean,
    val complete: Boolean,
)

data class ServiceRegistrationSnapshot(
    val discoveryStage: Int,
    val tableRequirements: List<TableRequirementStatus>,
    val services: List<AribService>,
    val actualTransports: Set<TransportKey>,
    val actualTransportMetadata: List<AribTransport>,
    val semanticFactsByServiceKey: Map<ServiceKey, ServiceSemanticFacts>,
    val diagnostics: List<ParserDiagnostic>,
    val eitInstances: List<EitInstanceState> = emptyList(),
)

fun serviceRegistrationSnapshot(): ServiceRegistrationSnapshot
```

`serviceRegistrationSnapshot()`はscanのpoll deadline内で反復取得するため、full `BulkSnapshotDto`を経由しない。Rustの用途非依存な`SiCollectionSnapshotDto`をtransport shapeとし、EITの完成判定に必要な`eitInstances`は含めるが、Program公開用`events` / descriptor本文は含めない。registrationという利用目的はこのTIS境界より下へ持ち込まない。snapshot作成中も同一parser state lockで一貫性を保ち、別readの合成やcached shadow stateを追加しない。

```kotlin
data class CasDiscoverySnapshot(
    val services: List<AribService>,
    val caMetadata: List<CaMetadata>,
    val pmtPids: Map<ServiceKey, TsPid>,
    val catEmmPids: List<TsPid>,
    val diagnostics: List<DescriptorDiagnostic>,
    val malformedCaDescriptorDiagnostics: List<MalformedCaDescriptorDiagnostic> = emptyList(),
)

fun casDiscoverySnapshot(): CasDiscoverySnapshot
```

`ingestSequence`はsection ingestにより意味stateが更新された順序であり、snapshot read回数ではない。readするたびに増える`snapshotGeneration`は設けない。discovery stage、table requirement status、services、CA、diagnosticsは一回取得した同じimmutable native transactionから用途別DTOへ投影し、stageやCAS用serviceを別JNI readで再取得しない。

`MalformedCaDescriptorDiagnostic` は、少なくとも `pid`、`tableId`、`tableIdExtension`、`serviceId`、`elementaryPid`、`scope`、`offset`、`declaredLength`、`actualRemainingLength`、`reason`、`rawPrefixHex` を持つ。詳細診断の一次保存先は CAS discovery snapshot とし、Program provider-data は `malformedCaDescriptorCount` summary だけを保存する。

`takeProgramPublishSnapshot()`は、同じロック内で一回取得したimmutable native transactionからevents / EIT instance / service semantic facts / 診断情報を読み、Kotlin policyでupdateWindowsを投影する。区間queueのdrainは行わない。LiveSessionの現在番組判定・視聴年齢制限判定・映像メタデータ補完は、live refreshで取得して保持した`LivePlaybackSnapshot.programs`を使い、途中でnative transactionを再読しない。`snapshotEvents()`と`takeEpgUpdateWindows()`を別々に呼んで合成する経路は設けない。

`events`は公開policyを通過した候補だけとし、除外eventの完全な記述子事実は`excludedEventDescriptorFacts`へ保持する。この診断専用DTOは`AribEvent`ではなく、MapperのProgram入力へ渡さない。`descriptors.diagnostics.descriptorFactsCanonicalJson`はRustの構造化事実をそのまま保持し、不正parental descriptorの全raw bytes・entries・parse statusを64-byte診断prefixへ置き換えない。公開可否を再判定する第二policyや、診断専用の再parseは設けない。

eventの宣言descriptor loop長がsection残量を超える場合も、CRCを除く受信済みloop範囲を共通Rust parserで解析し、境界内で読める記述子事実を保持する。`descriptors.diagnostics.truncatedDescriptorLoop`はその場合だけ`AribTruncatedDescriptorLoop(declaredLength: Int, rawBytesHex: String, parseStatus: String)`を持つ。rawBytesHexは受信済みloop全体、parseStatusは`TruncatedDescriptor`とし、未受信bytesを補完しない。この診断専用情報から公開・削除権限を復元しない。

通常bulkの`programKey` / `stableIdentity`とKotlin `AribEvent` / `ExcludedEventDescriptorFacts`のstableIdentityは、`DEFINED` / `UNDEFINED_TIME`だけに値を持ち、それ以外はnullとする。raw eventIdとServiceKey、記述子事実はキー不在でも保持する。MapperはキーがないeventをProgramへ昇格させず、raw eventIdから補完しない。

廃止 snapshot wrapper は本番経路・公開通常境界・product build に残してはならない。テスト専用に必要な入口は test source または test-only 可視性に隔離し、本番 APK / JNI API / release API から参照不能にする。

### LiveSession / PlaybackPipeline / Scan の直列化

字幕管理データで判明する言語は字幕トラックとrendererの選択に反映する。同じ字幕ESを受けるPES Filterは言語に依存せず、言語の判明・切替だけでAV再生世代を更新しない。

Sessionの通常再生開始は、選択済みAVに映像がある場合、有効なSurfaceを必須とする。Surface未設定または無効なら`Starting`への遷移・Controllerへの開始要求を行わず、既存再生状態と失敗履歴を保持して待つ。SI更新、CAS準備、視聴制限解除などの再評価でも同じ入口を通す。有効なSurfaceの設定時は既存の再評価経路から開始でき、別の予約・再試行履歴は持たない。音声のみの選択にはSurfaceを要求しない。音声のみの再生中はSurface着脱だけで再生状態・音声資源を停止せず、映像付きの音声トラック切替では、映像世代を維持する音声PID-only切替を妨げず、全再生成が必要な場合だけPipelineの実Surfaceを確認して新しい再生世代を発行しない。Surface遷移では同じserviceの再生状態が保持する実際の入力選択を現在世代の選択の正本とし、SIの一時未取得やservice種別との不一致だけで音声のみの予約を取消さない。再生入力がない場合だけ現在SIのservice種別を使う。予約実行時は引き続き最新のSI等を再評価する。失敗した選択変更はSessionが元の選択へ戻す。Pipeline側のSurface検査は、Sessionでの確認後に資源が無効化され得るため維持する。Sessionの開始可否と、Pipelineが実際に使用する資源の有効性確認を同じ保証とは扱わない。

ライブ選局開始直後は`AribSiEngine.reset()`後の新generationでSI sectionがまだ一件も確定していない期間を通常の`TUNING`状態として扱う。`ServicePolicyDecision.state`を`PENDING / READY / UNSUPPORTED / INVALID`のtyped stateとして正本化し、診断文字列`reasons`を制御分岐へ使用しない。再生状態が`Idle`で直前のSI判断も`PENDING`である初回待ちに限り、対象service未観測かつ`PENDING`の間は再生不能へ変換して`VIDEO_UNAVAILABLE_REASON_UNKNOWN`を通知してはならない。確立済みSIが矛盾PMT等で`READY`から`PENDING`へ失効した場合は初回待ちへ戻さず、既存CAS transactionでmetadataとECM/EMMを退役し、再生停止・字幕終了・利用不能通知を行う。section ingest後に同じlive generationで再評価し、`UNSUPPORTED` / `INVALID`またはCAS/playbackのterminal failureが確定した場合だけunavailableへ遷移する。

### 再生障害後の再開判断と予約

再生の再試行可否・待機時間・映像のみへの切替方針・再開予約は既存Session ownerだけが所有する。PlaybackPipelineは障害の事実と旧generationの停止・解放結果を通知し、自分で再開を予約しない。Controllerは現在のtuneとservice/CASを照合する。Sessionは予約実行時に通常の開始入口から最新のSurface、信号、SI、CAS、視聴制限、選択trackを再評価する。障害発生時のtuner/channel/selectionを保存した下層の直接再開経路は使わない。

| 障害・条件 | 停止完了後の方針 |
|---|---|
| 構成済みCodecへの圧縮入力欠落 | 同じ選局の最新構成で再試行可能 |
| 現再生世代のCodec生成・入出力で同期例外またはcallbackが示すrecoverable/transientエラー（ERROR_RECLAIMEDを除く） | 全再生世代を再試行可能 |
| Codec構成期限、初回出力期限、映像出力失敗 | 再試行可能 |
| 回復不能な音声経路障害で映像あり | 音声を無効にし映像のみで再開。自動的な音声再有効化はしない |
| 回復不能な映像障害、音声のみサービスの回復不能音声障害、非対応構成 | 終了 |
| ERROR_RECLAIMED、資源喪失、CAS未準備・エラー、Surface無効、視聴禁止 | 障害timerでは再取得・再開しない。既存の外部条件更新経路に従う |
| 停止・解放失敗、予約投入失敗 | 終了。未解放資源の所有を維持し、新世代を作らない |

`MediaCodec.stop()` の同期例外で初めて資源回収が判明した場合も、親Codecの解放を行い、停止完了後に元の再試行理由より同じ世代の回収を優先する。

通常の `IllegalStateException` にCodecの回復区分は含まれない。現世代の `onError` を先に処理できた場合は、その例外が示す回復区分を用いる。映像の同期状態違反だけで停止を開始した場合は、後着したcallbackと同期例外の対応を推測せず、終了した世代を再開しない。

再試行の受付時と予約実行時は、失敗した試行の入力に映像がある場合だけ有効なSurfaceを必須とする。音声のみの再生は映像Surface未設定・無効を理由に回復可能なCodec障害の再試行を拒否しない。失敗世代とtune generationの照合は従来どおり維持し、再開時の現行service・SI・CAS・選択trackは通常の開始入口で再評価する。

再試行は停止完了の通知をSessionが受理してから300ms後に一件だけ予約する。これは既存Sessionの待機時間を統一経路へ引き継ぐ製品値であり、即時の再生成反復を避け、再試行開始頻度を最大約3.33回/秒以下に抑える。AOSP/ARIB要求値、負荷低減の最適値、実機回復時間の保証ではない。持続障害では間隔を置いた再試行が続く。通算一回の履歴では再試行を拒否せず、映像一枚・queue空・診断counterによる回復成功推定や権利復活処理を設けない。300msの実機負荷妥当性は統合試験で判定する。

予約は既存Session handlerとexecutorで実行する。同じ失敗世代の重複通知は予約を増やさず期限を延長しない。予約中のSI更新だけで開始を前倒しせず、音声無効化による選択変更も待機時間を迂回しない。Sessionの現在tune generation、同じ失敗試行とplayback generation、Failed状態、release状態を実行前に照合する。stop、別tune、release、Surface無効化、信号喪失で予約を取り消し、後着timerも同じ照合で無効にする。予約は実行・取消時に消費し、後の別障害を過去の履歴だけで拒否しない。

Pipelineは旧世代を停止・解放した後に元generation付き障害を通知する。停止で進んだ世代を失敗元に付け替えない。再試行可能な障害と停止・解放の失敗を型付きで区別し、PLAYBACK_RECOVERY_FAILED全体を再試行可能に分類しない。未解放資源は既存ResourceCleanupへ保持し、次の停止・解放で回収する。停止済み資源を再開入口で重複停止せず、解放完了を確認してから新しいplayback generationを発行する。

圧縮入力欠落時、Sessionが再試行を予約できた場合は映像利用不能理由をBUFFERINGとし、予約できない場合はUNKNOWNとする。初回映像通知の受付時は、Sessionの待機世代とPipelineの現在世代の両方を照合し、既に停止した世代を利用可能に戻さない。

Sessionは待機中に既存の映像利用不能通知を出し、再開後は新世代の出力根拠を受け取ってから利用可能を通知する。再試行の予約だけで利用可能に戻さない。新worker、第二queue、別の回復ownerは追加しない。有限の入力保持予算は維持し、この変更で48件等の数値を増減しない。

MediaSync音声エラー、AudioTrack初期化失敗、回復不能な音声decoderの入力・出力失敗もPipelineが停止してからSessionへ通知する。映像のある世代では`AUDIO_FALLBACK_REQUIRED`を通知し、Sessionが音声無効化と再開予約を行う。audio-onlyは元generationへ音声再生不能を通知して終了する。音声の構成・初回出力期限は映像と同じ期限障害として再試行する。映像のみへの移行に必要な文脈を失った場合、停止・解放で例外が発生した場合は`PLAYBACK_RECOVERY_FAILED`を通知し、再開予約を行わない。

音声出力先・PCM形式変更は障害後の再試行ではなく既存graphの再構成であり、Pipeline内の同期再構成と世代結果通知を維持する。この経路は再試行履歴や予約を持たない。

再生成が例外を投げず失敗StartResultを返す場合は、Sessionの再生成結果受理経路が外部通知を所有する。元generationを照合して開始結果を既存状態へ反映し、Failedを確定し字幕世代を失効させた後に`notifyVideoUnavailable(UNKNOWN)`を呼ぶ。video filterとaudio-only filterの開始失敗を含む。Sessionが予約から通常の開始入口を呼ぶ場合も、開始結果の受理・状態確定後に失敗を通知する。新generationを受理する前に届いた開始途中の通知だけへ依存しない。成功結果と古い元generationの結果ではこの失敗通知を行わない。

通常の再生開始と音声トラック切替の同期要求では、開始中の例外を発行済みgeneration付き失敗結果へ変換し、呼出元Sessionが同じ状態確定・字幕失効・再生不能通知を行う。失敗例外でStartingや旧Startedを残さない。Failed確定済みgenerationへ遅延した開始途中の失敗通知が届いても、外部通知を重複させない。開始前の入力拒否は従来どおりgeneration未発行として旧状態を維持し、未解放資源は既存所有者に残して後続のstop/releaseで再試行する。

MediaCodec output bufferとMediaEventは、framework releaseが成功するまでTIS側の所有参照または既存ResourceCleanupのrelease actionを保持する。release失敗をログだけで破棄せず、次のstop/restart/releaseの既存cleanup retryで再試行する。audio outputはMediaSync consume callbackやqueueAudio失敗でreleaseが失敗した場合もoutstanding mapから先に除去せず、release成功時だけ該当bufferIdを除去する。stop時も失敗したoutputを一括clearしない。MediaEventも同じResourceCleanupへ失敗actionごと移し、未完cleanupが残る間は次generationの開始・release完了を成功扱いしない。新しいcleanup ownerや独立schedulerは追加しない。

AudioTrackの生成、音量設定、MediaSyncへの接続、routing listener登録は一つの初期化として扱い、全て成功した後だけ再生用AudioTrackを確定する。二重音声の放送factがあっても、新しい出力で主・副が左右独立のPCMとなることを確認できなければ主副モードを要求しない。通常PCMを出力できる場合はそのAudioTrackで再生を継続し、音声track一覧にも通常再生可能な物理ESを反映する。任意の主副モードを適用できず新しいtrackが通常出力のままである場合も同様とし、選択の成否は音声track通知の契約に従う。既に適用した旧モードが失効し、その解除にも失敗した場合は前掲の音声停止・回復契約に従う。必須の初期化処理の途中例外では生成済みtrackと部分登録listenerを既存cleanup所有者へ渡し、output-format callbackの例外境界から音声失敗処理へ進む。旧generationを終了してSessionへ通知し、AVならSessionの予約からvideo-only新generation、audio-onlyなら再生不能へ遷移する。解放失敗は既存ResourceCleanupに保持する。未接続のAudioTrackでcallback処理を継続しない。

AV・字幕・文字スーパーのFilterも、取得直後から設定・開始を同じ初期化処理で囲む。設定値の構築、configure、startの途中例外と失敗戻り値では、当該Filterのcallback受理用参照を先に外し、停止・解放を試行する。解放失敗は既存ResourceCleanupへ保持し、部分初期化したFilterを未所有のまま失わない。AudioTrackとFilterは同じ準備・確定・巻戻し処理を使用し、資源の所有者を追加しない。

`MaleicacidLiveSession` は lifecycle/control優先かつdata callback未処理数が有限のsession-level serial executorを持ち、currentサービス、generation、track state、unblock state、latest videoメタデータ、`ProgramPublishCoordinator`へのアクセスを同一executorに閉じる。TIF `onTune()` はURIと解放状態だけを同期検証してacceptedなら即時に返し、tune/reset/filter/CAS/SI初期化をsession control taskとして非同期実行する。zappingで複数のaccepted tuneが到着した場合は実行中1件に加えてlatest URIだけを保持し、中間の未実行tune要求をcontrol queueへ積み上げない。accepted後の初期化失敗はprocessへ例外を伝播せず同sessionのterminal unavailableへ閉じる。同期control待ちは有限budgetを持ちtimeoutなしの`Future.get()`を使用しない。section ingest後のlive refreshは同時に1件だけqueue/runningとし、実行中の追加ingestは終了後の1回の再評価へcoalesceする。AV開始lifecycleはSessionが`Idle / Starting(request) / WaitingFirstOutput(request,generation) / Started(request,generation) / Failed(request,generation?) / Stopped`のsealed stateを一つだけ所有する。再生要求 `PlaybackStartRequest` とpipeline generationは、この状態の該当する要素だけに保持する。遷移判定は状態を持たない純粋関数とする。TunerController、PlaybackPipeline、parental receiverのコールバックは直接state mutationせず、session executorにenqueueする。

同期controlの待機期限は開始済みtaskにも適用する。待機超過では未開始taskの取消し可否を先に確定し、その後に取得時点のowner Java stackを原因例外へ添付する。stackの採取時点はtimeout発生と同時であるとは表明せず、native内部の待機箇所や根本原因の確定にも読み替えない。未開始taskは実行権をatomicに取消し、開始済みtaskは取消し済み・未実行と偽らず`ControlResultUnknownException`で結果未確定として返す。割込みも同じ開始状態の区別を保つ。terminal cleanupのshutdownで未実行の通常control/cleanup controlを破棄する場合も、既存の破棄通知から同じ開始phase CASでcancel完了させ、callerへCancellationExceptionを返す。shutdownによる取消しを待機期限超過として報告しない。開始済みtaskの実行・資源所有権は元のexecutorに残し、session/playback/captionの呼出し境界は既存の解放flagを立て、同じownerへ既存の解放入口をqueueする。これにより後続data callbackを拒否し、遅延実行が終了してから同じownerで後片付けする。TIF同期Booleanは操作の成功を表明せず、当該sessionを閉鎖する。後片付け失敗は既存の未完解放を保持し、解放を再試行する入口を捨てない。字幕のterminal cleanupではpresentation epochを不可逆sentinelへ直接fenceし、新epochを発行しない。表示clearを含む後片付けが成功した後だけexecutorを停止し、失敗時は同じownerで再試行する。別executorや別資源所有者へ未確定taskを移さず、callerを無期限に待たせない。

`PlaybackPipeline` は lifecycle/control優先かつdata callback未処理数が有限のplayback-level serial executorを持ち、`setSurface()`、`setVolume()`、`start()`、`switchAudio()`、`stop()`、`release()` の state mutation を同一 executor に閉じる。同期control待ちは有限budgetを持ち、timeoutなしの`Future.get()`を使用しない。filter、block model decoder、MediaSync、MediaSync input Surface、AudioTrack、generation、surface、未返却audio buffer id、availability arm sequenceの変更を呼び出し元スレッドで直接行わない。release後のqueued taskはreleased flagとgenerationで破棄する。

MediaEvent/PESを保持するFilter入力は既存data予算へ課金する。decoderのbuffer返却・入力可能通知、MediaSyncのconsume等の進捗通知と回収・期限通知は同じownerの既存control経路へ渡し、Filter入力の予算飽和だけで全再生を終端しない。字幕PESの容量喪失・overflow・読取り失敗では、同じownerでcurrent Filter参照を失効させ、continuity lostを通知し、旧Filterを既存close/ResourceCleanupで退役させる。解放完了を確認してから既存生成入口で同じstream/trackの新Filterを設定・開始する。flush後の同一FMQ再利用は行わず、旧待機通知・回収中の通知・未読bytesを新Filterの入力へ読み替えない。解放・再生成失敗時は字幕入力を閉じたまま診断し、解放義務は既存cleanupへ保持する。別owner、別queue、callback内の待機は追加しない。

TIFの`Session.onSetStreamVolume(volume)`は各Live sessionが所有する相対音量要求であり、初期値を`1.0f`、受付範囲を`0.0f..1.0f`とする。範囲外は同区間へclampし、system/master volumeや他sessionの音量を変更しない。Session executorで保持した値をPlaybackPipeline executorへ渡し、現在のAudioTrackへ適用する。音声track切替、decoder再起動、video-only fallbackからの復帰などでAudioTrackを再生成するときも、そのsessionが保持する最新値を新しいAudioTrackへ一度適用してからMediaSyncへ接続する。音声経路が未生成の時点の要求も捨てず、次回生成時に適用する。

`ChannelScanManager` は`ActiveScanTask(generation, purpose, context, cancelRequested, controller, engine)`を一つのatomic referenceとして所有する。running boolean、active generation/purpose、controller、engine、contextを別fieldに複製しない。cancel / cleanup taskは取得した同じtask identityにだけ作用し、stale cleanupが後続scanを変更してはならない。Tuner Framework/TRMへ渡すpriority hintは`ScanPurpose`から全列挙で一意に決め、setup scanを`PRIORITY_HINT_USE_CASE_TYPE_SCAN`、boot EPG同期・r53の定期EPG更新・background maintenanceを`PRIORITY_HINT_USE_CASE_TYPE_BACKGROUND`、liveを`PRIORITY_HINT_USE_CASE_TYPE_LIVE`とする。frontend等のハードウェア資源の割当・回収はTRMに委ねる。起動時同期・定期保守の延期と、r53の指定時刻のEPG更新の開始判定は、後述の「Direct Boot の保留処理とライブセッションの優先順位」に従う。

r53では、起動後の同期とは独立して、端末の現地時刻で毎日1回、登録済みチャンネルのEPGを取得する。初期値は23時・全登録局。入力の設定画面で時刻と対象局を変更できる。Androidの非正確アラームが単発ジョブを登録するため開始時刻は前後しうる。起動後同期と指定時刻の取得は既存の走査資源・時間上限を共有し、p/fと受信できたscheduleをTvProviderに保存する。視聴中も受信中のTSから登録局向けのp/fとscheduleを同じ公開経路で更新する。scheduleの部分受信には削除権限を与えず、同じ受信集合では現在・次番組を優先する。

scan用TunerにもTuner Framework標準のresource-lost listenerを登録し、callbackのtune generationがそのscan candidateのactive generationと一致する場合だけ当該taskを`RESOURCE_LOST`で終端する。TunerControllerはresource-lost受付時に既存のtuneAcceptedをfalse、currentTuneをnullにして、caption言語・時刻のlogical状態も失効させる。以後の同世代section配送と重複lost通知は拒否する。scanはCasController、MediaCas session、Descrambler、ECM/EMM filterを所有しない。PMTの購読はPATで、地上波EITの購読はSDT actualで更新する。scanのdynamic PMT filter更新待機後にもlost通知を確認する。

dynamic Section Filter の追加は framework の `Tuner.getDemuxCapabilities().getSectionFilterCount()` を同時利用上限の正本とし、現在所有中の **Filter object数** と追加要求が生成するobject数を足して事前検証する。PID数を代用しない。特にTDT/TOTは同一PID 0x0014で2つのSection Filter objectを使用する。容量超過が事前に確定している場合は `Tuner.openFilter()` を呼ばず、そのPIDを当該tune generationの動的filter開始失敗として記録する。

地上波の選局後は別demuxの利用で公称上限より先に `openFilter()` がnullを返す場合もある。必須Filterまたは巡回順で先に受信すべきEITは、自分が所有する低優先のEITを1枠解放できたとき、その枠を使って1回だけ再要求する。地上EITのopenがなお拒否されたPIDは、次のSDT actual先頭sectionで再評価する。必須PMTのSDK open拒否は、正常なPATの再送で再評価する。先に通常openを試し、他demuxの解放後は受信中のEITも維持する。configure/start失敗はこの再評価に含めない。

PMT / ECM / EMM の動的filter開始失敗は `{tune generation, filter用途, PID}` ごとに保持し、同じgenerationで同じPIDが要求集合に連続して残る間は section callback ごとに再試行しない。同じPIDが要求集合から外れた時点でその用途の失敗記録を破棄し、後に再追加された場合は1回だけ再試行できる。新しいtune generationでは全失敗記録を破棄する。ただし地上波PMTのSDK open拒否だけは正常なPATの再送で再評価し、configure/start失敗は従来どおり抑制する。失敗を正常なfilter開始として扱わない。setup / explicit rescanがこの失敗記録で管理するのはPMTである。その後、再生停止、section filter解放、各caption parser解放を全件試行し、成否にかかわらずlost generationを上位callbackへ一度通知する。未解放filter/caption parserは既存の所有mapへ残して後続cleanupで再試行する。primary/suppressedの失敗は通知後に診断し、controller executorと選局失効を維持する。ChannelScanControllerは既存のactive/lost generationと公開lockをScanGenerationFenceへ集約し、通知後のSI snapshot取得とTvProvider publishを拒否して残りcandidateへ進まない。収集ループ終了時のfilter再解放も失敗した場合は失敗を診断へ残し、終端理由RESOURCE_LOSTを一般例外や成功へ上書きしない。資源喪失を観測していない収集失敗は従来どおり伝播する。遅延した旧generationのresource-lostは後続candidate/taskへ伝播させない。setup scanは上位へ失敗を返し、利用者または正規setup flowの再要求を待つ。boot EPG同期はpendingを維持して既存schedulerへ再試行を返し、background maintenanceは失敗終了して次の既存scheduleに委ねる。TIS独自の優先度、resource pool、即時再取得loopは追加しない。

PID 0x0012のEITフィルタはsetup scanではp/f actual（0x4e）に限定し、ライブとEPG取得ではscheduleも受ける。p/f other（0x4f）は登録済み局の現在・次番組を補完する。 有効な時刻を持つp/f otherと基本scheduleは空の番組名でも既存の行投影に渡す。短形式記述子の番組名または概要が明示的に空なら新規・更新とも対応する標準列にNULLを保存し、短形式記述子が未受信の部分更新ではその列を維持する。同じ放送回の既存BLOBに短形式候補があれば元の順序で保持し、長い説明の言語選択にも用いる。拡張scheduleは長形式の情報を持つ場合に詳細更新へ渡す。基本情報はp/f actual、p/f other、scheduleの順に優先し、削除区間はp/f actualだけから作る。同一サービス・event ID・開始時刻の拡張記述子は基本情報と独立に更新する。TISは公開する番組行に同じ放送回の詳細候補を対応付ける。詳細候補と保存済み値の言語別の採否はRustが判定する。標準の長い説明は、統合後のshort候補の表示言語に対応する拡張本文・項目と基本側の映像・音声等の補足を合わせて投影する。別々の公開で基本や詳細が更新された場合も同じ順序とする。衛星EPG巡回では、同一巡回中に他TSのp/f otherとschedule otherの先頭表を安全に取得し、対象サービスすべてで公開が確定した場合、その選局を省く。setupではPAT Section受理時に限りPMT PID集合を再評価し、非PAT SI入力やCAS状態変更による不要な再評価をしない。PATによる集合の追加・削除と同一要求の開始失敗再試行抑制は従来の動的Filter更新契約を維持する。SIのSDT完成要件、CAS判断、単一ownerを変更せず、SDT専用枠・別executor・追加Semaphoreも導入しない。

番組詳細の公開では、TISは同じ放送回の受信候補と表の安全な完成をRustに渡す。番組を含まない空表は、TR-B15の表配置に沿って掲載初日を照合できる場合だけ、その放送回の観測として渡す。Rustが言語別の保持・置換・消失を決め、TISはその結果を標準列に整形する。詳細だけの更新では番組名・時刻を保ち、収集が部分的な場合は番組行を削除しない。受信から永続化までの遷移条件は [SI設計の番組投影](../arib_si_engine_rs/DESIGN_JA.md) に定める。

地上波の初期FilterはH-EIT（PID 0x0012）を含む7個とする。現在の完成したSDT actualに従い、M-EIT（0x0026）・L-EIT（0x0027）のp/f actualを受信する。SDT actualを受けるたびに、選局中または巡回対象のうちp/f送出を宣言し、安全なp/fが揃っていない局・送出元PIDを優先する。宣言した層を同時に開けないときは、現在のSDT actualの先頭sectionを受信するごとに購読順を回し、受信不良の層に枠を固定しない。残りの枠を対象局の他の層、続いて他局の宣言層に割り当てる。SDTから層が確定しない間はH-EITを受ける。PMT・ECM・EMMに枠が必要なときは低優先のEITから解放し、必要PIDが減ったら空いた枠に現在の宣言層を戻す。Mのみの対象ではHの枠をMへ切り替える。受信できなかった表の完成は推定しない。衛星では従来のEITフィルターを使う。 地上波のp/fは安全なsectionをPID・局・表・版で照合して統合する。各PID固有の番組を残し、重なる番組と現在欄は安全な基本送出種を優先する。TR-B14第4分冊表13-4に従い、SDT actualが宣言したL、M、Hのうち先頭の種がその局の基本送出種となる。地上波の固定局p/f収集と削除確定には、その局の宣言した全PIDの必要sectionが安全に揃うことを要する。


TunerControllerのcontroller executorは単一thread ownerを維持する。scan deadline後のfilter解放、retune reset、release等のblocking lifecycle/control境界をsection処理より優先するため、controller内部taskは「blocking lifecycle/control」と「drain済みsection data mutation」の2クラスで直列化し、controlを未実行data mutationより先に実行する。同一クラス内は投入順を維持し、実行中taskは割り込まない。Tuner Frameworkの`FilterCallback`自体はdrop可能queueへ渡さずcallback入口で直ちに`SectionEvent.dataLength`へ対応する`filter.read()`を実行してframework filter bufferをdrainする。読み出したsection bytesだけをcontroller data classへ非同期に渡す。Frameworkのcallback lockを保持する入口でowner完了やpermitを待たない。drain済みdata mutationは現行実装で最大16件の未処理taskへ有限化する。これはTIS自身が保留するSectionの際限ない増加を防ぐ暫定の製品実装上限であり、ARIBのtable数上限でも、HALが持つ64 KiBのSection Filterバッファと同じ容量を予約する契約でもない。最大Section長4 KiBとの除算は16という整数を説明するだけで、入力burst・ownerの処理時間・制御処理の占有時間に対して16件が必要十分であることを証明しない。controlの処理中などに16件へ達した場合はPAT/PMT/SDTも破棄され得るため、既存SectionIngestControllerのtransport診断で損失を計測し、不要なEIT入力と非PATによるPMT再評価を抑制する。収集側は未完了診断と、再送によって完成した場合の診断の双方から喪失を観測できる。Frameworkの`Filter.STATUS_OVERFLOW`はController受付拒否とは独立した喪失として既存`SectionIngestController`が計数する。ControllerのSection data受付拒否時も、既存control executorでFilter実体・tune generationを再確認して現行Filterの拒否だけを計数する。TunerControllerはFramework callback中でownerを待機せずcontrolを投入し、現行Filter実体・tune generation・受付済み状態をowner上で確認してから計上する。失効済みFilterやoverflow以外のstatusは計上しない。scanは候補の選局開始前に喪失counterのsnapshotを取得し、当該候補の差分だけを候補診断に使用する。最終状態がCOMPLETEでもその候補に喪失があれば診断を残す。新しい診断owner・queue・workerは追加しない。未読callbackやsection payloadを無制限queueへ蓄積せず、拒否した入力をparserへ配送済みとは扱わない。resource-lost、tune event、scan callback、CAS ownership callbackはcontrol classへ固定する。control境界でfilter集合またはgenerationが失効した後のdrain済みsectionは既存のfilter identity / generation照合でparser投入前に破棄する。これはTuner Framework/TRMのhardware arbitration priorityを再実装するものではない。

BS事前stream-ID探索も一つのStreamIdDiscoveryOperationにgeneration・結果・待機完了を所有する。Tuner.scanとcallback・資源喪失・cancelは既存controller executorへ直列化し、latch待機だけを呼出元で行う。中止していない探索で`onLocked()`を受けたときは同じsettings / `SCAN_TYPE_AUTO`の`Tuner.scan()`を正確に一度再発行してHALのscan継続契約へ進み、`onScanStopped()`までは結果を確定しない。重複`onLocked()`は再発行しない。明示tune前でtuneAcceptedがfalseでも探索中のresource-lostを受け付け、待機を解除してRESOURCE_LOSTをScanGenerationFenceへ渡す。喪失後のstream-ID報告、候補展開、後続explicit tune、SI収集・公開を拒否する。cancel失敗でも喪失結果を別理由へ書き換えず、未解放operationは既存ownerに残してreset/closeで再試行する。古い待機の終了は新operationをcancelしない。探索の受信結果はSCANNINGから一度だけ確定する。正常停止はonScanStoppedのみで確定し、onProgressの100%では待機を解除しない。停止・timeout・開始失敗・取消し・喪失で結果確定後は遅延IDを拒否する。明示取消しはnative cancelのSUCCESS後だけ確定し、非SUCCESS/例外ではownerを保持する。受信結果と未解放ownerへの喪失通知は別の寿命とし、停止・timeout後もownerが残る間のresource-lostを上位fenceへ一度だけ通知する。確定済み受信結果は書き換えず、scan全体の喪失終端と公開拒否はScanGenerationFenceを優先する。onScanStoppedを受けてSTOPPEDへ到達してもAndroid 15のTuner SDKはscan callbackとexecutor登録を保持するため、同じTuner/frontend lease上で次RFを探索する前にcancelScanningで登録を解除する。STOPPEDの受信結果と報告stream IDsは保持し、この状態だけは停止済みnative scanのINVALID_STATE返却もSDK登録解除完了として受理する。その他の非SUCCESSと例外ではownerを保持する。timeout、開始失敗、明示取消し未完、資源喪失など停止が確定していないoperationはSUCCESSだけをcleanup完了として受理し、INVALID_STATEを成功へ丸めない。

BS探索の開始失敗後もTuner SDK内にscan callbackが登録済みの場合があるため、cancelScanningによる後処理を試行する。後処理が非SUCCESSまたは例外でもSTART_FAILEDのresultCode/messageを上位へ返し、後処理失敗は診断と既存ownerに保持する。次のreset/closeで解放を再試行し、解放が成功するまで新しい探索を開始しない。開始失敗だけを根拠にownerを解放済みとしない。

再選局前のresetは旧currentTuneとtuneAccepted、caption/clockのlogical stateを先に失効させ、その後playback停止・tune listener解除・section filter・CAS・caption parserの解放を全件試行する。失敗は集約して上位へ返し、その呼出しでは新しいscan/tuneを発行しない。新tuneがSUCCESSでも初期section filter群の準備完了まではtuneAcceptedを公開せず、準備失敗時は同じresetでrollbackする。失敗した準備世代は再使用せず、遅延section/tune callbackを受理しない。

解放失敗時の所有は上位まで維持する。liveではTunerControllerが所有CASのcloseを担当し、Sessionから同じCASを重複closeしない。scanはCASを所有しない。ChannelScanManagerはcontroller/engineの解放を全件試行し、成功した参照だけをnullにする。未解放ActiveScanTaskはclosingとして保持し、全解放成功後だけactiveTaskから除去する。ただしAndroid 15 FrameworkのcloseFrontend()は失敗時もnative参照を破棄し、Tuner.close()が失敗するとSDK instanceは不可逆にmClosedとなり、同じinstanceへcloseを再投入しても資源解放を完了できない。このone-shot失敗だけは通常の再試行失敗から型付きで区別する。Controller内のFilter・playback・CAS・caption parser・探索停止、SDK/TRM/client/nativeとengineの全解放完了後だけActiveScanTaskを終了する。one-shot失敗の型だけを根拠にownerを破棄しない。旧HAL frontend worker等の未完義務はHALの既存reaper/隔離が所有し、TIS側で完了と偽装しない。新scanがHALで拒否された場合は理由コードをscan candidateとterminalに記録する。解放失敗は診断と所有参照に残し、確定済みRESOURCE_LOST / Cancelled / Completed等のsemantic終端理由を上書きしない。解放再試行の成功も終端理由を変更しない。engine生成後はcontroller構築より先にtaskへ所有を登録する。起動後EPG同期が未完了で保留が残る場合は、解放に失敗しても保留と再試行要求を維持する。全対象の完了後は未解放資源の所有を維持し、解放失敗だけで保留を再作成したり同期の再試行を要求したりしない。

既存PlaybackResourceCleanupの実装をResourceCleanupへ共通化し、playbackとlive teardownが同じ「失敗した解放actionだけを保持して再試行する」処理を使用する。liveは解放要求後の通常操作を拒否し、closeが失敗した資源だけを再試行する。ChannelScanManagerのlive session集合が未解放sessionを所有し、全解放成功後だけ登録を除去してsession executorを停止する。onRelease再呼出しと、既存のscan/live受付契機からManager executorへ投入する解放再試行を用い、独立scheduler・即時再取得loopは追加しない。解放待ちのscanは後続scanを受け付けず、解放待ちliveはboot/background scanの受付を開かない。

### SetupActivity 保護

`SetupActivity.onCreate()` は scan を自動開始しない。scan 開始前に正規 setup flow の inputId が自 TIS の inputId と一致することを検証する。inputId 欠落または不一致時に代替inputIdでscanへ進まない。scanは検証済みユーザー操作または検証済みsetup requestの後に開始する。

product側でシステムTVアプリにgrant可能な場合、SetupActivityは署名 / privileged permissionで保護する。permission grantが成立しないtargetでも、自動scan禁止、inputId検証、ユーザー操作開始は必須とする。

`SetupActivity` は自画面で開始した `SETUP_SCAN` の同一世代で公開数が正のとき、同じ入力IDを再照合して `RESULT_OK` を返す。進捗の描画は最新の通知に限る。画面と実行中のタスクが共有する `SetupScanRequest` に、公開成功を通知前に記録する。購読を停止している間や通知待ちの間に別の設定スキャンが成功しても、先の要求の結果は残る。別世代、公開0件、EPG同期や保守の完了で設定画面を終了しない。

### 設定スキャンの状態表示

`SetupActivity` は標準のタイトルバーを表示しない。システムバーと画面の切り欠きを避けた範囲をスクロール領域とし、方向キーで移動した先のボタン全体を表示できるようにする。診断の追加などで内容の高さが変わったときも、フォーカスを保ったまま決定先のボタンを表示範囲に収める。状態、進捗バー、開始・中止ボタン、定期更新設定、診断一覧の順に並べる。公開数、登録失敗の概要、再起動案内は状態欄に残し、登録失敗の明細を含む長い診断は操作ボタンの下にスクロールして確認できるようにする。登録失敗の概要はチャンネルと番組の書き込みエラーを合わせて数える。新規登録の取り消しにも失敗した場合は、削除の失敗を概要に示し、先行する選局・資源喪失・登録・初期可視化の理由を診断欄に残す。走査・登録の終端種別を保持し、取り消し失敗は別項目に持つ。失敗の概要と診断は `ChannelScanManager` の終端変換で組み立てる。進捗通知の例外は削除の成否と分ける。入力IDが欠落または自TISと不一致の画面は走査の通知を受け取らず、不正な要求の案内を表示し、進捗を隠して開始と中止を無効にする。

テレビ入力の登録一覧は初回表示を含めて画面と走査のどちらも待たせずに取得する。一時停止で失効した未着手の照合はサービスを呼び出さず、画面側の後始末だけを行う。発行済みの照合は返却を待つ。照合の応答は同じ画面の同じ再開期間と入力IDに限って使う。 公開後の照合は、それ自身が同じ入力を確認できれば完了を返す。先行する局選択の保存用照合が失敗した場合は保存済み設定を維持する。通常の照合が失敗した場合は、購読の解除を済ませてから自画面の要求の公開を確認する。公開済みなら、完了通知を待たずに終了用照合を開始する。終了用照合の失敗から自動で再照合しない。 開始・中止の照合は対象操作が現在も有効かを入力一覧の取得前と画面への反映前に確認する。失効した操作の結果で入力の可否を更新しない。 中止の照合は結果反映・登録取り消しに移った時点で失効する。手動の入力再確認は画面の再開期間と入力IDで判定し、成功時は最新の走査状態を購読する。開始可能として表示した走査状態が変わった場合は押下中と配送待ちの開始操作を取り消す。途中の状態を描画できなかった場合も、開始は表示した状態がクリック時と受付時に続いている場合だけ、中止は押下時の世代と目的に限って受け付ける。開始を見送って待機へ戻る場合も見送った走査の世代を持つ待機状態を発行し、前回の待機からの操作を失効させる。Android 15では `TvInputManager` の生成時にも入力一覧を取得する。サービスの取得から一覧の取得までの失敗は照合不成立として扱い、未確認のIDでは操作も成功応答も許可しない。起動時と定期更新のEPGジョブも入力を解決できない場合の終了処理に進む。

一時停止時は入力IDと自画面の要求を保持し、通知の購読を解除する。再開後も照合が成功するまで進捗と局選択を隠し、開始と中止を無効にする。再購読時には定期取得の保存時刻を読み直す。進捗や結果を描画するたびに起動後EPG同期の保留を読み、保留中だけ状態欄に一度表示する。再試行可能な解放を待つ間も前回の結果を残し、解放成功の通知で同じ状態を描画し直して待機案内だけを外す。照合中に別の操作を選んでおらず、以前の操作が有効な場合はフォーカスを戻す。中止の決定先は同じ世代と目的に限る。入力が見つからず再確認を続ける場合もフォーカスを戻す。入力が復帰して開始ボタンに切り替わった場合は、一時停止からの復帰と手動再確認のどちらでも、再確認のフォーカスを引き継がない。起動時に確認できた入力IDは、画面再開時と開始・中止・定期更新対象の選択時に自TISの登録と再照合する。一時的に確認できない間は通知の購読を止め、進捗と局選択を隠し、中止を無効にする。開始ボタンは入力の再確認に使う。自画面の要求が既に公開済みなら、画面再開と同じく公開後の照合を一度だけ行い、同じ入力を確認した時点で成功を返す。照合開始後の公開には改めて公開後の照合が必要となる。終了用の照合を始める際は未確定の局選択と取得時刻のダイアログを閉じ、照合中の再表示を止める。画面を破棄するときもダイアログを閉じる。それまでに受理した局選択の保存は先行する入力照合で判定する。画面再開または再確認で同じIDが戻れば現在の状態を購読し直す。走査を開始するには改めて開始操作が必要となる。画面の保存状態には確認済みの入力IDと、開始した要求だけを参照するローカルBinderを `Bundle.putBinder()` で格納する。構成変更に限らず、画面だけが破棄された場合も、同じ入力の元の要求を復元できる。画面やチューナーは保持しない。プロセス終了後は元のローカルBinderを取得できないため、再採番された世代の結果を引き継がない。起動要求と保存したIDが一致する場合だけ再確認の対象とし、現在の入力一覧で確認できるまでは購読と走査操作を再開しない。

定期更新の局一覧は問い合わせた入力を表示時と保存時に再確認する。 局一覧を破棄した場合、未着手の入力照合を省き、発行済みの照合結果も画面の入力可否に反映しない。`TargetSelection` が一覧の応答待ち・選択中・決定済みの照合待ちを区別し、一時停止、入力の確認結果、終了処理から適用・保留・破棄を決める。ボタンの表示と有効性はこの状態から決める。選択の決定から照合完了までは次の局一覧を開かない。決定直後に同じ画面が一時停止した場合は、再開時に同じ入力を確認できた時点で決定した内容を一度だけ保存する。対象局の設定は画面間で共有するため、別画面で新たに決定した後は旧画面の保留分を適用しない。全登録局と選択なしは区別する。照合失敗時や画面破棄時には既存の設定を保つ。入力が消えた場合と画面破棄時は実行中の問い合わせ結果を無効にし、表示中の選択ダイアログを閉じる。入力が戻っても先の問い合わせの応答を破棄するまで同じ画面での再取得を抑止する。古い問い合わせの結果や古いダイアログの操作では保存済みの局を変更しない。

`SETUP_SCAN` の開始直後は準備中と表示する。`ChannelScanController` は走査計画の各物理チャンネルに移る時点で、現在の候補、走査済みの数、計画の総数を通知する。走査中の候補は完了数に含めない。BSは同一周波数の探索と全TSの処理を合わせて1件とし、TS候補が空の場合もその周波数の処理を終えれば1件と数える。110度CS右旋は「開発規則.md」の「日本向け scan / 選局契約」に従い、`JapanIsdbScanPlan.isdbs110CsBands()` の表示名を使う。保存用の番号は維持する。完了後はBSのTS展開後の選局候補数と公開数を表示し、走査途中の物理チャンネル数と区別する。

設定スキャン・起動後EPG同期・定期EPG更新・保守は、準備中に中止を受理したらSIエンジンとチューナーの未着手の確保を省く。全走査目的で初回のTuner生成直前にも同じ中止要求を確認する。開始見送り・初期化例外の通知は、中止の受付と同じ排他区間で判断し、受理済みの中止を維持する。走査結果に含まれる登録取り消しの失敗は報告する。確保済みの資源の解放、所有の解除、EPGジョブの完了通知は中止時も実施する。保留中の起動後EPGジョブの再登録が例外で失敗したら記録し、保留を維持して実行中のジョブに完了を通知する。

中止は画面に表示した世代と目的が実行中の走査に一致する場合だけ受け付ける。照合待ちの連打を抑止する範囲も同じ世代と目的に限る。世代や目的が変わった後の新たな中止操作を受け付け、古い照合応答では実行しない。終端通知と同じ排他区間で受付と中止の確定を行う。準備中は中止可能だが、終端確定後に資源解放だけを待つ間は中止を拒否する。中止対象が変わったら押下状態と配送待ちのクリックを取り消す。同じ走査の進捗更新では押下を維持する。進捗通知の直後、BSの各 `applyFrontend()` の直前と確保後に中止を再確認し、受理済みなら次の資源確保や探索へ進まない。設定スキャンではコントローラーの実行待ちを抜けた時点と、SDKにリスナー登録・選局・BS探索・Filter操作を発行する境界で同じ中止要求を確認する。BS探索の開始・継続と、Filter確保の初回・再試行は同じ発行前判定を使う。中止後は探索を再発行しない。帯域やフロントエンドの切り替え中も旧資源の解放は完了させる。解放中に中止を受理した場合は次のTunerを生成せず、旧資源の解放に失敗した場合は既存の解放失敗経路に渡す。Tunerの生成中や既存Frontendの解放中に中止した場合は、その処理の完了後に未着手のFrontend一覧取得を省く。発行済みの選局は途中で打ち切らない。設定スキャンの選局応答待ちや初期Section Filterの準備中に中止した場合は、後続の確保・設定・開始を止めて選局成功を通知しない。TDTとTOTのように同一PIDで複数のFilterを使う場合も、初期化途中のFilterは選局のリセット時に解放し、チューナーは通常の終了経路で解放する。選局後のSection Filter追加では能力照会の前後に中止を確認する。選局後のSection Filter追加がSDKで拒否された場合も、中止済みなら低優先EITの枠を譲る処理に進まない。枠を譲る途中で中止を受理した場合はFilter確保を再要求しない。

`ScanGenerationFence.finishScan()` で中止受付を閉じてから、結果を反映する場合も途中失敗で新規登録を取り消す場合も、Providerの応答を待つ前に現在の候補を空にして中止を無効にする。全件完了時は結果の反映中と表示する。選局拒否・資源喪失・内部失敗時は処理を終えた物理チャンネル数を保って取り消し中と表示する。全件走査後も初期可視化の確定が失敗すれば、`TvProviderWriter` は新規行の削除直前に通知する。`SetupScanProgress.rollingBack` で取り消し中を区別し、物理チャンネルは全件完了のままにする。中止を受理している場合は中止表示を維持する。進捗通知の例外で走査や登録の確定・取り消しを中断しない。初期可視化の確定に失敗した場合はその例外を主因として保持し、通知の例外を付記する。初期可視化の確定失敗と削除失敗は同じ戻り値の別項目で返す。選局・準備・内部処理・初期可視化の失敗は、状態欄に短い概要を表示する。選局拒否の結果コードは概要に含め、例外文は削除の成否にかかわらず診断欄に表示する。削除にも失敗した場合は、元の処理名を例外文とともに診断欄に残す。登録中の中止後に削除も失敗した場合は、中止を終端理由に保ち、登録エラー明細も診断欄に残す。コールバックは進捗通知に使う。

`ChannelScanManager` は同一世代の実行中に限って進捗を更新し、画面再作成時にも最新の状態を渡す。`SetupActivity` は最新の状態だけを描画し、中止・失敗・完了後とEPG同期中には設定スキャンの進捗バーを表示しない。

### Direct Boot の保留処理とライブセッションの優先順位

`MaleicacidTvInputService.onCreate()` は Direct Boot の保留処理、起動時の EPG 同期、定期保守を直接開始しない。起動通知を受ける `EpgBootSyncReceiver` は、アプリが `android.permission.RECEIVE_BOOT_COMPLETED` を宣言したうえで `ACTION_LOCKED_BOOT_COMPLETED` と `ACTION_BOOT_COMPLETED` を受信する。`ACTION_LOCKED_BOOT_COMPLETED` では `DirectBootEpgPending` の記録だけを行い、TvProvider、Tuner、JNI 経由の解析処理は起動しない。`ACTION_BOOT_COMPLETED` は利用者のロック解除後の正規の起動時入口とするが、この通知単独を無条件の再開保証とはしない。状態の正本はデバイス保護領域の `DirectBootEpgPending` とする。

`EpgBootSyncReceiver.onReceive()` は起動後EPG同期の要求を記録し、`BootEpgSyncScheduler.scheduleIfEligible()` に固定IDのジョブ登録を委ねる。EPG の収集、Tuner の使用、TvProvider への反映処理は `BroadcastReceiver` の実行時間へ結びつけず、`android.permission.BIND_JOB_SERVICE` で保護した `BootEpgSyncJobService` の実行寿命下で行う。起動時 EPG 同期用の `JobInfo` は再起動をまたいで永続化せず、再起動をまたぐ正本は `DirectBootEpgPending` だけとする。既存ジョブの照会と登録を同一プロセス内で直列化し、`JobScheduler.getPendingJob()` で同じ固定識別子のジョブが登録済みなら再登録しない。

`BootEpgSyncJobService.onStartJob()` は利用者のロック解除、`DirectBootEpgPending`、開始条件を再確認し、対象局がある場合は `ChannelScanManager.startEpgRefreshIfIdle()` に走査を要求する。`ChannelScanManager.beginScan()` は同一プロセス内で全走査目的に共通する `activeTask` を使い、同時に1件だけ受け付ける。処理完了時は `jobFinished()` で終了を通知し、成功時は再試行を要求しない。未完了または失敗で `DirectBootEpgPending` が残る場合は再試行を要求する。`JobScheduler` による中断を受けた `onStopJob()` は、進行中の走査に中止を要求し、資源は既存の解放経路で処理する。中止判定後も保留が残る場合に限り再試行を要求する。中止判定までに全対象の公開または対象EITの非送出確認が完了して保留を解除していた場合は、再試行を要求しない。起動時 EPG 同期を開始できなかった場合は `DirectBootEpgPending` を維持する。ロック解除状態はジョブ登録と開始で共通の照会を使う。状態を取得できない場合は保留を維持し、登録せず、すでに実行中の有効な起動後ジョブには再試行ありで完了を通知する。開始後の保留解除条件は本書「TIS / EPG 公開境界」を正とし、通常publish成功に加えて、開始前の必須TvProvider問い合わせが正常終了し自TIS所有の既存channelが0件だった`NO_WORK`正常終了を含む。

利用者のロック解除までプロセスが生存している場合は、動的に登録した `ACTION_USER_UNLOCKED` の受信処理から同じ開始判定を前倒ししてよい。ただし、この補助経路や定期保守の実行機構だけに再開保証を依存させない。Android の背景実行制限などで起動完了通知が遅延し得ることを前提に、通知の到達時と開始条件の再成立時の双方で永続化した `DirectBootEpgPending` を再評価する。

起動時の EPG 同期と定期保守を開始できるのは、`activeLiveSessionCount == 0`、`sessionCreationInProgress == false`、`setupScanRunning == false`、`playbackPipelineRunning == false`、`scanManager running == false` をすべて満たす場合だけとする。開始条件を満たさない場合は開始を見送る。開始を妨げる状態を更新した後に全開始条件が不成立から成立へ変わった場合は、`DirectBootEpgPending` を再評価し、保留中なら `JobScheduler` に同じ固定識別子の `BootEpgSyncJobService` を登録する判定へ進む。周期的な監視、新しい永続待ち行列、独自の定期実行機構は追加しない。ライブセッション作成要求が来た時点ですでに起動時の EPG 同期または定期保守が実行中なら、当該処理を停止または延期し、ライブ視聴の選局を優先する。

起動時同期は `DirectBootEpgPending` により、視聴終了など開始条件の再成立時に再受付できる。r53の指定時刻の定期EPG更新は時刻ごとの取得機会を確保するため、既に視聴中でも、セッション生成中および走査実行中を除いて `BACKGROUND` の用途でフロントエンドを要求する。既存の視聴と併行できるかはTRMの割当・回収結果に従う。新規ライブセッション作成が始まった時点で定期更新を実行中なら停止し、選局を優先する。定期更新は起動時同期の保留状態の設定・解除を行わない。

## TIS コールバック入力境界と逆圧

- `SectionEvent.dataLength` は、Tuner コールバックから読み取る section の正確な byte 長として扱う。
- TIS が section event として受け付ける長さは `1..4096` byte だけとする。`dataLength <= 0` は不正、`dataLength > 4096` は過大として、どちらも `ByteArray` 確保前に破棄し、PID別診断に計上する。
- `MediaEvent` sampleは固定4 MiBを上限にしない。負のoffset、0以下のlength、`Int.MAX_VALUE`超過、加算overflow、`offset + length > LinearBlock capacity`はqueue前に拒否する。正常sampleは同一製品profileのper-event予算をclaimし、元`LinearBlock`の有効rangeをcodec別AU解析・再構成・payload copyなしでblock model QueueRequestへ直接渡す。`isPtsPresent=false`はpayload破棄理由にせず、timestampを別eventへ再関連付けしない。共有領域方式とイベント固有fd方式を同じpending byte予算へ計上する。
- decoder／MediaSync入力の逆圧は無通知破棄ではない。sampleまたは未返却audio outputは上限付きpending queueとbudget claimに保持し、後続callback／drainで再試行する。sampleを破棄するのは上限付きqueueが満杯の場合だけとし、破棄counterを加算する。

## provider-data / retry / attribution 境界契約

### Provider-data SSOT

`TvContract.Channels/Programs.COLUMN_INTERNAL_PROVIDER_DATA` の新規書き込みは `arib_si_engine_rs` の provider-data JNI API が返す JSON v1 bytes をそのまま保存する。TIS Kotlin は TvProvider 標準列を詰める接着層であり、provider-data 本体、program stable key、descriptor 診断情報 schema、provider-data digestまたは署名を独自JSON schemaとして再構築してはならない。

Channel provider-data の新規書き込み・読み取り正形式は JSON v1 のみとする。`key=value;...` 形式、旧 flat provider-data、旧 provider-data 断片は読み取り互換入力としても残さない。JSON v1 は `schema="maleicacid.tv.channel"` / `schemaVersion=1` を持ち、保存項目と正規化は`arib_si_engine_rs/DESIGN_JA.md`とRust provider-data APIを正とする。表示名の正本は`Channels.COLUMN_DISPLAY_NAME`とし、provider-dataへ重複保存しない。`inputId`はprovider-dataへ重複保存せず、channel rowのrequired `TvContract.Channels.COLUMN_INPUT_ID`をSSOTとする。`channelRegistrationReady`、`epgPublishable`、`unsupportedCas`、`clearLivePlaybackSupported`等のTIS policyを保存しない。

### product更新後のProgramの再利用と置換

`TvProvider.Programs` はSI/EITから再生成できる番組表キャッシュとし、更新の前後で現行保存形式に適合する所有行は同じ番組キーで再利用する。`extractProgramKey(rawBytes)` は現行形式を検証し、旧形式を補完・変換しない。形式不適合行のキーは更新対象や削除保護の根拠にせず、通常のEIT公開で削除根拠が確定した区間内の自パッケージ所有行だけを削除し、現行EITから必要な行を登録する。受信で確定していない区間の行、他パッケージの行、Channels・RecordedPrograms・ユーザー設定はこの処理で変更しない。

### 旧 indexed JNI / 廃止経路の禁止

TIS は同一product buildでRustと同時更新されるRust所有`BulkSnapshotDto`からcodegen生成Kotlin `BulkSnapshotDto` / nested DTOをJNIで直接構築し、`GeneratedSiSnapshotMapper.toDomainSnapshot()`でTIS側`NativeSiSnapshot`へ機械的に投影するtyped境界と、provider-data JNI API を通常境界とする。generated DTOと`GeneratedSiSnapshotMapper`はsame-build bindingであり、field値域・nullable条件・enum意味・cross-field不変条件をKotlin側で再検証しない。`nativeGetEventCount()`、`nativeGetEvent*` indexed JNI getter、旧 event JSON `canonicalGenres` フィールド、片側差し替え互換専用の空返却シンボル、旧snapshot DTO decoder、未使用 private external 宣言は残してはならない。旧経路を使う呼び出し不能コードや test-only 以外の廃止予定 path は、互換維持ではなく削除する。

### Program publish retry

再試行の所有者、key、entry、現在の更新区間による再検証、cooldown、容量、破棄条件は本書「TvProvider failure semantics」を唯一の正本とする。本節に独立したqueue契約を定義しない。

Provider 必須問い合わせ failure、Program insert/update failure、廃止行削除 failure、公開準備の失敗ではライブ公開入力の更新と `DirectBootEpgPending`解除に進まない。廃止行削除は `deletionAuthoritative=true` の更新区間でのみ実行する。

### AttributionSource

LineageOS 22.1の通常経路では、`TvInputService.onCreateSession(inputId, sessionId, tvAppAttributionSource)`で受け取ったnon-null `tvAppAttributionSource`をsession寿命中のattribution正本とする。session生成時に`serviceContext.createContext(new ContextParams.Builder().setNextAttributionSource(tvAppAttributionSource).build())`で変更不能なsession固有`sessionContext`を作り、`sessionId`、`tvAppAttributionSource`、`sessionContext`を同じsession creation snapshotへ確定する。途中失敗ではSessionを公開せず、作成済みartifactを解放する。

TIS product本体・同梱JNI・rating providerの最小SDKはAndroid 15（API 35）とし、hostのRobolectric buildも同じ最小SDKで検証する。Tuner SDKのTRM接続にはframework由来`sessionId`を`Tuner(serviceContext, sessionId, useCase)`へ渡す。AudioTrack生成はAndroid 15（API 35）環境の公開`AudioTrack.Builder.setContext(sessionContext)`を必須とし、`sessionContext.getAttributionSource()`からTV app attribution chainとdevice固有audio session情報を伝播させる。通常経路で素の`serviceContext`をAudioTrackへ渡さず、2引数版／1引数版の互換経路から3引数通常経路へ黙示fallbackしない。生成したAudioTrackは同generationのMediaSyncへ設定し、session releaseまたは置換後は旧`sessionContext`と旧AudioTrackを新しいMediaSync generationへ再利用しない。

`setAttributionSource()`を探索・呼出しするreflection、vendor独自AIDL、reflection失敗時の無言fallbackを通常経路に置かない。例外は本書で明示したMediaSync final-output観測用の任意Framework-private `@hide` contractだけとし、そのlistener型とsetterだけをruntime reflectionで解決する。API不存在または登録失敗では診断を残して公開`MediaCodec.OnFrameRenderedListener`へ切り替え、TISのbuildと起動に同一platform sourceの変更を要求しない。それ以外のnon-SDK APIを便乗して使用してはならない。


## 本プロダクト対象TSであり得るcodec固定表

ARIB 資料上の本プロダクト対象TSであり得る codec を追加認識対象にする場合は、次の固定表を設計正本に吸収してから扱う。ここでの「扱う」は、PMT / component descriptor / 音声コンポーネントdescriptor / stream type / codecメタデータを認識し、TvProvider / trackメタデータ / 診断情報へ正しく反映することを含む。ISDB-S3 / MMT / TLVは恒久対象外であり、それらだけに依存するcodecまたは音響構成を本表の根拠へ持ち込まない。

### 参照した ARIB 資料と根拠

ARIB適合性の規範対象と検証証拠の分離は `../開発規則.md` を正とする。STD-B32 の規範対象は製品scopeに適用される現行日本語原文4.1であり、レビュー環境の入手可否では変えない。現時点で条項単位に取得して検証証拠として使用できる公式本文は英語版3.11-E1であるため、下表の従来TS profile条項確認には3.11-E1を用いる。ただし4.1日本語原文を本レビュー環境で取得していないため、3.11-E1から4.1までの当該条項差分は未証明であり、下表だけをもって4.1への完全適合確認済みとは扱わない。ARIB公式の4.0/4.1改定概要は、高度地上デジタルテレビジョン放送向けにVVC、MPEG-H 3D Audio、AC-4等が追加・更新されたという適用範囲確認には用いるが、未取得4.x本文の具体条項を推測する根拠にはしない。STD-B79のISDB-T2 / ISDB-T1.5およびSTD-B80のISDB-T3は`開発規則.md`で恒久的な製品scope外とされているため、これら高度地上方式だけに依存するcodecを本product capabilityへ追加しない。

| 根拠資料 | 本改訂で固定する内容 |
|---|---|
| ARIB STD-B32 3.11-E1 Fascicle 1 Chapter 3 3.1〜3.3 | 現行 product が対象とする従来TS profileについて、MPEG-2 Video、MPEG-4 AVC、HEVC の認識根拠として用いる。 |
| ARIB STD-B32 3.11-E1 Fascicle 2 Chapter 3 3.1〜3.4、Chapter 5、Chapter 6 | 現行 product が対象とする従来TS profileについて、MPEG-2 AAC、MPEG-2 BC、MPEG-4 AAC、MPEG-4 ALS の認識根拠として用いる。 |
| ARIB STD-B10 5.13-E1 Part 2 Table 6-5 / 6.2.26 / Annex E | 現行 product が対象とするTS signalingについて、MPEG-2 系映像、H.264/AVC、H.265/HEVC、MPEG-2 Audio、AAC ADTS、MPEG-4 Audio LATM の認識根拠として用いる。 |

### video codec

AVCのPMT記述子とESのSPSが共にある場合はprofile_idc・constraint flags・level_idcの一致を要求する。PMT記述子がない場合はSPSの値を能力照合に使い、放送記述子があったとは扱わない。不正・矛盾した記述子、Androidへ変換できないprofile/level、必要なMediaFormatに対応するdecoderがない場合は`UNSUPPORTED_VIDEO_STREAM`とする。`MediaCodecList.findDecoderForFormat`へprofile/levelと寸法を渡し、返された名前でdecoderを生成する。音声も必要なsample rate・channel countを能力照合へ渡す。この照合成功は部分ESのブロック入力、実機の初回表示、機器別budgetの実測認定を代替しない。

| codec | 追加認識時の扱い |
|---|---|
| MPEG-2 Video | 必須対応。PMT / component descriptor から codec、解像度、走査方式、aspect を認識し、MediaFormat、block model decoder起動、MediaSync first-frame gate、unsupported診断情報を固定する。 |
| H.264 / MPEG-4 AVC | 必須対応。profile / level は AVC video descriptor と実 MediaCodec capability を照合し、未対応時は codec unsupported 診断に落とす。 |
| H.265 / HEVC | codec signalingとして認識する。対象releaseで再生対応へ含めるかは `../開発規則.md` を正とし、有効化された場合は他のvideo codecと同じgeneric direct playback契約へ接続する。 |

ISO/IEC 14496-2 Visual、JPEG 2000、auxiliary video、SVC、MVC、3D additional view は、今回の ISDB-T/S product scope のライブviewable codecとして対応宣言しない。必要ならprovider-data / 診断情報にARIB signalingを保持する。

### audio codec

再生中は、先頭PCEを採用できない場合も、完全なAAC-LCのヘッダと設定済みASCの周波数または構成番号が不一致なら、外部ASC指定のない旧Codecへの投入をそのフレームから止める。初回のCodec構成待ちでは、外部ASCも継承候補もなく、正常に完了した照会で構成根拠を得られない完成MediaEventをその場で返す。一時的なJNI失敗で初回に保留した入力と、経路再生成の保留入力は最終ASCとの照合まで保持する。初回・再生成とも起動保留上限に達した場合は到着AUを入列前に構成照会する。構成が確定したら先行AUと到着AUを受信順で同じ最終ASCと照合し、確定したヘッダ矛盾は満杯時も既存の即時失敗へ渡す。先行AUと到着AUのうち、最終ASCとの照合後に残ったAUだけを、既存の構成後の上限に従って受信順で投入する。構成できない到着AUの返却は既存の起動期限を延ばさない。同じFilterと既存の起動期限で次の構成可能な単一ブロックを待つ。構成探索で採用できない完全イベントは保留入力から取り除き、次の完成イベントを待つ。保留した完全なLCフレームは、PCEの有無によらず、元イベントから確認したヘッダ・要素種別・PCEの領域と順序・高さを最終ASCと照合する。確定した不一致だけをCodec投入前に一度返し、PCEのコメント文字列だけの違いや判定未確定の入力は元の受信順を保つ。明示ASCとのヘッダ照合後、保留AU自身の確認済みASCまたは保存済みの観測で結論が出れば、同じAUの本文を再走査しない。Codec投入結果を消費した時点で、AUが構成照合のために保持した型付きAAC構成と現行性の確認を解放する。製品のMPEG-2 AAC送出条件は[ARIB STD-B32 第2部 §5.2.2(2)](https://www.arib.or.jp/english/html/overview/doc/6-STD-B32v3_11-2p3-E1.pdf#page=60) のADTS 1フレームにつき1 raw_data_blockに従う。具体的な周波数とMPEG IDの受入れは製品HALの音声抽出器が定める。Androidの汎用デコーダ要件は[Android 15 CDD §5.1.2](https://source.android.com/docs/compatibility/15/android-15-cdd#512_audio_decoding)に従う。

共用C2 AACでは、3/4chの実PCMと`KEY_CHANNEL_MASK`の位置を一致させ、未完了workには復号時に確認したPCM寸法と位置順を使う。新CSDによりFDKの復号コアの周波数・チャネル数・AU当たりサンプル数や音声要素が実質的に変わり、復号履歴を継続できない場合は、旧設定が有効な間にFDKとリングの処理で旧workを完了する。同じ音声の出力上限だけを変更する場合（同一ASC再送を含む）は、FDKの復号履歴を切らず、旧work分の遅延PCMを旧幅と縮退・音量補正で返す。ネイティブPCE縮退とELD v2は、復号結果をworkごとの上限へ割り当てる。同じ出力寸法のネイティブ復号を継続できるPCE配置変更では、旧workの完了を新ASCの適用条件にしない。新ASCの適用後に得られた遅延PCMも、旧work分には旧配置の縮退係数を使い、元の順序で返す。 新ASCが固定配置の場合や、FDKの旧幅側から遅延PCMを受け取る場合も、未完了workの幅と旧配置を使う。出力周波数の公開更新は従来どおり復号時に行う。暗黙SBR/PSが有効な間に明示拡張へ構成を変更する場合は、出力寸法が同じでもFDKの再設定前に旧PCMを返す。復号コアと音声要素の配置が同じASCを受けた場合は、次に正常に復号できるAUを一時的なFDKで復号し、SBRフラグを確かめる。 判定保留中の破損AUからFDKが有効な補間PCMを返した場合は、正常AUの遅延分を含むその出力を保持する。拡張が続く場合は再生用FDKの履歴を保ち、変更されたASCやPCEのタグを排出せず適用する。LCへ戻る場合は、旧上限で旧PCMを返してからASCと新しい上限を適用する。上限変更により旧PCMの排出が済んだ場合は、拡張判定を待つ間も新しいAUに新上限を適用する。flush時は旧PCMの処理後、受理済みの保留ASCがあればFDKへ適用してから判定保留を消す。flushまたは明示の非EOSドレインで旧workの処理が終わった後、復号再開前に届くCSDは即時適用する。正常な復号再開後に届くCSDは実効コアを比較する。AAC-ELD v2ではFDKが読んだ低遅延MPEG Surround拡張を出力幅の判定に用い、1chコアでも上限が許せば2chとして扱う。CSDを受けたときは復号構成自体の変更と上限だけの変更を区別する。前者で排出が必要な場合は旧CSDと旧上限が有効な間に旧workを完了する。後者はFDKの履歴を維持する。ELD v2から旧workの排出を要する構成へ切り替える場合は、旧workを返した後にFDKを初期化し直して新CSDを適用する。別形式を経由して元のELD v2へ戻る場合も、この初期化を経て復号する。初期化し直したFDKへは、DRCの適用済み記録を初期化し、初回の更新で設定を適用する。同じ寸法のELD v2で上限だけを変更する場合は次の音声AUで反映し、FDKの復号履歴を維持する。通常ELDでSBRを外す場合は、出力寸法が同じ等倍SBRでも新CSDの適用前に旧PCMを返す。遅延をPCMフレーム数で補償し、遅れて届いたPCMを旧workに記録した幅で割り当てる。旧ステレオの残りがある間はFDKの2ch出力を維持し、同じ復号出力の中でモノラルworkに属する部分だけを合成する。判定用FDKはAUごとに破棄し、再生用のPCMバッファと拡張判定を共有しない。flushで旧workを破棄する場合は、FDKの排出失敗を一度だけ再試行する。復旧できない場合は内部flushと再開後のworkを失敗として扱う。出力ブロックの確保またはマップに失敗したworkはエラーで返し、対応するPCMも同時にリングから捨てる。再開直後の公開形式はCCodecによる購読パラメーターの再照会で取得する。TISの明示的な入力構成変更は既存のCodec再生成へ接続する。無修正の固定LineageOSでも再現する一般AAC切替の旧PCM波形差は、[Issue #276](https://github.com/kazuki0824/tv/issues/276)の実装・検証で扱う。同じPCM幅・サンプル数での周波数変更、出力上限で同じ幅となる3/4chを含まないコア切替、SBR/PSの上限変更で確認した既存の波形差が該当する。同Issueへ移す条件は無修正基準版との比較で確認したものに限り、CDD適合差分に起因するPCMの不一致や既存正常入力の退化は本変更で防ぐ。

初回起動前のresetでは、デコーダとストリーム情報を取得してから行う排出を省く。C2の要求上限とFDKが受理する上限を区別し、確認済みの入力が要求上限以内ならネイティブ幅を保つ。FDKの縮退式で全音源を保てない高さ付きPCEを含め、縮退を補う3/4chのLC PCEは上限を下げる場合にネイティブ復号する。PCMはFDKが返す方向・高さごとの本数と同種内indexから左右へ配分し、リングの手前で縮退する。後方下部を含む2/1と、前方がすべて水平の3/1の縮退はFDKに任せる。前方に非水平音がある3/1はネイティブ復号する。後方・側方の下部音は、縮退先が決まる場合に同方向の水平音と同じ係数を使う。方向が同じ水平音と下部音も元の層ごとに割り当てる。ネイティブ出力の公開位置は元の復号形式から決める。独自の縮退に必要な位置を決められないブロックは要求幅の無音で返し、後続AUと構成変更の処理を継続する。破損AUからPCMが得られない場合は縮退を省き、後続AUの復号を継続する。通常復号・EOS・drainの遅延PCMは同じwork割当を通し、破損AUの代替無音も未完了workの幅で割り当てる。上限変更で実幅が異なる旧区間の初期遅延は、PCMフレーム数に換算し旧幅で除去する。通常のリング補償は維持する。ネイティブ復号後に同じ幅へ縮退するPCE同士の配置変更では、遅延PCMに残る配置ごとのフレーム数をwork順に保持し、各部分の縮退に対応する配置を使う。空workと空EOSでは新しい上限を適用せず、次の音声AUまたは出力寸法を変える構成で反映する。

下表のcodec認識と実再生の適合証拠を区別する。現行HALの有限audio extractorはADTSとMPEG audioのframe境界・時刻を処理し、LATM/LOASの抽出・時刻付与を実証した経路ではない。LATM/LOASというsignalingやAIDL enumを認識すること、または端末にdecoderが存在することだけで、その形式の再生対応を宣言しない。再生の証明には形式ごとにHALの境界・PTS、TISの構成とblock入力、実decoder/AudioTrack出力まで対応する証拠が必要である。ADTS/ASC/PCEのhost試験を含め、現在の証拠だけでは機器別の再生適合は未検証とする。

ADTSの構成は製品HALから届く単一の完成MediaEventの有効範囲をRustへ渡し、LCのobject type、周波数index、channel_configurationを検査する。 同じAUを処理する再生ownerで、観測済みの構成を型付きDTOから投影する。bytesから構成を求める入口は別AUの観測を受け取らず、Rustでその入力を検査する。構文確認済みの観測から配置を合成する入口はAUのbytesを受け取らない。AACの起動には分割ヘッダ探索器を生成しない。ASCとADTS/PCEの構文解析は`arib_si_engine_rs`のstatelessな共通部品`codec_signaling`へ集約し、TISで構文処理を複製しない。JNIへ渡すstartup入力は既存の単一音声イベント上限以内、PMTのASCは記述子のsize欄の255 bytes以内とし、構成不正と構成待ちを区別する。PMTにASCがある場合はADTSの周波数・channel_configurationを照合し、元のASC bytesを`csd-0`へ渡す。HE-AACの明示SBRは拡張周波数を使い、放送profileをMediaCodec能力照合へ渡す。ASC先頭がAOT=2であることだけを根拠に後続の暗黙SBR/PSが無いとは断定しない。

channel_configuration=7は8ch、0はPCEを構成根拠にする。PMTのASCに有効なPCEがあればそのchannel countを使う。帯域内PCEの場合はraw data block先頭のPCEを読み、SCE/CPE/LFEの参照からchannel countを算出し、PCE fieldと元commentをASC基準のbyte alignmentへ移して`csd-0`を構成する。PCEのprofile・周波数の不一致、要素参照の重複、完全に受信したPCEの長さ不正は構成不正とする。放送ASCと帯域内PCEの両方がなく、引継ぎ可能な構成候補がない場合の起動probeでは、SI engineにASC合成を要求し、有効な結果をCodec構成に使う。合成入力の条件とASC内の要素配置は[SI engineのAAC構文契約](../arib_si_engine_rs/DESIGN_JA.md#aac構文とascの要素配置)に従う。選局済み再生の再生成では外部ASCと新しい帯域内PCEを優先する。PMT指定中に同一Filterの単一ブロックで確認した固定ASCはPCE由来の確認済みASCと同じ場所に保持する。同じヘッダのPCEなし未判定入力が届いても保持し、ASC指定解除時に設定済みASCと照合する。PCEなし入力と引継ぎ候補の配置を照合する間はASCを合成せず、一致を確認した元のASCを使う。再生中のPCEなし入力は、補助判定済みの完全な要素配置を設定済みASCと照合し、一致した元のASCを維持する。PID切替や入力失効の直後は設定済みASCを再生成候補にせず、新入力で一致を確定してから引き継ぐ。構成を確定できなかった先頭PCEでは、ヘッダの観測と設定済みASCの入力確認を失効させる。次の完全フレームは、主副の補助判定の成否によらず同じ構成照合で設定済みASCとの一致を確認する。完全なAAC-LCフレームのヘッダで周波数・構成番号の不一致を確定した場合は、確認済みASCを失効させる。外部ASC指定がなければ既存の再構成へ進み、次の判定可能なフレームで新しい構成を得る。その他の構成待ちは既存の有限startup予算・期限に従う。同一の現行Filter入力で有効な帯域内ASCの構成変更を確認した場合は、検証済みの構成を直接、既存の再生成先の最初のAAC decoder設定へ渡す。PCE付きの旧MediaEventは一度だけ返却し、再生成後の同じESにPCEの再送を要求しない。新入力で構成が確定するか、有効な入力との一致・不一致が確定した時点で引継ぎ値を消費する。再生成の理由にかかわらず、不一致を確定した完全フレームから、構成候補がない場合と同じ起動時のASC合成を許可する。合成できない場合は引継ぎ候補を失効させたまま、後続の構成根拠を待つ。完全なヘッダで不一致を確定できる棄却フレームにも同じ失効を適用する。PCEなしの入力で一致・不一致を確定できない間は、再生中に確認済みのASCを再生成候補として保持し、次の判定可能な入力で照合する。再生成時も構文未判定の間は候補を保持し、既存の起動期限内で次の入力を待つ。引継ぎ候補の照合JNIが失敗した回は、理由を既存の再生診断に記録し、照合未確定として同じ起動待ちを継続する。PMT撤回の照合と同じESの出力再生成時の照合が続けて失敗した場合も、新Filterの適格な入力で構成を確認する。回復時に音声要素から構成が得られればPCEの再送を待たない。入力不連続・切替・停止では候補を破棄する。ADTSヘッダの規格フィールドが同じでも、先のフレームでは音声要素の構文が未判定で、後続フレームで判定できた場合は構成を照合する。完全フレームの要素配置が変わった場合も照合し、ヘッダと主副判定が同じ非二重音声同士の構成差を見逃さない。PID切替先などの完全なPCEなし入力で構成済みASCとの不一致が確定した場合は、その入力を旧Codecへ渡さない。周波数と構成番号の不一致はヘッダだけで確定し、補助判定の失敗時も構成probeの後で同じ不一致を照合する。確認した2 SCE・2/1・2/2の先頭PCEは同じ構文走査でASC候補にし、観測と同じDTOで返す。起動時のAAC構成判定は製品HALが完成した1 AUを1 MediaEventとして配送する契約に従い、イベントの有効範囲を単位としてRustのADTS構文判定に渡す。構成を確認できないイベントは既存の起動予算・期限内で次の完成イベントを待ち、不完全イベントをCodecへ分割投入しない。明示ASCまたは確認済みASCとの不一致が確定した完全イベントは旧Codecへ投入せず、確認済みの新ASCを既存の再生成先へ渡す。旧Filterから受信した完成イベントの内容と新Filterの独立イベントを結合しない。PCEコメントやDSE内のバイト列が独立ADTSと一致しても、HALが定める元イベントの境界を優先する。構成用に読み取ったbytesはCodec搬送には使用せず、受理した完成イベントを元のLinearBlockのoffset・size・PTSで一度だけ投入・返却する。主副の判定に使った同一イベント全域の観測値はASC合成でも再利用し、別イベントへ流用しない。合成時のJNI失敗は既存の再生診断へ記録し、構成未確定なら通常の起動待ちを継続する。主副の適用時は構成済みASCの前方2 SCEのタグ順・周波数と現入力を照合し、不一致で旧配置を適用しない。HE-AAC-v2の入力設定は現行再生対象に含めない。構成probeのhost検証だけをdecoder実機適合の合格根拠にしない。

| codec | 追加認識時の扱い |
|---|---|
| MPEG-2 AAC | 必須対応。ADTS / MPEG-2 AAC LC、channel count、sample rate、ISO639 language、main/sub、dual mono、音声モード、音質表示を保持する。 |
| MPEG-2 BC Audio | 認識対象。decoder が利用できる場合だけ再生対応を対応宣言し、未対応時はvideo-only診断に落とす。 |
| MPEG-4 AAC / HE-AAC | 必須認識。AAC LC / HE-AAC profile、LATM/LOAS / ADTS、AudioSpecificConfig、channel count、sample rate を保持する。decoder が利用できる場合だけ再生対応を対応宣言する。 |
| MPEG-4 ALS | codec として認識対象。対象 transport profile を本プロダクトが対応宣言しない場合はplayable capabilityに入れない。対応する場合は block model decoder / MediaSync / AudioTrack / メタデータ / unsupported診断情報まで必須。 |

MPEG-H 3D Audio と AC-4 は ARIB STD-B32 4.0以降の改定概要で高度地上デジタルテレビジョン放送向け追加codecであることを確認できるが、STD-B79 / STD-B80 の高度地上方式は本productの恒久scope外であるためcodec固定表には含めない。AC-3、Enhanced AC-3、DTS、DTS-HD、Dolby TrueHDも現行対象transportに対する取得可能なARIB本文の条項根拠を確認せず推測で追加しない。

## provider-data 受け渡し境界（推奨案A）

TIS は TvProvider 標準列への投影を担当する。TIS は `Programs.COLUMN_INTERNAL_PROVIDER_DATA` / `Channels.COLUMN_INTERNAL_PROVIDER_DATA` に保存される最終 JSON を直接生成してはならない。

TIS が JNI へ渡す JSON は、保存形式ではなく Rust へ値を渡すための受け渡し用形式である。この受け渡し用形式の型、必須項目、欠落時の扱い、旧形式拒否、値域検査は Rust の serde 型を正とする。TIS はこの受け渡し用 JSON を provider-data schema の Kotlin 実装、保存形式または正規形として扱ってはならない。

受け渡し用形式の schema 名は `maleicacid.tv.programRequest` / `maleicacid.tv.channelRequest` とし、保存用 schema 名 `maleicacid.tv.program` / `maleicacid.tv.channel` を名乗らない。

Rust は受け渡し用 JSON を serde 型へ読み込み、検査し、保存用JSON、識別子、切り詰め診断、統合した番組の構造化factを返す。TIS は Rustが返した保存用JSONをそのままTvProviderの`internal_provider_data`に保存する。TIS runtimeのpolicy結果、track identity、Android投影結果はbuilder入力へ含めず、保存JSONへ戻さない。

標準の`LONG_DESCRIPTION`は新規行と既存行で同じTIS書式を使う。既存BLOBは未加工でRustへ渡し、言語と詳細の更新・切詰め状況をRustが判定する。Kotlinはその結果に従って旧標準列全体を維持するか、構造化事実と現在の補足から再生成する。旧列から本文・補足・言語を復元しない。旧v1の表示選択と欠落判定はRustの設計を正とする。

衛星のp/fと拡張scheduleは同じ言語の詳細を別々に送出できる。TISはAndroidに公開する番組行を選び、同じ放送回の詳細候補・送出元と表の安全な完成をRustに渡す。番組行の採否と詳細観測の受け渡しを分け、掲載周期と言語別の採否はRustが判定する。独立したFilterの読み取り順は放送版の新旧に使わない。完全性や掲載周期を用いた更新契約はRustの設計を正とし、その統合結果を標準列とBLOBの双方に使う。

TIS は保存データの型、正規化、必須項目判定、欠落補完、旧形式互換、識別子抽出、サイズ上限処理を実装してはならない。TIS 側で `0`、`false`、`jpn`、`UNKNOWN`、空文字などを使って必須項目欠落を補い、provider-data を成立させてはならない。

`DescriptorDiagnosticV1` は Rust が生成した正規 JSON を正とする。TIS は `DescriptorDiagnosticV1` を項目ごとに再構築してはならない。TIS が保持する場合は、Rust 生成の正規 JSON を不透明な文字列として透過保持する。

TIS の試験は、受け渡し用 JSON の細部を保存形式として検査しない。検査対象は Rust provider-data builder が返した保存用JSON、識別子、拒否診断に寄せる。

scan cancel受付は共有cancel flagの短いmonitor区間で行い、Provider I/Oを保持するpublication lockをUIから取得しない。受付後は最終SI snapshotのretryと次のchannel/program公開を拒否する。既に開始した公開はscan workerの所有で完了させ、取消しを過去の書込みのrollbackとは扱わない。

service_typeが未解決のSI factはSERVICE_TYPE_UNRESOLVEDとしてPENDINGへ写像し、section ingest後の再評価を継続する。解決済みの非対応service_typeだけをUNSUPPORTED_SERVICE_TYPEとしてterminal UNSUPPORTEDへ写像する。Rust意味factのNoneを、Kotlinで非対応値が確定したかのように扱わない。

### live SI初期待ちのPMT取得

PENDING中もPATで得たPMT PIDを既存controllerのupdatePmtFiltersへ渡し、PMT取得を継続する。初期待ちは再生開始・Program公開・CAS確定を待つ条件であり、PMT filter開始を止める条件ではない。scanとliveは同じPMT更新入口を使い、新しい取得ownerやretryを持たない。
ライブ更新では既存channel IDの一括照会後に、登録済み対象局の番組fact・有効な更新区間・確認済みの空情報を前回の正常評価と比較する。未処理の再試行がなく同じ入力なら、番組行の投影・照会・書込みを省略する。setup・boot・backgroundは毎回の必須照会とcommit判定を行う。既存channel IDはpublication単位で一括indexし、ServiceKeyごとの同一queryを繰り返さない。`ChannelStore.indexExistingChannelIds`を唯一の既存channel照会契約とし、production/testとも一括indexを直接供給する。Program insert/updateはService単位で最大64 operationのContentProvider batchへまとめ、canonical genre readbackもService単位の1 queryへまとめる。obsolete rowのdeleteも各authoritative window内で最大64 operationのbatchとし、Program件数分の個別Binder往復を設けない。batch failureは当該Service/windowのpublish failureとして既存dirty-window retryへ接続し、部分成功をライブ公開全体の正常評価として記録しない。

### Program書込みのIPC予算

Program insert/update/obsolete deleteは最大64 operationと、IBinder.getSuggestedMaxIpcSizeBytesのrequest全体サイズ予算の両方で分割する。推奨値は実buffer容量・空き容量ではない。Android 15 applyBatchのinterface token・AttributionSource・authority・件数・各ContentProviderOperationをParcel化して計測し、公開推奨値自体がtransaction buffer上限から安全な余裕を設ける目安であるため、追加で半分へ縮めない。Rust正本が正常生成するprovider-dataの上限と標準列・envelopeを合わせた単一行を同予算内で受理する。単一operation超過は書込み前に日本語診断で失敗させ、schemaの切詰め・再解釈は行わない。正常空EITの必須サービスProgram照会は未実装storeで失敗し、明示query成功だけを公開完了として扱う。
scan全体のtyped terminalの確定も同じpublication fenceへ直列化する。終端確定後のcancelは拒否し、既に確定したCOMPLETEDやcommit副作用を遡ってCancelledへ書き換えない。Managerの正常return経路はScanResult.terminalだけを状態へ写像し、task cancel flagを再混合しない。
scan全体の終端処理はpublication fence上で行い、Provider最終commitに入る前にcancel flagのmonitorで取消し受付を閉じる。この確定点より前に受理した取消しをterminalへ反映し、以後のcancelはProvider完了を待たず拒否する。既に確定したCOMPLETEDやcommit副作用を遡ってCancelledへ書き換えない。Managerの正常return経路はScanResult.terminalだけを状態へ写像し、task cancel flagを再混合しない。
既存Channelはsetup/rescanで同じIDのmutable列を更新し、immutable COLUMN_TYPEと初期可視性markerを通常updateに含めない。未公開版の方式誤登録を移行するためのChannel再作成・旧row削除は実装しない。

### current callbackの投入・実行失敗

caption/sessionのcurrent callbackとplaybackの通常task sequence枯渇・想定外投入拒否は、成功や無診断dropに読み替えない。原因をログへ保持し、既存release fenceを閉じた後、同じexecutorのterminal cleanup controlで診断/PlaybackUnavailable/Session video unavailableと解放を実行する。cleanupだけは通常sequenceを消費せず、枯渇後も既存ownerで解放を再試行できる。通常identityの再利用、別executor、第二の資源台帳は導入しない。release/shutdown競合の遅着callbackだけは無視する。

受理後に実行を開始したcallbackのRuntimeExceptionも、同じ失敗通知とterminal cleanupへ渡す。開始済み入力の所有権はactionが管理し、失敗通知のためにonDiscardを重ねて呼ばない。

Filter callback入口ではFrameworkのcallback lockを保持する区間でowner完了やdata permitを待たない。playbackのAV/PES callbackは即時入口から既存ownerへ待機なしで有限投入し、満杯はtask実行失敗と区別し、AVは構成済みCodecがある場合は前掲の圧縮入力欠落回復へ接続する。構成前HEVCの実入力欠落は前掲のHEVC入力欠落契約に従い、受付identityを閉じて直ちに`VIDEO_CODEC_ERROR`による停止・解放へ接続する。構成前の他codecだけ既存decoderのbackpressure時計へ接続し、継続拒否は既存startup期限でvideo codec failureまたはaudio unavailableへ写像する。PES容量喪失は既存字幕continuity lostとFilter退役・再生成で局所回収する。各Filterの未処理損失通知は一つに束ねて既存controlへ渡し、別queueやtimerを持たない。generationとFilter identityが失効した入力はこの通知を発行しない。受理されなかったMediaEventは入口で解放し、解放失敗は既存ResourceCleanupへ同期保護した登録だけを行う。登録listのlock内でnative解放を呼ばず、再試行は同じplayback ownerだけが行う。受理済みでrelease後に失効したcallback、未実行の破棄callbackもeventを解放し、Filter close後に未実行eventを回収して未完解放がないことを確認した後だけglobal再生登録を解除し、executorを停止する。PESはFilter closeで未読bufferを回収し、再選局後の旧Filter/generationを新しい受信へ読み替えない。別queue・cleanup owner・retry loopは追加しない。

字幕presentationの同一PTS置換は、既存queueを変更せずに置換後のbytes/境界数を検査し、token確保成功後だけ既存Displayと同じframeTokenに従属するClearを同じcommitで削除して新境界を追加する。置換後容量はこの両境界を除いた集合で判定する。容量拒否またはidentity枯渇では受理済みqueueを保持する。

### serial executorの共通投入機構

ControllerSerialExecutorとLifecycleSerialExecutorはPrioritySerialExecutorを継承し、単一thread、control優先/FIFO順序、owner識別、受理したdataのpermit返却、未実行taskの破棄を共有する。追加threadや別ownerは作らない。汎用controllerの既定上限1、TunerControllerのsection配送上限16、sessionの既定上限64は各利用者の方針に残す。playbackだけは既存16MiB AV Filter容量を共有受付予算とし、既存Semaphoreを1KiB単位で消費する。payloadを切り上げた予約にcallbackと各eventにつき1KiBの保守的な帳簿予約を加えるため、sample bytesとevent数の両方が有限となる。既存owner再入の一時保留にも同じ16MiB上限を適用し、通常queueと一時保留を合わせた予約上限は32MiBとする。1KiBは製品の受付予約単位でありJVM実測サイズやAOSP/ARIB規範値ではない。16MiBはTISのcallback未処理payloadを有限化する製品予算であってCodecやHALの実保持byte数そのものを表さず、PTS時間幅による別の拒否境界を重ねない。満杯でowner・permitを待たず、新しいqueueや入力コピーを作らない。有限control待機、owner再投入、callback入力の解放は各executorの方針に残す。通常identity枯渇後のcleanup投入も同じqueueへ入り、通常sequenceを消費しない。TunerController.releaseは外部ownerから既存cleanup classへ投入する。Tuner固有の終了失敗・呼出元所有の保持・再試行可否は本書「BS と CS110 の選局契約」を正とし、この共通投入機構では再定義しない。shutdown時に未実行の通常control/cleanup Futureを破棄する場合は同じQueuedTaskの破棄通知でcancel完了させ、同期callerを未完了Future待ちに残さない。既存の飽和・shutdown・取消し・投入/実行失敗試験は共通機構を経由する。

playback ownerでは、通常のCodec・MediaSync・映像返却callbackと、受理済みのFilter callbackを同じ優先度で投入順に実行する。通常の完了callbackはFilterの受付permitを使わず、停止時のFilter入力破棄の対象にも含めない。同期lifecycle操作、エラー・overflow・音声route変更の処理、およびterminal cleanupは引き続き優先する。

### cleanup classのFIFO

cleanup投入は通常task sequenceと独立した単調sequenceを同じPrioritySerialExecutor内で採番する。通常identity枯渇後もcleanup class内の順序を失わず、同順位commandをqueue実装依存にしない。cleanup sequence自体も最大値で明示失敗とし、wrap/reuseはしない。別thread・scheduler・cleanup台帳を追加せず、通常/control/dataの既存優先順位を維持する。
AV callback配列の途中処理が失敗した場合、現在eventがdecoderへ移譲される前ならfinallyで解放し、未処理の残余eventも同じreleaseMediaEventからResourceCleanupへ渡す。処理済みeventとdecoder所有eventは再解放しない。残余解放が失敗した場合も、その義務を同じplayback ownerの停止・解放再試行まで保持する。


汎用executeはdata配送に限定し、controlは明示入口から同じqueueへ投入する。Futureの型をmarkerで再分類しない。LifecycleのControlFutureTaskは開始前取消しと開始後結果不明の区別だけを担う。
MediaCodecのrelease成功を、そのcodecに従属するoutput bufferの寿命の終端とする。返却に失敗したPCM参照は親Codecの解放成功まで保持する。ResourceCleanupでは親Codecと他の資源の解放失敗を再試行する。閉鎖済みの親Codecへ到着した旧DecoderPipelineの出力callbackは返却しない。他codecやMediaEventの未解放義務は同時に完了扱いにしない。

MediaEvent解放の初回失敗では既存released fenceを立て、PLAYBACK_RECOVERY_FAILEDを通知し、既存terminal cleanupを同じplayback ownerへ一度投入する。通常AV入力の処理を継続せず、Filter closeによるcallback解除と有限の受理済みqueueの破棄を行う。AOSP Filter.closeはnative close失敗前にもcallbackを解除するため、保持量は既に受理したevent・decoder予算と既存資源の解放義務に閉じる。未解放義務は捨てず、同じResourceCleanupの再試行まで保持する。

### MediaSync音声IDと遅延callback

音声consume callbackはsync identityおよびplayback generationを照合してからoutstanding mapを変更する。同一MediaSyncではIDをchecked incrementし、解放済みIDも再利用しない。Int最大値ではfail-closedとし、callback寿命を推測する台帳は作らない。新MediaSync作成時だけIDを再開でき、旧sync callbackはidentity/generation fenceで拒否する。

### 音声PIDのみの切替

Sessionの再生開始判定とPipelineの音声切替は同じ実効音声構成を比較する。PMT由来のAAC ASCは帯域内PCEと同じRustの構成比較を使い、AAC LC・HE-AACのPCEの高さ情報を比較し、テキストコメントの差を無視する。同じ音声PIDでPMT ASCが初めて届いた場合、稼働中のCodecに適用済みのASCとPCM出力の条件が同じなら、現在の再生所有者へPMT情報を反映して再生を維持する。PMT ASCが取り下げられた場合は、同じFilterで構文確認済みの固定ADTSまたは帯域内PCEから構成を取得し、設定済みASCと一致すれば維持する。帯域内PCEの確認結果は、矛盾する配置または入力失効まで型付きAAC構成として引き継ぐ。撤回の比較保留には候補を複製せず、確定不一致で失効した構成を再利用しない。MediaFormatへの変換はCodecの設定時に行う。補助判定が失敗したときは、Rustの構成probeで単一の完全なADTSフレームを確認する。固定構成はヘッダから取得し、構成0は先頭PCEと実際の音声要素の種類・タグ・順序が一致する場合に配置を取得する。構成を得られない一時失敗でも、完全な現入力から既存のASCとの周波数または構成番号の不一致を確定できた場合は、PMT解除時の再利用候補から外す。配置を照合できない場合は直近の確認済み配置を保持する。同一選局で指定を解除して再生成する場合、新しいプロファイルでCodecを設定し、新Filterで照合したPCE由来のASCを採用する。その確認結果は次のPMT更新にも使う。指定解除後のADTS構成変更は既存の再生成で反映する。PMT ASCがない通常再生で帯域内PCEが構成変更を示す場合も、PCEと実際の音声要素を照合してから再生成する。開始・切替に使う実際の選択とCAS条件を再生状態に保持して直接比較する。同じ構成のPMT更新では選択中の入力情報を更新し、Codecへ渡したASCと再生世代を保持する。診断用のPMT記述子列と表示用profile/levelは比較に使わず、同じMediaFormat規則で決めたCodec profileとASCの要素配置・周波数は比較する。EITの音声配置が変わったときは、同じサービス・音声PIDを処理する現在の再生ownerで、デコーダ通知とチャンネル数から実効PCMマスクを照合する。経路再生成の通知待ちでは、再生成済みのデコーダへ反映する。デコーダの明示マスクを優先し、EITによる補完で実効マスクが変わる場合は既存の再生成を使う。音声切替で維持する映像については、映像PID・stream type・同じ実効Codec設定とPCRを確認する。

音声再選択は同一実効構成かつ有効な音声Filterを保持している場合だけ副作用なしとする。切替先に初めてASCが明示された場合も、稼働中のCodecと同じ構成と確認できれば同じ音声構成として扱う。同じservice/PCR/video、同じ実効音声デコーダ構成でPIDだけ異なり、主副モードの変更に備えて旧出力を分離する必要がなければ、音声Filterだけを交替し、Decoder・AudioTrack・MediaSyncと映像generationを維持する。旧Filterの遅延入力はidentityで拒否する。旧PIDの音声が既にCodecへ投入され、旧音声の出力が残り得る状態でAudioTrackの主副モードが変わり得る場合は、既存再生成で旧MediaSync・Codec・AudioTrackを回収してから新PIDを開始する。PMT ASCとEITに基づく要求モードが同じでも、新PIDの実フレームが宣言された配置と矛盾すれば適用を解除するため、旧出力の回収を省略しない。設定済みASCは構成照合用の候補に限り、新Filterで一致するまで採用しない。新出力が適用可能と確認できてからSessionへ選択を通知する。Filterだけの交替では新Filterの開始と、対象PIDに有効なモードの既存AudioTrackへの適用（通常音声なら旧モードの解除）の両方を確認してactiveSelectionの音声を確定し、Sessionに選択成功を返す。字幕と文字スーパーは稼働中の選択を維持する。既に目的のモードが適用済みなら再設定を要しない。新Filterの開始に失敗し、旧音声が残り得る状態で主副モードが適用中の場合は、旧TrackをOFFに切り替えず既存の音声失敗処理で旧出力を回収する。その他の失敗では未解放義務を既存ResourceCleanupへ保持し映像を継続して音声失敗を返す。旧入力と実際の出力モードがともに有効な場合だけSessionは旧選択を維持する。旧入力を既に閉じた場合や旧モードが失効した場合は音声失敗・回復とTIFの選択解除に従う。同じtrackの再選択もPipelineへ渡す。実Filter不在なら既存cleanupを再試行し、完了後にFilterを一度だけ再取得する。codec/構成変更または実出力PCM形式変更では既存の全generation再生成を使用し、既存MediaSyncへ別AudioTrackを再設定しない。


### 再生診断と最終表示の観測境界

再生のDEBUG診断は既存session/generationとPTS、MediaSync生成区間、Codecへの映像出力返却要求・完了・callback受信、Filter callbackからownerへの待ち時間、Codec入力の投入/再利用、Codec出力callbackのowner待ち、MediaSync音声消費を記録する。診断はavailabilityの根拠、資源寿命、再試行、ownerの選択を変えず、追加workerや台帳を持たない。最終表示の識別はTISだけで実装せず、Framework MediaSyncのbuffer ID/queue結果とSurfaceFlingerの合成・表示traceを使用する。出力queue成功と実present、Codec→MediaSync入力callbackと最終出力を区別する。診断の有効化・platform差分・採取成立条件は`INTEGRATION.md`の「黒画面・停止不能・旧映像の診断採取」を参照する。

音声stream_typeは本番Filter設定と試験で一つの対応表を使い、真偽値をそのまま返す試験専用関数は設けない。

再生障害では既存ownerが資源解放直前にgeneration、障害理由、既存の全段階累計進捗とdecoder所有状態を記録する。入力予算の拒否診断は判定時のpending・投入中・incomingの件数とbyte、上限、各超過判定を保持する。投入完了Futureだけからowner消費済みと判断しない。診断のために解放を遅延させず、別worker・queue・再試行状態・容量を追加しない。

診断採取は開始から症状までの連続記録を保存し、今回の開始/トリガー区間・データ欠落・必要なnative境界記録の存在を機械検査する。native記録は同一プロセス・同一MediaSyncインスタンスで確認し、ログ4種の存在と対象TIS session/generationへの対応付けを分離する。対応付け不能な資料を対象再生の追跡成功としない。検査不能・不完全な資料を採取成立としない。トースト後のsnapshotを停止前の状態と同一視しない。これらは診断用の証拠の契約であり、製品再生の成功判定と独立する。

### 未使用の診断状態と試験専用関数

boot/background同期の未読AtomicLongと最終skip理由の複製、current-program ratingの未読診断snapshotは保持しない。既存ログ、Direct Bootの永続pending/skip理由、実際のEIT優先・Provider選択・失敗返却を利用する。sessionIdをそのまま返す試験専用関数は設けない。

### スキャン開始拒否

設定スキャンの開始を拒否した場合は、呼出元へ同期的に通知し、既存の設定スキャンの世代を維持する。 開始ボタンの表示、入力照合の着手前と反映前、管理側の受付で同じスナップショット上の開始可否を使う。表示した走査状態と同じ終端で解放待ちなら既存所有の解放を再試行し、解放済みなら開始する。再試行不能または旧状態の操作は解放再試行を投入せず拒否する。`ChannelScanManager` は走査状態と解放状況を同じ排他区間で取得し、その値を設定画面へ渡す。購読中の通知はメインキューに配送し、画面は配送時点で古くなった表示を適用しない。走査が実行中なら準備や走査の進捗を表示する。走査の終端確定後に再試行可能な解放のため所有が残っている間は、前回の結果と終了待ちを表示し、案内が続く場合は開始をもう一度押すよう伝える。未受付の要求は自動実行せず、解放後の新たな明示操作で開始する。世代枯渇の場合は今回生成した `ScanState.Failed` を表示する。

チューナーの解放で `TunerOneShotCloseFailure` を受けた場合は、同じSDKインスタンスで解放を完了できない。 同時にSIエンジンの解放も失敗した場合は、後続の有効な再試行契機に残ったエンジンだけを解放する。チューナーの所有と終端理由は維持する。`ChannelScanManager` はこの区別を未解放の `ActiveScanTask` に保持し、走査の終端結果を変更せずに画面へ通知する。`SetupActivity` は失敗を検知した時点、開始拒否時、画面を開き直した時に、開始ボタンを無効にし、終了待ちの代わりに端末の再起動を案内する。前回の走査結果は今回の受付拒否の理由と区別して表示する。設定スキャンでチャンネルを公開した後の解放失敗では、同じ世代の公開成功による `RESULT_OK` と画面終了を維持し、再試行不能と判明した最初の一度だけアプリケーションのコンテキストで再起動案内をトースト表示する。

### 音声のみの再生のSurface通知と再試行予約

音声のみのサービスではSurface着脱を理由にSessionの既存再試行予約を取り消さず、失敗世代・選局世代の照合を維持する。予約中はSurface通知だけを契機とするSI再評価を重ねず、予約の消費後に通常の開始入口で最新条件を評価する。映像を持つサービスはSurface変更時に従来どおり予約を取り消す。

### Live Program公開入力のProvider変更による失効

live Sessionは最初の選局からreleaseまでChannels/ProgramsのContentObserverを登録し、Provider通知は単一atomic dirty状態へ集約し、通知ごとのtaskを作らない。既存Session ownerの次の公開評価でdirty状態を消費し、ProgramPublishCoordinatorの前回ライブ公開入力だけを失効させ、dirty windowの再試行義務は保持する。次の通常SI再評価で同じ入力も再照会・再投影する。変更がなければ従来の早期省略を維持する。自分の書込み通知も失効対象とするが、通知から即時再公開やSI resetを開始しない。新しいworker・周期poll・Provider内容の第二台帳は持たない。

### ライブ再選局のSI初期化順序

ライブ選局でも既存ControllerのresetBeforeTuneが旧Section Filterを停止・失効させた後、新Filterを生成する前に、同じController ownerでAribSiEngine.resetとSectionIngestController.resetForTuneを実行する。Sessionは既存tuneForLiveへ初期化処理を渡し、旧callbackが有効な間にSIを先行resetしない。旧Filter解放失敗・Tuner不可逆close失敗では初期化と新Filter生成へ進まず、既存の選局失敗へ接続する。Sessionの再生状態は引き続きSession ownerが管理し、初期化callbackからSessionへ同期再入しない。scanと同じ切替入口を使い、別のSI owner・世代台帳・queueは追加しない。
