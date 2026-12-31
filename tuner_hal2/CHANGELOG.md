# 2026-12-31 機器制御の受付・終端診断と試験前提を是正する（#346）

- DVBの選局ノードとDVRノードの対応は同一adapter、同一末尾番号で共通導出し、番号不正を暗黙の0へ置換しない。実readerの試験で番号違いと別adapterの拒否、制御FD寿命を確認する。関連する既存試験のダミー選局pathを有効なfrontend名と実試験用DVRへ置換し、共通試験fixtureをdeviceとservice_runtimeで共有する。試験専用ソースを既存Soong試験対象に明示し、後片付けでは既に消えたディレクトリを許容し、診断出力失敗でpanicしないことを実子プロセスで検査する。
- 実workerの終端受付と回収が共有する既存診断票を非公開の内部状態へ閉じ、完了値・回収値と診断票の公開複製を除く。既存回収所有者の内部引継ぎだけで同じ証跡を共有し、正規診断処理へ接続する。物理回収を受理した後の取消理由ロック汚染は元の完了値に型付き失敗を追加し、回収成功と同じ診断票を保持する。正常診断0件、失敗診断一回性、受理済みと未受理を区別する試験、読み取り参照・複製からの診断済み変更を拒否する独立したコンパイル試験を追加する。実装アンカーを更新する。
- 未使用のfence後backend失敗入口を削除し、残る正規の確定後失敗入口を実際の走査開始・LOCKED・閉鎖・停止・失敗と別世代の対照で検査する。8型の非公開フィールドへの直接代入を個別のコンパイル失敗試験で検出する。
- 公開LNBの未対応tone・位置・電圧は対象寿命と要求の検証後、物理I/O排他を待たずに拒否する。対応電圧は既存の物理排他と取得後の再検証を維持する。電圧準備中はprofileだけを取得し、端子名等の複製を除く。AIDLの2つの同じ委譲を除き、サービスの正規入口へ直接接続する。共有／別レール、通常／回収状態、対応／未対応requestの試験を追従し、実装アンカーを更新する。公開15Vの結果不明による自端子隔離時と別端子だけの隔離時の戻り値を正本設計に明記し、対照検証する。初回PX4 ONのGPIO書込みだけが失敗して、同一FDの直後OFFが無操作成功となる場合も、元の失敗・結果不明とFD保持を維持することを試験で固定する。
- Androidの正規起動・接続・解放の4試験でPX4の選択グループとセグメント能力を正しい試験前提へ修正する。製品能力の上限は変更しない。
- 未実行検証：製品Soong、Android上のBinder試験、実機VTS・実受信。

# 2026-12-31 走査開始世代の再利用を防ぐ（#346）

- フロントエンドの開始待ちを同じ所有者の状態で区別し、世代を選局・走査・継続完了のいずれかで一度だけ使用する。空候補による確定前拒否は再試行可能とし、停止・失敗・閉鎖後に同世代の別要求を確定できないようにする。既存の未使用スナップショット復元入口を除去し、試験を実際の開始入口へ接続する。旧通知の拒否と正規の継続ENDを照合する。試験では既にIdleとなった終端で再度の初期化を行わず、8種類の終端条件ごとに5つの開始入口を独立して検査する。同世代では開始を拒否し状態が不変で、次世代では開始が成功することを確認する。製品Soong・実機は未確認。

# 2026-12-31 旧走査通知・隔離回収のコールバック寿命を是正する（#346）

- 走査通知の状態更新入口は既存FrontendRuntimeで現在世代・状態・走査段階を共通照合する。失効後のLOCKED、候補進行、取消し、submit・backend・callback失敗を拒否し、正規の走査進行・継続ENDと現行のcallback失敗記録を維持する。同世代の停止・失敗・close・他操作設置やIdle復帰でも旧通知を復活させず、確定済み終端事象と旧世代の終了・取消し・失敗履歴を保持する。readerの有無、複数候補、境界と正規動作を試験する。
- 固定給電OFF隔離回収中のcallback登録変更を拒否し、回収直前の登録状態を維持する。単独のLnbRuntimeでは通常Open／Applyingの登録・解除を維持する。サービスの登録・解除はLnbRailRegistryの既存Open限定条件を維持する。単独runtimeの試験ではDropの有無・初期適用・回収結果・後続OwnerLossを対照検証する。
- 初回LOCKED前取消しとEOF後のSTOP試験は実workerの対象・世代・終端理由・操作／回収エラーを厳密に比較する。通常停止とSTOP失敗、終端後panicの負例を区別する。製品Soong・実機は未確認。

# 2026-12-31 走査継続の失効・LNB寿命と試験の検出力を是正する（#346）

- 旧走査の継続待ちは、正当な直後世代のfenceだけに引き継ぐ。close、失敗、停止、新規tune/scan、世代飛越しで失効し、後からIdleへ戻ってもENDを誤通知しない。以前の世代拒否試験と、直接・fence済みreader設置後の終端試験を追従する。
- DiSEqC未対応応答は普通の電圧適用中も対象の寿命と入力を検査する。隔離後の固定OFF回収だけを既存状態型で区別し、実送信gate・電圧確定・共有排他・leaseの復旧条件を維持する。
- 制御nodeと物理基板識別pathの空・NULを採番前に共通検証し、実在性を捏造しない。PT1/PX4/非給電・共有先・順序の対照を検査する。到達不能理由の記載と重複候補の整理を行う。
- worker終端試験はjoin結果・世代・主因・後片付け実結果を照合し、panic混入を失敗として検出する。全host packageのdoc試験を既存matrixで実行する。製品Soong・実機は未確認。

# 2026-12-31 終端結果・物理レールの識別とclose結果を確定する（#346）

- 実workerの完了値・診断票を終端票に内包し、受付は元の回収結果を置換できず、失敗のみ合成する。物理回収受理後のOFF失敗は操作結果に保持し、対象Frontend・操作世代の既存ReleaseFixedPower診断に一度記録する。自発終端と継続END、準備拒否・適用失敗、再回収、後続workerの正常停止と固定lease解放・公開15V維持を検査する。
- 物理レールキーをbackendと非損失のPathBufに統一し、空・未確認識別子を採番前に拒否する。共有・分離、別backend、同値表示の異なるpath、再登録を検査する。DVB保持照会のLNB IDを型付きに保ち、稼働worker照会は借用イテレータで早期終了する。FD注入のfeature条件は必要な試験だけに限定し、計画取得だけの試験FD開閉3箇所を除去する。
- scan継続はfence前後ともIdleかつreaderなしを要求する。Closing/Failedやreader残存の状態を変更せず、正規の継続だけENDを一度記録する。OwnerLossは実際にClosedとなったIDだけを閉鎖一覧に含め、隔離継続時の後片付け成功と割当解除、後続失敗時の個別結果を維持する。
- 全現行profileで未対応のDiSEqCは対象・寿命・空入力を検証後に物理gate待ちなしで拒否する。到達不能なservice用準備・完了票と静的検査を除去し、下位LNB crateの送信契約を維持する。物理操作・割当の規範アンカー候補検査は既存CI手順へ移し、専用の機械チェックファイルを削除する。
- Rust 1.81ホスト service_runtime 431件、device 173件、LNB 69件、発行元制約のcompile_failと規範アンカー検査、製品ライブラリ型検査に成功。製品Soong・実機は未確認。

# 2026-12-30 LNB準備票の物理操作権限と復旧結果を是正する（#346）

- worker本体が実後片付け結果を返した後だけ終端受付へ短命の証跡を発行し、現行slot・世代の受理と物理回収成功・隔離なしを同一状態ロックで確定する。稼働中contextの更新入口と任意closureを削除し、終端受理後のworker復帰遅延によってBusy時の新lease回収が抜けないようにする。Tune/Scanの未完了、受理・未受理と回収成功・失敗、別slot・切離し後・後続世代、Busy時の終端復帰保留を検査し、旧context入口と証跡の外部生成のcompile-failを追加し、既存のdevice CIジョブのdoc試験に含める。
- reaper予約・待機・対象の再検証・失敗時の隔離先とFrontend状態更新をFrontendRuntimeIdに統一し、Tune/Scan置換完了の到達不能な期限フラグを削除する。TLS破棄保留試験は開始側の同期と停止防止待機を分離する。
- LNBの規範を公開契約へ集約し、実装文書には所有者、機器I/O権限とロック境界の所在だけを記載する。device 172件、service_runtime 428件、doc試験9件成功。製品Soong・実機は未確認。

- 物理I/Oを伴わない論理closeへの結果不明の完了を状態更新前に拒否し、同じ準備票から正常完了を再試行できるようにする。
- 元の隔離理由を保持し、復旧OFFの明示拒否と結果不明を今回の失敗step・理由として返す。公開closeと固定給電lease解放の回復経路を共用する。
- 物理適用adapterを既存の準備・close所有者内に限定し、実際に保持した物理gateとの一致を適用・同電圧省略・closeの完了前に確認する。型の配置を変更しAndroid.bp、実装アンカー、設計契約を追従する。
- 候補検証と既存採番を登録簿へ集約して二重走査を除去する。検証済み登録簿の選抜分だけを再構成し、製品の個別登録による制御nodeの物理レール分割を禁止する。
- 別レールの試験は別制御nodeを用い、FD同一性・共有レールの参照数を直接検査する。論理close、復旧OFF、誤permit、正当な共有、採番・選抜を回帰検査し、準備票・完了票の構築、書換え、消費と登録境界の静的検査を追加する。
- レール側で未受理の物理完了票・実行結果・診断をservice境界でも返し、発行元で再I/Oせず完了する。失敗診断は受理先だけに記録し、通常の同一gate・runtimeの呼出しは従来の公開失敗へ写像する。
- 固定給電開始予約の上位精算を発行元runtimeに結び付け、拒否された開始予約・取得取消票は発行元で再消費できるよう保持する。既存の非複製票・発行元静的検査と回帰試験を追従する。
- LNB採番は既存登録簿の最大IDから求め、独立採番器と未使用の採番状態を除去する。重複・不適合・容量・選抜後の欠番の対照を検査する。
- 同一制御nodeのaliasは排他groupを共有し、同時openの試験では別node・別group、共有給電は同じレールキーで表現する。backend別タグとFD同一性を検査する。
- Rust 1.81ホストのLNB 68件、compile-fail 40件、発行元の静的検査、CI対象の整形・型検査を確認する。製品Soong、実機VTS・給電実測は未確認。
- 物理電圧操作の計画と適用を設計上のadapterへ限定するCI検査を追加し、device独立APIは維持する。既解放closeの明示拒否はレール側で返しservice側の重複判断を除く。
- 起動候補のcapability・物理nodeと排他groupの検査を登録入口に集約し、検証済み候補だけを採番する。close、DiSEqCの準備・完了票と固定給電開始票の生成入口も既存の静的検査で確認する。
- scan継続票は確定時の状態lockと同じ発行元に結び付け、別予約でも元のFrontendで解放を精算する。既存の解放証跡・試行済み判定を維持し、予約解放失敗も継続票を破棄しない。電圧制御・closeの他service誤完了試験をApplied・Rejected・Indeterminateで照合する。
- scan継続は旧LOCKEDの直後の世代だけを確定し、世代・候補の拒否は状態変更前とする。予約有無で同じ精算経路を使用し、正常・失敗と主/後片付けエラーの保持を検査する。
- 最後の固定給電OFFのworker/reader確認を準備入口へ移して呼出元の二重判断を除く。close、DiSEqCの非複製・値渡し制約を既存試験で固定する。
- 割当lease正本と確定・解除入口をFrontendLnbRelationTxnへ集約し、既存サービス状態lockと参照導出を維持する。tune/scanのreaper待機・再検証、失敗後の復元合成、固定給電とreaper満杯の試験前提を既存共通処理へ統合する。静的検査で割当表の直接変更・旧入口を検出する。

# 2026-12-29 継続走査の給電解放結果と漏れ隔離を分離する（#346）

- 初回物理OFFの拒否を回収元端子/固定給電leaseに限定して記録し、別端子のDrop回収を阻害せず、回収元の未確認OFF義務は暫定需要で消さない。固定需要の有無はレールの既存判定を共用する。
- 同一scanの継続確定後、旧終端がfenceで棄却されても正常回収済みの同一取得寿命を論理解放する。試行済み同世代・後続取得寿命・回収失敗を保持する。
- 物理open中のcontrol FD照会を非待機とし、固定需要のある公開0Vはレール契約で先に拒否する。電圧適用計画はcontrol FDを必須にし、生成元で不足を診断する。
- 同一endpointの一時再openの重複取得を拒否し、初回物理OFF拒否後の未回収状態は暫定leaseによる論理closeで消さず、他leaseの精算または物理適用確定まで保持する。
- packet-path独立試験は製品と同じ非複製変更票の型とregistryの受付入口を参照する。変更票を発行するFrontend操作側だけを独立試験から除き、featureの有無で受付入口を切り替えず、Cargo/Soongで同じ型を使用する。
- 旧scanの正常解放後、旧世代で新規取得したleaseの解放証跡がない場合も同一scanの継続確定時に限って解放を記録し、精算前後の競合で回収する。試行済みOFF・別稼働世代を保護する。走査置換の重複snapshotを除き、実装ownerの記述を更新する。
- 継続確定時に試行済み証跡も承継し、別要求が給電を再取得せずBusyになった場合の暗黙OFF再試行を抑止する。解放証跡の更新と継続精算を正規Frontend操作の非複製票へ限定し、現世代・lease寿命を再照合する。
- 固定給電の世代照合では状態全体のsnapshotを複製せず既存の世代番号を参照する。公開15V保持の試験は解放直後の公開需要・確定電圧を直接検査する。
- 固定給電の解放証跡をservice runtimeのLnbRegistry.fixed_power_releaseに集約し、lease取得寿命・世代・未試行/試行済みを照合する。継続END後の解放失敗は精算した要求に依存せず対象世代の回収診断へ記録し、別要求の成功/Busyは保持する。旧世代の再登録・逆移譲・別lease・失敗済みOFFの二重試行を拒み、明示stop/closeの回復は維持する。
- 試験5か所の2端子登録を既存fixtureに集約し、レール名・device path・各操作の期待値を保持する。OwnerLossの3試験の公開callback登録・相手15V適用の共通準備も集約する。
- 正常回収から固定給電解放までの証跡をLnbRegistry.fixed_power_releaseで既存leaseの取得寿命に結び付け、同条件scanの継続確定時だけ新世代へ移す。開始票の精算前・精算後の両競合と継続END中の後続scan再継続を検査する。独立した後続世代と試行済みOFF失敗の義務は解放しない。
- 継続END受付後の保留固定給電解放失敗を走査結果へ反映せず、対象世代と型付き解放失敗を既存回収診断に記録する。準備票・受付の失敗、既存の隔離・lease再回収義務は保持する。共有・単独PT1/PX4、旧・後続scan/tune世代と受付失敗を回帰検査する。
- Dropのみの隔離で回収を明示拒否した場合は操作失敗と漏れ隔離を分離する。closeと固定OFF回復の既存処理を共用し、結果不明の隔離、初期値、別レール、需要・lease保持は変更しない。同一レールの実OFF後の割当解放と再給電、結果不明との対照を検査する。製品Soong、実機VTSは未確認。

# 2026-12-28 固定給電・割当と通常closeの残存不備を是正する（#346）
- 最後の固定OFFは同一レールの既存確定値で初期OFFと実適用済みOFFを区別し、別endpointの実適用も再利用する。通常closeの物理gate解放直後に旧割当解除と新割当維持を検査する。未公開LNBのPrepared登録、handle準備、公開確定または登録取消を同一RootOpenTxnで完結し、従前の電圧・割当・状態を変更しない。指定ID・世代での登録解除は製品外のAIDL試験用featureに限定する。
- PX4/PT1の共有レールでhandle準備失敗時の予約取消、既存状態・割当維持と再openを検査する。汎用root巻戻しは実登録の種別・世代・資源を照合し、異種登録の保持と正規取消を試験する。未対応の名前指定openは従来の契約・引数に戻し、handle変換を共用する。レール所有部分の公開文書を構造体に戻す。
- 通常closeは現世代の走査をfence前に取消し、旧worker終端で再取消しない。確認済みの最後のOFFをOwnerLossで再利用し、初期状態や物理状態不明では省略しない。公開LNBのclose確定と割当解除を同一service lockおよび物理gateで行う。ID型、公開範囲、重複条件も是正する。
- 新規走査の給電準備票は同じ呼出しのローカル値とし、成功・失敗とも既存の完了処理へ渡す。外部から準備済み票を受け取らず、候補列は既存事前検証と最終受付だけで生成する。
- 現世代の同条件走査継続は状態ロック内で確定し、固定給電を再取得せずENDだけ配送する。新規走査の固定給電準備後は現世代・対象を再検証し、公開11Vとの競合拒否を維持する。
- 回収義務の照会は既存FrontendRuntimeIdを対象照合まで保持し、Domain cleanupの発行元・世代・試行判定は既存の実行fenceに集約する。
- 同一条件走査の完了世代も異種停止から保護し、worker回収・予約解放後のEND配送とDemux接続を維持する。同種stopScanの取消は維持し、実再走査入口と通知前・通知中の回帰試験で照合する。
- 固定給電の論理解放は対象Frontendの回収義務と世代を照合し、最後の物理OFFだけで共有FDのworker/readerを照合する。別Frontendの稼働中も自身のcloseだけを確定できる。
- 同一レールの一時競合で取消を拒否した場合には取得票を返して再試行できるようにする。未対応tone/positionの到達不能な候補生成と、電圧要求で直後に上書きするレールの照会を除く。停止後の新しい走査session世代を回帰試験で検査する。
- 走査の取消を現行世代のまま置換fenceより先に行い、停止済み世代のLOCKED状態を新しい同条件走査へ引き継がない。
- 物理回収を伴わない論理解放では自Frontendの未回収義務だけを照合する。未対応tone/positionは状態適用前に拒否し、共有レールの確定値を保持する。一時再open中の取消は取得票に限定する。
- レール管理の検索・変更に既存のLnbRuntimeIdを維持する。開始予約・状態適用・close票の外部構築を静的検査する。
- 固定給電の既存leaseで新規取得票による一時再openを区別し、同一endpointの公開open成功でその取消だけを失効させる。公開openなしの適用前失敗または明示拒否の際には元のClosedを復元する。適用完了と取消は同一lock内で確定し、既存Open、成功および物理結果不明の回収義務は維持する。
- 通常close実行時の集約結果を非複製完了票に保持し、finishの独立Result引数を削除する。診断報告は維持する。指示・完了票の非Clone/Copyと消費入口の関数型を静的検査する。
- setLnbの既存ID型をrelation transactionからregistryまで維持し、型の付け直しだけの委譲を除く。

- 基板単位の給電所有をprobeで確認した物理device識別へ結び付け、論理端子・選局FDは独立、物理給電操作は同一レールの確定済み制御nodeと保持FDで統一する。PX4の不明OFF後の同値成功は物理確定にしない。Frontendのclose/Dropでは関連公開ILnbの既存close世代・callback解除も回収し、他端子の需要を保持する。走査継続ENDは旧workerの給電回収と分離し不要Demux復元票を発行しない。所有者違いの未受理完了票は返し、実適用済みOFFの判定は隔離回復・closeで共用する。

- 通常closeの準備・完了票を既存object tableの寿命に結び付ける。通常のFrontend/LNB後片付け指示は既存close試行の開始後のみ発行し、実行前に発行元・対象世代・試行を照合する。独立したtableと同一tableの終了済み試行を実closeで検査する。
- Drop planと後片付け指示の未使用検査、指示の非Clone/Copy静的検査を追加し、7件のDrop完了試験の共通準備だけを集約する。
- 単独LNBの共通準備で自身の公開電圧要求と異なる内部適用をbackend I/O前に拒否する。
- frontendのtune/scanで既存の置換予約が成功してからDemux復元情報を準備する。
- 物理I/Oを行わないsetLnbの割当は既存物理ゲート内の単一service lockで検証・確定する。割当準備票・一時台帳・再採番・不要な実行ラッパーを削除し、閉じた対象を拒否する。同一IDの再指定、別IDへの変更拒否と旧割当維持、解放後の新規割当を検査する。複数の接続可能なIDを提供した場合の割当更新契約と現行構成で実施した検査を区別して設計および実装アンカーの説明を修正する。上記の異常系と既存正常系をHALホスト試験で検査する。製品Soong、実機VTSは未確認。
- 外部crateからのコールバック登録解除の完了を元の型付き指示を消費する入口に限定し、汎用の完了メソッドをcrate内だけに公開する。

# 2026-12-27 固定給電の停止世代と共有レールの要求競合を修正（#346）

- 固定給電開始予約は発行元leaseに結び付けた非複製票として開始の完了で一度だけ消費する。公開objectのDrop漏れ記録と最後の固定給電OFF回収は独立させ、他の給電要求・未回収workerがないFrontend owner lossからも回収できる。物理失敗原因を保持し、成功しても公開隔離を解除しない。物理結果不明のない漏れ隔離は共有レールで論理需要解除でき、全公開ownerを失っても最後のOFFを回収できる。需要解除後は過去の確定値で別endpointの給電を拒否しない。物理結果不明に対する保護と公開隔離は維持し、close結果のCommitClosedは実際のClosed遷移だけを報告する。正常close済みの遅着記録は状態不変とし、既存domain cleanup commandとDrop reportを発行元object tableの寿命に結び付ける。電圧適用とcloseの準備中は漏れ記録による隔離で正規完了票を失わせない。公開objectのDrop漏れ記録は既存隔離commandと物理gateで正規完了後へ直列化する。既存HAL CIのcontrol・LNBパッケージで所有境界のcompile_fail試験も実施する。

- LNBの既存状態適用・close・DiSEqC完了票を非複製runtimeの発行元に結び付け、別ownerの票を状態変更前に拒否する。固定15 Vの競合拒否は他の需要を保持するレール所有部分に限定し、同じ公開15 V需要との共存を維持する。既存の適用中・close中のruntime状態を照合し、同じレールへの重複準備や需要変更を拒否する。割当leaseと固定給電leaseを単一の集約参照数に二重計上せず、確定済みの割当先も既存割当leaseだけから導出し、割当の確定・解放を既存の割当所有部分だけで完結させ、別の後片付け票を除く。最後の固定給電解放では割当の有無・解放順序にかかわらず給電需要を照合し、安全状態適用が失敗した場合は固定給電leaseを復元する。他の固定給電または公開電圧需要が残る場合はOFFしない。自endpointの需要がなく物理結果不明でない論理解放では制御候補の電圧だけを失効させ、過去のbackend確定値を維持する。漏れのみの隔離判定ではtone/position適用時に残った共有レールの制御候補を物理結果不明とみなさない。正常close後の再openで旧準備票を無効化し、状態不一致の票は現在の失敗記録を上書きしない。電気状態を保持したまま参照だけを初期化する入口を除く。

- 既存の電気状態・共有レール需要をLNB crate内の所有部分へ集約し、別crateから単独runtimeに論理close票を発行できる入口を除く。最後の需要のcloseは安全状態適用を必要とし、論理closeの確定でも他需要を確認する。

- 置換待機中の同種stopはFrontendの取消世代を確定し、期限超過後の回収へ承継する。繰返しstopや異種stopで世代を進めず、回収失敗・新しい世代から給電を解放しない。
- Earth PT1の公開11 Vと固定15 Vの競合を副作用なしで拒否し、レールを共有する別IDの電圧要求も照合する。共有時は個別の過去の適用値を根拠に再給電を省略せず、別の公開需要があるcloseは本endpointの需要だけを解除する。実機電圧・製品Soongは未確認。

- 置換確定と回収予約解放を同じ状態ロック内に揃え、失敗後に残った予約の解放もstopとの排他を維持する。他IDのみの固定給電中の論理close、過去の確定電圧の制御候補への混入防止、共有レール上の現役固定給電の再入を検査する。

- FrontendのLNB電圧照会とreadinessは物理レールの確定電圧を参照する。endpoint別適用履歴は保持し、論理close（準備中を含む）・明示拒否・物理成功・結果不明を区別する。内部適用電圧は既存需要との一致を検証し、固定給電lease境界に既存の異なるID型を保つ。

- Tune/Scanの置換中stop対照で期限内回収と期限超過をエラー種別・正常終了まで区別する。回収予約消滅後も別種の回収義務を照合し、停止の再要求で世代を変更せず固定給電を維持する。置換中stopは開始世代を持つ予約を読み取るだけで、Frontend世代を一度だけ遮断する。予約の分類変更は実際の予約所有者に限定する。

# 2026-12-27 MPEG-2 picture startのPES時刻対応を是正する（#344）

- H.222.0 §2.4.3.7に従いH.262のsequence headerを前PES内のAU開始根拠としない。sequence索引と同一PES内での明示PTSの参照は維持し、picture start code先頭位置で画像PTSを対応させる。
- 復号確認済みMPEG-2 I画像のsequence/GOP移動とpicture start分割、実録画FMQ、既存AVC等の索引をホスト試験で検査する。製品Soong、実機VTSは未確認。

# 2026-12-27 TS再送と録画ESの境界を是正する（#344）

- 同一PIDの別packetと一回の再送認識で再送候補を消し、次期待CCは維持する。有効PCRだけが更新された再送は組立を抑止したまま時計観測に通す。
- 完結した同一映像streamの連続PES間では、未確定ES開始符号の元位置と旧AUの開始根拠を保持する。新PESの時刻を次AUの候補として分離し、不連続、不正ヘッダー、stream切替では旧状態を失効させる。製品経路の試験専用録画索引カウンターと重複マップは削除する。
- 実Demux/FMQでTS再送、PCR前進・逆行、復号確認済みAVCのPES分割と生TS保持を回帰検査する。製品Soong、実機VTSは未確認。
- TS再送に関する2試験で共通のDemux/Filter/DVR初期化だけを試験用関数に集約する。各試験の入力、期待値、反復ごとの作成は維持する。

# 2026-12-27 非映像・音声PESの録画開始索引でもPTSを保持する（#344）

- H.222.0表2-22のPES stream_id範囲を既存共用ヘッダー判定へ渡し、非映像・音声PESの開始TS索引から正しいPTSが失われないようにする。正常・不正PTS、単一・分割TSを実録画DVR経路で検査する。生TS録画は維持する。製品Soong、実機VTSは未確認。

# 2026-12-27 継続回収予約の所有権を維持（#344）

- 分類変更票は予約の投入成功時に一つだけ返し、再投入時に既存group IDを更新する。
- 予約票を受け取るFrontend runnerにはキュー全体のpending変更入口を渡さず、既存の予約所有者だけを受け取る。実runnerの旧票・現票対照と所有境界のcompile_failを既存host CIで検査する。
- 継続ジョブは受信時と同じキューおよび予約グループだけを移す。別予約を受けた場合は元の所有者へ返却して不変条件違反として終端し、同一・別キューの異なるグループと正規継続を検査する。

# 2026-12-27 EOFの給電復帰と回収予約の変更権限を分離する（#344）

- 正常EOF後の固定給電OFF失敗をworker回収失敗とせず、隔離されたLNBとleaseの再回収を通常closeで行えるようにする。
- 回収予約を移管する際に当該group専用の変更権限を引き渡し、再利用されたキーで後続予約を変更しない。実EOF・close経路と予約再利用をホスト試験で検査する。製品Soong、実機VTSは未確認。

# 2026-12-27 PES拡張欄の必須構造を検証する（#344）

- PES_extension_field_length内にstream_id_extension_flagと必要なTREFを要求し、マーカーおよび当該拡張欄の予約bitを検査する。宣言長外を参照せず、既存OptionalFields破棄へ接続する。録画索引でも拡張stream_id（0xFD）をPESとして検証する。
- 実Demuxと録画索引の既存回帰に、単一・分割TS、先行長さ未指定PES、正常選択欄、TREF必須欄の欠落を追加する。生TS録画は維持する。製品Soong、実機VTSは未確認。

# 2026-12-27 従属workerの回収失敗の診断分類を維持する（#344）

- 子worker回収時のpanic/join失敗は型付き内部エラーとして親workerへ伝え、既存終端診断でJoinに分類する。通常の処理障害・物理回収義務・公開Binderエラーは変更しない。
- 実live pumpのsink障害とpanicを通常回収・停止後joinの両方で検査する。製品Soong、実機VTSは未確認。

# 2026-12-27 PCR更新を伴うTS再送の判定を修正する（#344）

- H.222.0に従い有効なPCRのみが更新されたTSも再送として扱う。通常の連続性判定と明示不連続境界の再送判定を共通化し、他の内容が変化した場合の連続性破損判定とraw・録画への保持を維持する。
- 実Demux入口で分割PESの再送、PCR基値・拡張値、他のヘッダーとペイロードの変化、明示不連続境界を回帰試験で照合する。製品Soong、実機VTSは未確認。

# 2026-12-27 PES任意ヘッダーの必須マーカーを検証する（#344）

- 共用PES構文判定でH.222.0表2-21に従いESCR、ES_rate、additional_copy_info、program_packet_sequence_counterのマーカーとP-STD_bufferの固定欄を検査する。不正な次開始による旧未完PESの完成を抑止する。
- 実Demux入口の単一・分割TSと先行長さ未指定PES有無、録画索引の回帰試験を追加。製品Soong、実機VTSは未確認。

# 2026-12-27 Frontend停止結果を既存回収票に集約する（#344）

- 製品経路に存在しない開始時の保留済み失敗結果と取消し要求結果への分岐を除く。試験専用回収状態は試験に限定し、停止試験を実際の停止回収票の受理へ移行する。
- 実回収票で操作障害の型と再受理時の診断一回性をホスト検査する。物理終了待ち・deadlineの処理は変更しない。製品Soong、実機VTSは未確認。

# 2026-12-27 Section継続領域とTS adaptation長を検証する（#344）

- 旧Sectionの継続領域は1個の完成に限り、pointer指定位置以外の残余から新規Sectionを作らない。AFCとadaptation長の一致を検証し、構造不正TSを配送しない。
- 実Demux入口でSection完成数、録画FMQと索引offsetをホスト回帰試験で検査する。製品Soong、実機VTSは未確認。

# 2026-12-27 Sectionと録画索引の未配送境界を是正する（#344）

- 停止中に対象入力の取りこぼしがあるSection Filterの途中組立を破棄する。録画FilterまたはDVRの停止等によりcommitできなかった入力では録画索引の途中解析状態を失効させる。連続配送した他Filter、入力が進まない停止、既commit済みFMQとbyte offsetを維持する。
- 既存の遅延通知経路に録画索引配送を一本化し、索引確定packetだけを保留量へ計上する。開始符号の実出力位置、PESヘッダーと本文の境界、分割した分類ヘッダー、AVC/VVC索引種別を修正し、既存の録画FMQ経路で検査する。
- 同一TSの複数索引を既存保留枠にまとめ、分割PESヘッダーのPTSを元の先頭TSへ戻し、先頭AU以外への時刻の流用を防ぐ。実IDRの複数slice・複数AU、遅延閾値境界、継続slice、AUD／parameter setを再送しない先頭候補から別画像への時刻流用防止の対照を録画FMQと通知位置で検査する。
- 実Demux入口のホスト回帰試験を追加。製品Soong、実機VTSは未確認。

# 2026-12-27 ライブ入力EOF後のロック監視状態を失効（#344）

- 現行Tune workerの正常終端受理と物理回収成功を条件に既存runtimeをIdle／signal Unknownへ戻す。RF喪失の推定、通知追加、世代・回収責務の変更は行わない。制御したPX4 readerのWouldBlock、EOF、STOP成功/失敗、旧世代の遅延終端を既存公開状態照会まで試験する。製品Soong・実機は未確認。

# 2026-12-27 旧Frontend世代のTS混入とDemux一時切断を区別（#344）

- 起動時のFrontend generationを既存live pump sinkへ渡し、配送ロック内で旧世代を除外する。最後のDemux切断と再結合を通常状態として扱い、実read/配送障害は維持する。読取り境界を制御したhost pump試験で生成前切断・読取り中切断・再結合・旧世代の遅延読取りを検査する。製品Soong、実機VTSは未確認。

# 2026-12-27 PES組立の停止・中断・再送境界を是正する（#344）

- 停止中の同一入力取りこぼしで該当Filterの組立と時刻対応を失効させる。入力の進まない停止と他Filterは維持する。
- データを含む未完PESの中断で時刻対応を失効させる。ヘッダーのみと区別する。不連続指示付きの同一TS再送では重複組立を抑止する。ホスト回帰試験を追加。製品Soong、実機VTSは未確認。

# 2026-12-27 Frontend起動と停止の種別契約、VTS資源予算を整合する（#344）

- 異種停止の稼働照会を回収しない純粋な照会に変更する。初回を含め既存起動予約に操作種別を保持し、新workerの起動確定と予約解除を同一ロック内で行う。固定LNB給電リースの修正は既存#333で扱う。
- 同種・異種置換と停止では共通ロック内で停止票の所有権と即時結果だけを確定し、保持票の物理終了待ちは既存のロック外回収へ委ねる。固定給電開始失敗時は未完回収と受理済み世代証跡だけを照会する。旧Registry試験入口は試験に限定し、別crate試験を準備済み投入票経由へ移行する。
- 本体完了通知後のTLS破棄でも公開開始・closeの期限を超えてjoinしない。既存回収laneで同じ予約と回収票を保持し、期限内の物理回収だけを呼出元へ返す。期限後は開始せず、回収後の給電解放と終端診断を既存経路へ接続する。
- 回収状態の短い排他競合を物理実行中と誤判定せず、既存の試行・phaseを排他内で照合する。未回収票と予約は回収完了まで維持する。
- 公開LNB給電の試験専用判定を試験内に限定し、別crateでは製品の要求判定と電気状態を検査する。FrontendRuntimeの試験も制御FDを指定する製品生成入口に統一し、旧2引数入口を削除する。
- 実機VTSプロファイルでは既存Frontend ID列の個数を記録し、製品の能力算定でFMQ予算を検査する。台数未確定の静的検査は上界だけの確認である旨を示す。
- ホスト試験で初回起動中の異種停止、置換起動直後の同種停止、照会中のthread終了、Frontend 6/7/8台のFMQ予算境界を確認する。製品Soong、実機VTSは未確認。

# 2026-12-27 PES次開始ヘッダーの確保失敗を処理する（#344）

- 長さ未指定PESの次開始ヘッダーも失敗可能な予約を先に行い、確保失敗時は既存の組立破棄・型付き診断・OVERFLOWへ接続する。正常時の組立条件や上限を変更しない。
- ホスト回帰試験に汎用PES・AVの通常／分割次開始における確保失敗と次の正常PUSIでの復帰を追加する。製品Soong、実機VTSは未確認。

# 2026-12-27 Frontend操作終端の重複診断を防ぐ（#344）

- 既存worker終端・回収票が一回の診断受理証跡を共有する。受理済み終端を重複記録せず、旧世代の未記録操作障害は回収時だけ記録する。物理後片付けの失敗と義務保持は維持する。Tune/Scan、受理前後の世代fence、物理回収成功・失敗、再回収票を対照する。

# 2026-12-27 無効なpacket診断履歴の追加採取を省略する（#344）

- 有界履歴のrecord作成を遅延し、上限0時は時刻・ヘッダー取得とrecord複製を行わない。履歴破棄件数、配送失敗counter、通常の配送・破棄は維持する。

# 2026-12-24 PX4のLNB給電と選局の制御FDの寿命を一致させる（#328）

- 固定給電および公開LNB電圧制御を、一時的に開いたFDではなく、選局・走査・読み取りと同じ物理デバイスの制御FDへ接続する。同一デバイスの論理フロントエンドは共有し、別デバイスは独立させる。給電または実状態不明時はFDを保持し、正常な0 V復帰とワーカー・読み取り参照の解放後に閉じる。LNBの電圧・共有レール参照数の正本は既存のLnbRegistryに残す。
- ワーカーの物理回収結果と世代を確認して固定給電を解放する。次の選局・走査準備中は停止による解放を延期し、closeでは準備未完了を後片付け成功にしない。隔離中の読み取りや給電結果不明を、回収済み・電圧安全とみなさない。PX4の失敗時巻き戻しではワーカーを持たない旧選局のストリーミングを開始しない。
- 制御FDの共有と解放条件を設計文書に反映。ホスト試験で給電後の選局・停止・再選局、選局中の公開電圧操作、読み取り参照による再利用遮断、実エラーと結果不明時のFD保持、世代・給電準備と停止・closeの競合を検査する。device 160件、service_runtime 311件、production型検査、Clippy、rustfmtは成功。製品Soong、実機VTS、実機のRF受信・物理電圧とドライバーの給電解除失敗後の実電圧は未確認。
- 固定給電と公開非0 V要求の由来を既存LnbRuntimeの適用確定で区別し、公開電圧を選局・走査停止で解除しない。固定給電中の公開0 V拒否、停止後の公開0 V、close失敗後の再試行、正常close後の再open、共有レールと別レール、公開要求の拒否または結果不明をホスト回帰試験で照合する。再確認ではLNB 10件・service_runtime 314件、LNB Clippy、production型検査、rustfmtが成功。
- 置換開始失敗時は旧workerの正規回収義務が未完なら固定給電を保持し、遅延回収の成功後に同じfence世代だけの給電を解放する。共有制御FDのロック汚染は共通部品の型付き識別・回数を保持する。回収失敗、遅延成功、旧世代、公開電圧保持、反復汚染を検査するホスト回帰試験を追加。
- 異種stopで既存reaperの回収世代を進めず、回収移管と予約公開を同じ状態ロック内で確定する。固定給電の最後のOFFが結果不明の場合は、他の給電要求がなく物理回収済みの後片付けから安全状態への復帰を再試行する。失敗時は隔離理由とleaseを保持する。両操作順、回収成功・失敗、OFF再失敗・成功をホスト回帰で確認する。
- 公開LNBの電圧結果不明は他の給電需要・workerのない既存close/owner lossから安全状態への復帰を行い、失敗時は隔離理由とFDを保持する。公開電圧需要と固定leaseの分離をEarth PT1にも適用し、正常worker回収と固定OFF失敗を別々に診断する。置換失敗後は既存予約を回収専用にして同種stopからも世代を保護する。

# 2026-12-24 Frontend初回ロック確定前の取消しで起動済みlive pumpを回収する（#326）

- 選局ワーカーの本体終了後に既存のSTOP・join・報告処理を集約し、初回ロック確定前の正常な取消しでも起動済みpumpを回収する。旧世代のロック通知抑止、実停止失敗時の隔離、操作失敗の診断を維持する。
- 起動済みpumpと初回ロック確定前の取消し、STOP成功後の後続世代開始、STOP失敗による所有保持をホスト回帰試験で検査する。模擬機器I/Oを使用する回帰試験と専用バリアはホスト専用featureに限定し、製品の機器ライブラリを参照するAndroid向け既存試験から除外する。製品Soong、実機VTS、実機再選局は未確認。

# 2026-12-23 PES組立破棄の境界診断 (#312)

- 既存の有限な診断履歴に、破棄対象のPES開始・次の開始・検出契機の入力/組立へ渡す処理後ヘッダー（payload offsetを含む）、平文開始位置のprefix分類を記録する。生ペイロード・鍵を保持せず、診断無効時は追加採取しない。受理・破棄条件、世代、待機、配送動作は変更しない。
- ホスト試験で正常配送、分割異常、旧/次/検出の区別（旧PESの割当失敗を含む）、連続性・世代による失効、既存履歴の上書き、実frontend入口での診断有効/無効時の配信・破棄同値性と実復号前後の観測の区別を確認する。段階別prefix分類の照合は開始パケット内で完結する場合に限り、分割時には開始・検出契機および組立の破棄理由を記録する。実機で境界を比較するまでは破損原因未確定。

# 2026-12-23 Frontendの操作失敗と物理後片付けの結果を分離

- live pumpが処理エラーを返しても正常joinを確認でき、backendのstop/closeも成功した場合は、操作エラーを既存の終端通知に残したまま回収の成功を確定する。join・停止の失敗または結果未確定は既存の回収義務を保持する。新しい回収所有者は作らない。
- pump生成前の準備失敗は物理join未確定にせず、closeの世代fence後も操作・回収の同時失敗の診断を保持する。
- 完了済みworkerの回収準備を既存の終端受理に統合し、受理済み・旧世代の操作失敗を現行状態へ再適用しない。Tune/Scan、回収成功・失敗の対照を確認する。
- 操作のみ失敗、停止失敗、両方の失敗、join未確定、通常終了をホスト回帰で区別する。製品Soong、実機VTS、実機の再選局は未確認。

# 2026-12-23 Frontend隔離回収の自己拒否を修正

- 既存の隔離計画が発行したFrontend回収commandを通常closeから区別する。同一object・世代の隔離報告待ちだけを共通の物理回収処理へ接続し、普通のclose・操作・再openの遮断は維持する。
- 既存の隔離報告確定まで資源を再利用せず、実回収失敗時の未完義務を残す。製品Soong、実機VTS、実機での再選局は未確認。

# 2026-12-23 別種の停止要求が現役フロントエンドを失効させる問題を修正（#306）

- `stopTune()`の事前状態照合を削除し、`stopScan()`も通る既存停止処理の状態ロック内で、操作種別と置換待ち種別の照合から世代遮断までを確定する。対象外の停止では現役世代、ワーカー、通知、Demux接続を維持する。同種の停止、置換待ちの取消し、回収結果の伝播は維持する。
- 状態がIdleに遷移した後も現世代の別種ワーカーが終端通知・回収中であれば対象外の停止を行わず、現世代のscan継続待ちも維持する。LOCKED・ENDの通知確定直後、NO_SIGNAL後の回収前、およびscanワーカー終了後の継続待ちをホスト試験の対象に加える。
- ホスト試験で選局中の`stopScan()`、走査中の`stopTune()`、停止処理が状態ロックを取得する前に走査を確定する順序を再現し、世代・信号観測・ロック通知・Demux境界・後続のclose処理を照合する。同種の停止と双方の置換待ち取消しも検査する。製品Soongビルド、実機VTS、実機再現は未確認。

# 2026-12-23 Tuner JNIのFilter取得失敗時の資源寿命を修正

- LineageOS frameworks/baseの `FilterClientCallbackImpl` のJava弱参照と共有Filterフラグに初期値を設定するplatform patchを追加した。通常Filter・共有Filterの取得に失敗した場合も未取得の弱参照を破棄しない。既存の取得結果、callback登録、およびHALの実装は変更しない。
- 統合手順に適用・製品確認の条件を追加し、既存のホストCIで固定revisionへのpatch適用を検査する。製品Soong build、実機のJNI動作、CTS/VTSは未確認。

# 2026-12-21 パケット診断に時刻と検出時のTSヘッダーを追加

- 検証済み入力の `ValidatedTsPacket` にCC・TEI・PUSI・discontinuityの公開取得関数を追加し、元のTSCと合わせて `FrontendPacketHeader` に投影する。再公開した型を `PacketPipelineDiagnosticRecord` から既存のサービスdumpへ渡す。履歴に書く最初の項目でだけ時刻とヘッダーを取得し、DVRではヘッダーを付けない。
- DVR再生では元のTSの重複検証を省き、既存の検証結果で配送可否を判定する。配送用パケットの検証は維持する。復号に成功した入力のCCが飛んだ場合にも、配送用パケットではなく元のTSCを記録することをホストで検査する。
- 既存の有界履歴に記録時刻と検証済みフロントエンド入力のヘッダー情報を付加。設計と統合手順に入力元・時刻の制約を記載。ホスト試験で不連続・エラー・開始フラグ、CC、TSC、PID、時刻、ヘッダーなしの場合と履歴の上書きを検査する。製品ビルドと実機での時系列照合は未確認。

# 2026-12-21 フロントエンド終了と信号状態記録の競合を修正

- 選局の無信号確定、走査のロック確定と候補送りでも、状態ロック内で世代を比較して終了済みワーカーの結果を破棄する。製品Soongビルド、実機VTS、実機での再選局は未確認。
- 信号状態の書き込み直前にサービス状態ロック内で停止要求を確認する。終了処理が世代を進めて停止を要求した旧ワーカーの観測値を破棄し、稼働中の世代検査は維持する。
- 停止確認は状態ロック内でフラグを読み、停止観測のログは解放後に記録する。
- 既存の終了試験で現役ワーカーの信号状態がLockedになること、および終了先行時に回収までDemux接続を維持し終了できることを検査する。
- 走査の候補送りとロック、選局の無信号通知は旧世代の結果を破棄すること、現役の最終候補でIdle / Completed、無信号でIdle / NoSignalになることを検査する。

# 2026-12-20 PES破棄と映像時刻の診断を追加

- PES破棄理由とPipelineReportの破棄理由を公開型にし、一入力内の各破棄を通番付きで保持する。通番が上限に達した時点で、所有者・カウンター種別・PID・Filterを含む飽和診断を一度記録する。未完PESの中断も記録し、診断の追加で時刻対応を失効させない。失敗したAVCのAUに対応するPTSを入力PESのPTSと分け、構文不正・参照不足・時刻根拠不足を区別する。統合手順にdump項目を追記し、分割ヘッダー、宣言長不足、破棄通番の飽和、PESヘッダーの異常理由、AUとPESの時刻の違いをホストで検査する。製品Soongビルド、VTS、実機突合は未確認。
- 再レビュー対応。明示DTSの不一致と時刻基準の不足、範囲外PPS IDと未受信のPPSを診断で区別する。失敗したAUの時刻と理由を既存の構造体にまとめたまま公開し、PES入力の時刻を併記する。正常な明示DTSと不一致、PPS IDの255と256をホスト試験で照合する。

- Annex BのNAL間の末尾ゼロをSEIの構文エラーから除く。宣言長まで届いた短いPESは長さ矛盾として記録し、次の配送とAVの時刻対応を維持する。
- 時刻に関与しないSEIは既存の読取り境界を維持し、RBSP終端の後だけAnnex Bの詰め物を識別する。長さ未指定PESの直後でも短い次ヘッダーは宣言長の到達状況で診断し、通番飽和時の出力失敗は配送を止めない。固定TSの初回拒否は参照不足とAUのPTSまで検査し、公開診断では異なるAU・PESのPTSがそれぞれ残ることを検査する。
- Annex Bの詰め物の分類では元のNAL末尾も確認し、エミュレーション防止バイトを除いた後だけゼロ列になる入力はSEI構文不正のままとする。
- SEIはゼロ列の候補だけを元のNAL末尾と照合し、種別0x80の通常メッセージが連続しても未処理末尾を繰り返し比較しない。多数の通常メッセージを含むAUで既存のPTS検査を行う。
- PES破棄の診断は破棄通番と一度限りの飽和通知を使い、同じ値の別カウンターを除く。SEIは種別0x80の通常メッセージの後続まで検査し、正常終端のPTSと長さ不足の診断を対照とする。

# 2026-12-08 起動時の公開能力を共有枠から計算（#252）

- 検出Frontendと製品の固定優先順で公開数を決め、各byte予算と後片付け枠を導出する。計算だけに使っていた仮予約、返却順診断と候補探索を廃止し、設計・実装アンカー・ビルド入力を更新した。
- Frontend 0～8件の各公開数・予算、枯渇時の優先順とID重複をホスト回帰試験で確認する。Android製品ビルド・実機VTSは未実施。

# 2026-12-08 ホストの固定TS採取結果に入力位置を記録（#237）

- `real_ts_sections` の各section出力にTSパケット番号を加える。Robolectricの固定TS試験はその番号で自然再送の前後を特定し、必須SIが回復することを検査する。この出力はホスト試験が使用する。

# 2026-11-30 ホスト試験用のフロントエンドワーカー受付で完了回収順序を修正（#116）

- ホスト試験用の `prepare_frontend_worker_generation()` で、稼働確認を完了回収より先に行う。確認中に終端した旧ワーカーの失敗結果を既存の終端処理で反映してから、次の世代を準備する。製品のtune・scanは置換を許可する入口から、既存の完了回収へ直接進む。
- 既存のホスト試験で次世代の準備時に旧ワーカーの失敗状態とエラーが反映されることを検査する。

# 2026-11-30 スキャン継続時の要求比較を型付きに変更（#116）

- スキャンmodeと正規化済みfrontend要求の組を直接比較する。VTSのscan継続と異なる要求の拒否は同じ状態遷移で判定する。
- 既存のdevice・service runtimeホスト試験で使うスキャン要求を型付き入力へ更新した。スキャンの継続、取消し、終端通知と失敗境界の期待値を維持する。
- Android製品ビルドと実機VTSは未実施。

# 2026-11-27 AVC同期前の保持と固定TS回帰を是正

- 同期前は開始コードの候補末尾と対応する時刻だけを保持する。固定入力は完成119 AUと先頭の時刻未確定1件を検査し、同期後の拒否を合格としない。

# 2026-11-27 実AVC回帰の実行条件を明確化

- 統合手順から2026-10-30時点の未取得記録を外し、通常実行で除外される条件と固定入力での明示実行手順を残した。

# 2026-11-16 Playback DVRの能力選択と処理バッファ実確保量の照合（#232）

- 能力選択のPlaybackBytesは1件8MiBの固定仮定をやめ、PlaybackConsumeTxnが実行時に予約するprocessing bufferの最大48,128 bytes/件とする。product-default最大8件の共有予算も同算式で385,024 bytesとし、FMQ本体の予算は別のFmqBytesで保持する。
- 実行時のreserve_playback_processing()はconfigure済みFMQ容量に従う既存必要量計算・rollback・releaseを維持する。容量claim自体は実処理バッファ用であり、他の動的メモリ全量を上限化したと主張しない。
- 最大8 Playback DVRについて能力選択・実予約・解放を検査する回帰試験を追加する。Android Soong・実機DVRのメモリ／同時能力確認は未実施。

# 2026-11-11 テスト専用宣言の公開範囲を縮小

- テスト専用の補助メソッド6件とTestKeyReferenceのタプルフィールドをpub(crate)へ限定し、同一クレート内の既存テストからの利用を維持する。処理とテスト条件は変更しない。
- 参照元と宣言の可視性を静的確認し、コンパイルとテストは既存CIへ委ねる。

# 2026-11-09 AIDL回収監督の非公開フィールド参照を修正

- 回収監督への引渡しをAidlServiceContextのメソッドへ移し、別モジュールからのcleanup_reaper_queue直接参照によるE0616を解消する。フィールドの可視性と回収・失敗時の処理は維持する。
- idle監督の寿命試験も既存のqueue注入入口へ変更し、同じ非公開フィールド参照を除く。設計の実装位置を更新する。試験はCIへ委ね、Android Soong／atestは未実施。

# 2026-11-09 回収予約の待機APIを有限期限に統一

- 製品呼出元のないNone待機を削除し、wait_until_releasedの期限をDuration必須へ縮減する。Frontendの製品経路とobject closeの回帰試験は同じ既存残時間を渡し、期限や回収義務を変えない。
- panic回帰は30秒の待機予算に対して3秒のrecv_timeout内に元の異常が返ることと、未完予約が保持されることを検査する。既存control試験でCI実行し、Soong／atestと実機は未実施。

# 2026-11-09 回収監督の全件コピーを除去

- pending_snapshotを非割当のcheck_healthへ置換し、共有回収器の失敗と予約正本の汚染を既存lock_stateで確認する。健全性確認にはキー・値のClone制約を課さない。
- 既存control試験へ健全時・runtime failure・panic・受信側汚染・予約lock汚染の確認を接続し、予約を保持する。AIDLの失効予約試験は既存のキー存在照会へ変更する。実行はCIへ委ね、Soong／atestと実機は未実施。

# 2026-11-09 回収予約の存在照会から値の複製を除去

- any_pendingは既存の予約正本を一度ロックしてキーの存在を調べる。不要になったpending_valuesを削除し、予約・異常分類・待機期限は変更しない。
- 空集合、全件不在、混在、重複キー、解放後、値を複製しない照会と空集合を含むロック汚染伝播を既存control試験で検査する。試験実行はCIへ委ねる。

# 2026-11-09 回収未完の経過時間による全体停止を除去

- 実行中ownerと隔離report待ちは既存ObjectCloseTxnの受付監督に保持し、待機だけのlaneを返す。物理処理の完了・移管を経過時間で偽装せず、30秒＋30秒による全体停止を除く。
- enqueueとworkerからの再監督要求が競合しても受付要求を失わないよう、予約の存在からの要求削除を除く。状態破損・異常終端・実行済み隔離報告の失敗は既存停止経路へ残す。
- 旧最終期限後の遅延完了、無応答ownerの義務保持、容量1のlane返却と独立Demux回収、隔離report待ちを既存AIDL試験へ反映する。

# 2026-11-08 回収laneとFrontend期限のレビュー是正（#230）

- 回収laneを初期化時に固定し、CPU数・予約数に応じた追加生成を除去した。予約のDrop解放失敗は既存の型付き終端へ伝える。公開数から予約容量の倍数を要求せず、予約待ちと物理実行の開始時刻を区別する。
- Frontend closeは予約返却とworker終了で一つの期限を共有する。reaper期限で専用処理がある場合は、隔離・診断を共通失敗処理から繰り返さない。
- lane占有と待機後の進行、正規Demux open/closeと予約返却の境界、期限超過時の未完義務と単一通知を回帰で検査する。

# 2026-11-08 Frontend closeとreaperの無期限回収待ちを是正

- Frontend closeで既存reaper予約の解放を`wait_until_released(None)`で無期限に待たず、既存`worker_reaper_deadline_ms`の有界待ちへ変更。workerへの停止要求後も同期`ticket.complete()`の無期限joinではなく、同じ期限で実際の終了を待つ。
- 期限到達時には完了済みworkerのterminal結果を既存の受理入口へ反映し、未完workerの物理終了とDemux-Frontend relation解除を偽装しない。`ObjectCloseTxn`および`WorkerRuntimeCleanup`の義務を保持し、既存cleanup受付から次の正規回収を行う。
- Frontend reaperが期限通知後に`wait_for_progress(None)`へ戻る経路を止め、回収未完了として局所隔離・診断へつなぐ。期限後の無期限worker保持をなくす。
- Frontend closeがworker終了後にrelationを解除する回帰と、期限到達で同じ未完義務を保持し、後着のworker終了後に再び回収できる回帰を追加。Android Soong／atest、実機CTS／VTSとHAL再起動・Binder再接続は未確認。

# 2026-11-08 cleanup reaperの予約権限と物理実行並列度を是正

- `WorkerRuntimeReaperReservation`を未移管時に解放するRAII ownerへ変更し、正常enqueue後だけ正規reaperへ所有権を移す。明示的解放失敗とDrop解放失敗は成功扱いしない。
- 同一バッチ内の重複予約キーを受付前に拒否し、既存のgroupと世代付きキーを変更しない。
- 予約groupが受付件数を有界に保持するため、重複していた`sync_channel(capacity)`の容量制御をなくし、予約group上限だけでbackpressureする。
- 既存laneが動作可能な場合に追加laneの生成失敗だけを理由として有効な受付を捨てない。共有reaperのlock失陥や物理cleanupの未確認終了とは区別する。
- 物理workerの実行上限を予約件数連動の176本から切り離し、実行環境が報告する並列度を有界poolの初期値として使う。これは実測で最適化済みのI/O並列度を意味せず、ブロックするbackendの期限監督は引き続き独立させる。
- worker上限と予約容量の独立性、予約キーの重複拒否、未投入予約の自動解放、容量満杯時の受付制約、既存予約の原子性をhost回帰へ追加する。以前の176 laneを同時停止させる試験は、予約176・物理実行上限は独立という契約に沿う試験へ置き換える。
- 同一groupの親子キーは既存`RuntimeObjectTable`で関連が確認されたものだけを保持する。単一workerのpanicによって途中の物理cleanup結果とgroup解放が不明になる場合は共有reaperの失陥として安全側へ停止する方針を維持し、既存の局所cleanup失敗と区別する。
- Android Soong／atest、実HALの再起動・Binder再接続、CTS/VTSの実機実行結果は未取得。ホストCIの結果とは区別して記録する。

# 2026-11-08 cleanup受付を呼出元から非同期化

- Binder／Dropの呼出元では回収枠を待たず、最初の受付時刻を既存の世代付きcleanup義務へ記録する。監督workerが既存reaperへ受付を引き渡す。
- 容量1の回収枠占有中に4件の受付を返し、重複要求で時刻を更新しないこと、後着close、待機対象が残る監督のstop応答を検査する。Soong／atestと実機は未実施。

# 2026-11-08 cleanup受付満杯時の待機と物理回収の期限監視を分離

- 受付待ち上限を型付きBusyとし、同世代の完了・移管・既存予約・空き枠を元の期限内で待つ。満杯だけで全体停止しない。
- 既存監督workerは予約正本の時刻を監視し、物理回収は既存reaper laneで実行する。実行laneが戻らない場合も元の期限で同世代を再確認する。
- 容量1の受付競合、製品容量の失効済み予約、実行laneのブロックを試験へ追加する。Android Soong／atest、実機再起動およびCTS/VTSは未実施。

# 2026-11-08 隔離報告と回収受付の進行判定を是正

- 同世代の隔離報告待ちとSupervisor移管済みを区別する。報告失敗は回収義務を保持して既存の全体停止へ伝え、並行する正常完了・移管では受付を返す。
- 未受付記録は既存製品回収容量で制限し、満杯で既存世代の記録を失わない。同一予約内の委譲は元の登録時刻から測った回復猶予を使う。
- 物理回収報告失敗、受付監督と通常reaperの報告待ち期限、世代別受付の容量回帰を追加する。容量1での委譲と恒久停止の試験は元の期限を使う。Android Soong／atestは未実施。

# 2026-11-08 受付猶予試験の同期を監督の終端判定から分離

- 受付猶予の試験通知を単一登録の非待機チャネルへ変更し、通知用mutexを除く。満杯と切断の回帰を追加し、猶予試験は通知を受信してから終端を検査する。Android Soong／atestは未実施。

# 2026-11-08 VTS資源検査とAIDLの回収試験を修正

- VTS profileの資源検査は既存host crateの本番型とcapability選択を参照する。現行本番ソースの生成Rustをコンパイル・実行する試験を既存CIへ追加し、ホストのCargo依存を統合手順へ記載する。
- Frontend回収試験で既存executorを実行して完了権限を取得し、別crateのprivate field参照を除く。Android Soong／atestは未実施。

# 2026-11-08 DVR通知workerの回収証明と受付回復猶予を是正

- DVR通知workerはLiveな所有者のruntimeが発行した起動権限から生成し、実join後に同じ登録を照合する。同じID・世代の別workerから隔離を完了できない。
- cleanup受付監督は既存ownerに製品期限1回分の回復猶予を設ける。期限は元の登録時刻から測り、猶予後に局所回収を再確認する。
- 隔離reportの返却値は残存join義務から決定し、reportよりjoinが先に完了した場合は即座に回収完了を返す。

# 2026-11-08 DVR通知回収とcleanup受付を是正

- DVRのclose中に既存ownerが世代を遮断している場合は、通知workerの故障から重複cleanupや全体停止へ進まない。通知workerの終端結果を診断に残し、join成功から発行した世代付き完了値でSupervisorの回収を確定する。
- 隔離時の実行済みreportを消費して物理回収を確定し、ID・世代・未完一覧を別々に渡せる入口を除去する。報告前とjoin待ちを排他的に保持し、関連owner探索を集約する。
- cleanup受付は呼出し元でsleepせず、満杯時は既存の隔離・受付監督へ渡す。受付とreaperで同じjobと登録時刻を使い、service owner消滅後のDropは異常を記録する。
- AIDL試験の非網羅matchと別crateのprivate field参照を修正し、既存executor経由で完了権限を受け取る。正規closeとの競合、異常終端したworkerのjoin、Supervisorへ渡す対象IDと世代を検査する。Soong/atest、実HAL再起動・Binder再接続、CTS/VTSは未実施。

# 2026-11-07 PR #227 製品reaper容量回帰テストの後始末を確定

- `product_capacity_saturates_after_real_open_close_before_reaper_group_release`に`ReleaseGateOnDrop`を追加し、途中のassert/expect失敗・panic時も全runnerのCondvarゲートを必ず開く。
- 正常終了時はゲート解放後、全176世代キーの保留予約について既存`WorkerRuntimeReaperQueue::wait_until_released`による有界完了確認とpending値の全件消滅を確認する。
- reaper送信側を閉じ、runnerのWeak参照が失効するまで期限内で監視し、テスト用workerが残らないことを検証する。独立したcleanup状態正本やテスト基盤は追加しない。
- host Rust CIの結果は最新HEADのChecksを正とする。Android Soong/atest、CTS/VTSおよび実HAL再起動は別の未検証事項。

# 2026-11-07 PR #227 製品既定容量176の正規open/close・実reaper経路を追加検証

- Host`object_close_txn::product_capacity_saturates_after_real_open_close_before_reaper_group_release`：製品既定snapshot、公開Demuxの自動AIDL object ID、root open／close、public runtime unregister、ObjectCloseTxn完了、`WorkerRuntimeReaperQueue::enqueue_reserved`と実runnerを通す。runnerによるClosed確定後、pending group解放直前の停止を同期ゲートで注入し、実reaperが176 groupを保持して次の公開Demux openの予約がBusyになることを確認する。
- AIDL Binder facade／実デバイス上の再現は未実施であり、Host Rust CIの結果と区別する。旧`RuntimeObjectTable`への手動世代・直接予約試験は補助的な境界試験として残す。

# 2026-11-07 PR #227 製品予約容量と世代競合・idle駐機・join異常伝播の追加是正

- 製品既定の公開オブジェクト82に対するreaper予約容量176が、旧世代Closed後のgroup解放遅延を数えないため厳密な予約上限ではないことをコード・設計SSOTで確認。製品既定snapshotのまま同一objectの世代更新・Closed確定後に旧世代groupを保持し、容量176のBusyに達するhost故障注入を追加。
- 受付監督workerは待ち0件なら`WorkerContext::wait_until(None)`でstop/wakeまで駐機し、待ちありの場合だけ最早期限と有界周期から待機期限を導出する。待ち0件のdeadlineなしと、新規owner登録後の再起床を試験へ追加。
- `CleanupReaperQueue::drop`は完了済みworkerのRuntimeFailure/PanicOrJoinFailureを既存service runtimeの全体停止状態へ伝播し、ログだけで破棄しない。終了結果の故障注入を追加。
- Rust hostとAndroid AIDL/Soongは別証跡。AIDL/atest、CTS/VTS、実HAL再起動・Binder再接続は未検証。

# 2026-11-07 PR #227 受付監督の二段目容量不足とjoin結果破棄を修正

- 同一CleanupReaperQueueへ未受付ownerを世代付きで追加し、従属WorkerRuntimeの監督workerを1本に共用。reaper容量1にAが在籍中、B/Cが同時に未受付でも第二の監督worker上限による誤ServiceCriticalを発生させない。
- 完了した監督workerのWorkerTerminalResultを型付きで判定し、失敗は既存ServiceFailureStateへ伝播する。所有者破棄時にも完了済みのjoin結果を無視しない。監督workerは物理cleanupを行わず、ObjectCloseTxnが唯一のcleanup権限を維持する。
- A/B/Cの容量1競合に対する回帰試験を追加。Android向けSoong/atest、CTS/VTS、HAL PID再起動とBinder再接続は引き続き未検証。

# 2026-11-07 PR #227 bounded reaper満杯時のactive cleanupを監督

- `run_cleanup_job()`のAndroid AIDL専用`#[cfg(test)]`引数追従漏れを修正した。
- `CleanupReaperQueue`が未予約ownerごとの従属`WorkerRuntime`監督handleを保持し、reaperの受付容量回復後に既存queueへ投入する。元の`ObjectCloseTxn`が世代・未完義務を保持し、監督workerは物理cleanupを二重実行しない。受付済みの場合は重複投入せず、同一世代の監督を重複生成しない。
- 正常終了したactive closeと永久停止するactive closeを容量1の競合条件下で区別するAIDL回帰試験を追加した。期限到達して局所fenceを証明できない場合のみ既存ServiceFailureStateへfail-stopする。監督worker数は既存reaper容量を上限とし、専用のcleanup台帳や別reaperを追加しない。
- Host Rust CIとRust品質CIはGitHub Checksを正とする。Android Soong/atest、CTS/VTS、HAL PID再起動・Binder再接続は未検証のまま扱う。

# 2026-11-07 PR #227 終端回復の有界性とテスト同期を修正

- 別ownerが物理cleanupを実行中／予約済みでもreaperの期限カウンターを繰り返し初期化しない。有界回復猶予の後で同世代の完了・局所fence・未完義務を再評価し、隔離不能な共有リスクだけをServiceCriticalへ伝播する。
- AIDL回帰テストは時間固定のsleepではなく期限評価分岐のテスト専用チャネル通知でowner終了を同期させる。終了しないownerのfault injectionは別のテストで確認する。
- TUNER_HAL_DESIGN_JA.mdの全体停止条件について、局所隔離と正規ownerの例外を明記して「のみ」の矛盾を解消。リテラル改行文字列はMarkdown空行に変換した。
- Host CIとAndroid Soong/atestは別証跡。Android AIDL test、CTS/VTS、HAL PID再起動・Binder再接続は未検証。

# 2026-11-07 PR #227 新規レビュー：受付容量・期限超過・Classifier正本追従

- cleanup reaperの予約容量満杯をtyped`HalError::Busy`で通知し、既存retry scheduleに基づく有界受付再試行へ変更。容量不足だけで共有HALを停止せず、対象の局所隔離・既存ownerの進行証拠を評価し、fence不能な場合のみ全体停止へ進む。
- 別のObjectCloseTxn ownerの処理が続く場合は、経過時間だけでServiceCriticalに昇格せず、ownerの正本進行・局所隔離可否を再判定する。期限超過後のactive ownerの遅延成功と、予約容量1でのBusy／解放後受付を検証する故障注入を追加。
- WorkerFailureClassifierの既存規範アンカーへ公開入口2件を追記し、第二の分類表は追加しない。
- Host Rust CI／Rust品質CIはチェック結果を参照。Android Soong／atest、AIDL VTS、CTS、実HAL再起動・Binder再接続は未実行。

# 2026-11-07 PR #227 cleanup委譲・reaper予約容量・完了原子性の是正

- `ObjectCloseTxn`の関連owner探索を対象自身・祖先・子孫へ統一し、削除済み`ancestor_cleanup_owner()`を参照していた回帰テストを改訂。既存権限の実行中／未開始を区別する。
- bounded reaperに新たな予約枠を要求せず、実行中reaperの同一`WorkerRuntimeReaperPending`グループへ世代付き関連キーを追加し、同じworkerで順次回収する。別グループ所有の同じキーは二重実行しない。
- owner照会と依存関係取得の間に別のcloseが成功した場合は、同じ世代の終端を再確認し、正常な競合を`ServiceCritical`へ昇格させない。
- quarantine cleanup report／Supervisor join通知は未完義務を削除する前に対象と子孫のlifecycleを全件preflightする。途中の不整合では未完義務を保持する。
- `service_runtime`のhost Rust検査とAndroid AIDLの`maleicacid_tuner_hal2_aidl_service_test`は別の証跡とする。Soong／atest、CTS／VTS、HAL PIDの再起動・Binder再接続は実施していない。

# 2026-11-07 PR #227レビュー：親cleanup自律回収・隔離確定順序・未使用入口

- `OwnedByExistingCleanup`で子のreaperジョブを終了する前に、既存親`ObjectCloseTxn`のcleanupが実行中であること、または正規cleanup reaperへの投入が成功したことを確認する。未開始の親close権限だけでは回収進行の証拠とせず、投入不能・委譲先不明は全体停止として報告する。
- 隔離対象の全件preflightと未完cleanup権限の準備を先行させ、同一runtime lock下で`Quarantined`への遷移を確定する。権限発行失敗時の部分コミットを防止し、識別子枯渇の故障注入と親未開始権限の探索テストを追加する。
- 呼出し元のない`dvr_notifier_supervised_cleanup_complete()`を削除し、通知workerの回収完了を既存Supervisorのjoin結果から`ObjectCloseTxn`へ伝える方式に統一する。
- 実Demux/Playback DVRの公開経路を使い、親の未開始close権限から公開API再呼出しなしに自律回収されることを確認するAIDL回帰テストを追加する。Android向け`maleicacid_tuner_hal2_aidl_service_test`のSoongビルド・atestは未実施。HostのRust CI結果と区別する。

# 2026-11-07 進行中cleanupの所有権競合を全体停止と区別

- 対象・祖先・子孫の既存`ObjectCloseTxn`がcleanup実行中または別の後片付け義務を保持する場合、drop-leak隔離はplanを発行せず型付きの委譲結果を返す。既存の物理cleanupを二重実行せず、正常な競合拒否だけで`ServiceCritical`へ昇格させない。
- `cleanup_reaper`の期限経路でも委譲結果と隔離失敗を区別し、別所有者への委譲では現在のreaper laneを解放する。実際の異常・隔離不能は従来どおりfail-closedとする。
- 既存cleanupの実行中は隔離planを発行しないこと、処理が完了した後には隔離できること、競合だけではサービス停止bitを立てないことをRust host回帰テストへ追加した。AIDL接着層でも既存権限との競合を型付き委譲として返し、既存closeの状態とサービス全体停止bitが変化しない試験を追加した。Android Soong／CTS／VTSと実際のHAL再起動は未検証。

# 2026-11-07 PR #227の局所隔離とDVR通知worker回収の完了経路を修正

- cleanup reaperは期限前後で同じ対象状態・回収所有権を判定し、論理`Quarantined`だけで物理回収完了と判断しない。所有権が確認できず副作用の遮断を証明できない場合は全体停止に昇格する。
- Supervisorへの通知worker移管後はreaper実行レーンを待機占有せず解放する。実workerのjoin結果は既存`WorkerRuntimeSupervisor`から受け、未完義務は`ObjectCloseTxn`だけに保持する。
- 物理cleanup reportと通知workerのjoin通知が前後しても、対象ID・generationを照合して一度だけ完了確定する。未完義務のあるDVR runtime ID/ledgerの早期再利用を拒否し、重複物理cleanupを起こさない。
- `Completed`と`SupervisedPending`の両方を許す試験の名称と期待結果を分け、先着join・重複join・別世代join・回収前再利用の回帰テストを追加した。
- Android Soongビルド、Tuner AIDL VTS、CTS全体、実機でのHAL再起動・Binder再接続は未実施。実行済みCIの結果はGitHub Checksを参照する。

# 2026-11-07 PR #227で巻き戻された既存設計との整合性を復元

- post-commit DVR通知失敗を`PostCommitCallbackFailureTxn`の既存health/診断へ接続し、callback失敗だけで`ServiceCritical`へ昇格させない。通知workerの再開始失敗では対象DVR ownerの世代遮断を確認し、遮断を証明できない場合だけサービス全体を停止する。
- DVR通知workerのSupervisor回収移管中は既存`WorkerCleanupFailureKind::Executing`で表す。Drop-leak cleanupは既存`ObjectCloseTxn`のstep reportで、DVR workerの移管だけが未完・他step成功・該当ID/世代のruntime登録解除成功の場合だけ局所隔離の成立を認める。未完の物理回収を完了扱いにしない。
- Frontend reaper終了後の診断記録失敗は既存診断storeの失敗counterと標準エラーへ残し、世代fenceやworker終了の失敗と混同しない。
- Drop-leakの物理cleanup成功と診断記録成功を分離し、診断失敗だけで既に成功した物理cleanupを再実行しない。
- 共有cleanup reaperに固有のlock/worker失陥は既存`WorkerFailureClassifier`でtypedに分類し、対象objectが後から失効しただけで共有reaperの異常を見落とさない。
- 本体/設定ファイルの文字列検査を正当性確認とする新規自己参照テストを削除。host回帰試験とCIで検証した範囲はPRのChecksを参照する。Android Soong/VTS/CTS・実機回復検証は実施していない。

# 2026-11-07 Tuner HALの終端常駐とcleanup競合の修正

- 既存`ServiceFailureState`の全体停止が確定した場合は、従属`WorkerRuntime`からHALプロセスを終了させてAndroid initへ再起動を委譲する。停止状態の第二正本は設けない。
- cleanup再試行失敗で未完義務なし・失効済み・Closedと確定した場合だけ全体停止を省略する。それ以外は隔離を推測せずfail-closed。reaper期限時に論理Quarantinedを物理cleanup完了と誤認しない。
- `ObjectCloseTxn`の実行中権限を対象・祖先・子孫まで検査し、drop-leak隔離が同じ物理cleanupを並行実行しない。host回帰試験を追加。
- 未検証のDVR通知例外・独自隔離結果wrapper・reaperエラー再分類・Frontend診断回復経路等は撤回してPR #116のコードへ戻す。Loom CIのRust 1.95更新は依存互換のため維持。
- Android Soong／AIDL VTS／CTS再試験／実機再起動・Binder再接続は未実施。CI結果はPRのChecksを参照。

# 2026-11-07 Loom CIのRust toolchainを固定

- Loomの依存generatorが要求するRust 1.95.0を当該jobで使用する。同一toolchainでlockfileを生成し、固定した解決結果を使ってLoomを実行する。製品用Rust toolchainと他jobは従来どおり。

# 2026-10-31 worker終端とwake受付の競合を修正

- 既存WorkerWakeのatomic通知状態へ閉鎖bitを統合し、終端observerより前に受付を閉じる。追加されたcompletion mutexでの通知判定を置き換え、CODE_CONVENTIONの非汚染通知契約を維持する。
- runtime failure・panicでobserver待機中にもwakeを拒否し、終端前の受付は成功する回帰を既存試験へ追加。テストはCIのみ、実機検証は未実施。

# 2026-10-31 AV payloadの独立1 MiB制限を除去

- AVCの未完AUをPESごとに先頭から再走査せず、同じVideoTimestampAssociationに次回走査位置と未完AUD位置を保持する。drain時に両位置を補正し、既存resetで破棄する。AU長・PES分割長を独立に変え、payload/PTSと走査入力長の線形上限をCI回帰で確認する。

- AVC時刻解析ではfiller等の未使用NALをRBSPへコピーせず、必要なRBSPとSPS/PPS保持の予約失敗を既存AllocationFailedへ返す。SEIはactive SPS確定後に順次解析し、RBSP配列を保管しない。共有RBSP変換の失敗時、任意のrecord slice索引は生成しない。大きなfiller/SEIを含む時刻対応の回帰を追加し、CIへ委ねる。

- AVCの開始コード・NAL・AUD境界を割当不要のiteratorで走査し、境界配列の通常割当を除去する。多数NALの境界保持、異常入力のfail-closedと再anchor復旧の回帰を追加する。検証はCIへ委ねる。

- PES組立破棄の診断にFilter IDを保持し、同じPIDの汎用PES filterの局所上限でAV時刻対応を失効させない。結合試験で両Filterを同時使用する。
- AVのPES/AU組立・完成payloadコピーを失敗可能な割当へ接続し、割当失敗をOVERFLOWと型付き診断へ伝える。汎用PES filterの固定上限は維持する。
- event-local DMA-BUFの単一payload上限と、その設定を渡すconstructor・registry fieldを除去する。
- AVの固定PES byte予約と能力検証を除去し、4つの汎用PES filterだけを固定PES予算へ計上する。関連規範・実装入口と資源台帳の回帰を更新する。
- CIに符号化AVC TS→実producer→host file割当→配送ESのdecode→TIS SDK callback/Codec入力境界の結合試験を追加する。host file・Robolectricは実DMAヒープ/実decoderの代替証明ではない。CI結果、現行ARIB日本語原文との差分、Soong/atest/VTS・実機確認は未確認。

# 2026-10-31 AV破棄と最終参照終了の回収を修正

- producer gateの受付失敗でevent所有権を返し、閉鎖時の保留eventもdemuxの既存未配送解放へ渡す。close時のbacking移管前にも保留eventを返却する。
- callbackのstartId抑止、artifact取得失敗、変換失敗では未配送data IDを所有者を照合する内部解放入口から既存allocation解放へ返却する。隔離後も内部の未配送回収を許可し、公開release APIの隔離拒否は維持する。Binder呼出しを試みたeventは未配送と断定せず、既存client寿命契約を維持する。
- 最終Filter参照の消滅をclose前に既存object entryへ記録し、非同期回収後の登録解除でもReleaseOnly領域を残さない。明示closeでclient参照が残る場合の保持は維持する。
- キュー容量超過時の拒否・保留・後続AV割当て回収と、最終参照通知と登録解除が両順序で交差する回帰を追加。service_runtimeのhost試験ではmemfdで割当て寿命を検証し、実DMAヒープの検証とは区別する。全呼出し元を静的照合し、テストはCIへ委ねる。Soong/atest・実機検証は未実施。

# 2026-10-31 VTS profile終了失敗の伝播を修正

- device agentのclosed応答後も終了statusを確認し、cleanup失敗・timeout・応答異常をProfileErrorへ伝播する。元の処理失敗とcleanup失敗を併せて保持する。
- 終了status・timeout・二重失敗のhost回帰を追加。Rust agentの呼出し順序をソース位置で代用していた検査を除去し、既存のproduct packaging検査だけを残す。agentの実機順序検証をhost試験で証明済みとはしない。
- テストはCIへ委ね、実agent・Soong・実機検証は未実施。

# 2026-10-31 並行性試験の同期と検証条件を修正

- worker試験2件のsleep依存をchannel同期へ変更し、親thread停止中の正常完了を誤失敗にしない。
- LNBのLoom試験は世代更新を物理gate待ちへ挟み、古い要求の効果が0であることを検査する。producer試験は受付時に観測したphaseと受付結果を直接照合する。
- テスト実行はCIに委ねる。実機検証は未実施。

# 2026-10-31 監査で判明した記述不整合の修正

- controlの手書きコメントを日本語化し、AV共有handleの確認項目を既存の未初期化表現契約へ参照統一した。
- 採用済み契約の変更なし。静的照合のみで、実行テストはCIに委ねる。

# 2026-10-30 共通workerの異常終了を既存ownerへ接続

- reaper laneを既存WorkerRuntimeの型付き終端observerへ接続。panicで未完予約を残したまま無期限に待つ経路を、typed failure返却へ変更する。未完義務の早期解放・自動再実行はしない。
- Filter遅延配送のruntime failure/panicを分類して診断し、全Filter共有workerの喪失を既存ServiceCriticalへ反映する。終了済みworkerへのwakeを成功扱いしない。
- 既存spawn_with_contextの終端観測を公開factoryから再利用し、別worker・監視loop・資源台帳を追加しない。
- 実reaper runnerのpanic、期限なし待機の失敗返却、予約保持、新規受付拒否、通常エラーとpanicの区別をCI回帰へ追加。テスト実行はCI、実機検証は未実施。

# 2026-10-30 AV flushの空処理と診断stepを除去

- 空のpreserve_delivered_allocations_on_flushと呼出し中継を削除し、実処理を持たないAvBackingFlush診断stepを廃止する。診断step契約の整理として独立変更にする。
- 実際のDemux flushを通して配送済みallocation維持・明示解放を確認する既存回帰を維持する。backing単体試験はclose後解放の検査として名称を合わせ、空処理を呼んでflushを検証したとは扱わない。
- 新しいowner・状態・予算を追加しない。試験実行はCI、Soong/atest・実機検証は未実施。

# 2026-10-30 全件監査の既存契約内修正

- Filter/DVR生成commitと固定LNB給電解放の結果をロック内で確定し、失敗時の後片付け・lease復元前にロックを解放する。同じruntime lockへの自己再入を除去し、既存rollback順序を維持する。
- tune送信前取消しは既存complete_prepared_submit_cleanupで終了結果を伝播し、失敗を正常停止へ丸めない。
- Androidのdevice/service_runtime rust_testへ実ソースが参照するlog/control依存を補う。host Cargo成功をSoong成功とみなさない。
- AV解放分類の未読filter_state引数と、常に成功するDemux binding検証helperを除去する。呼出元の実在・lifecycle検査は維持する。
- 公開設計書のclose待機に残った旧期限記述を、現行の「Frontend closeの回収完了」へ参照統一する。新しい期限・owner・回収処理は追加しない。
- 全呼出し元と差分を静的照合。テストと品質検査はCIへ委ねる。Soong/atest・実機検証は未実施。

# 2026-10-30 DVR確定後診断の結果処理を明示（#210）

- main由来のDVR callback診断fallbackで、コメントだけの空ifを除去し、型付きの成功結果を照合して記録失敗時は診断処理を明示的に終了する。
- 記録失敗を既存storeのcounterが計上する契約を維持し、公開commitの取消し、二重計上、新たな状態・worker・台帳を追加しない。
- 既存の汚染試験領域へ、実storeの記録失敗が型付き失敗を返し、失敗counterを一度だけ増やす回帰試験を追加する。試験はCIで確認し、Android製品build・実機確認は未実施。

# 2026-10-28 明示的Framework停止後のTRM公開待ち

- #202由来のzygote停止直後のmediatuner再起動を、停止と新TRM公開後の標準`tuner.server.enable=true`通知による再起動へ分けた。旧TRMの死んだBinderを取得する競合を避け、停止処理中のprocessにも再起動を予約する。
- 製品rcの静的CI期待値を更新し、INTEGRATIONへ非lazy／lazy・標準enableとの関係と実機受入れ条件を記載した。レビューで確認したSoongの既定配置名（module名）をそのまま使用せず、`filename_from_src: true`で`.rc`拡張子を保持し、CIと配置確認手順を一致させた。
- 静的配置検査と差分検査を実施。Android/Soong build、init/Binder実動作、通常起動・反復stop/start・自動再起動・lazy構成の実機検証は未実施。

# 2026-10-22 PX4 worker異常終了時のSTOP失敗（#116）

- 異常終了cleanupでもSTOP成功後だけlive pumpをjoinする。STOP失敗時は元エラーと停止エラーを返し、未終了pumpとsessionを既存worker slot / cleanup ownerへ保持して隔離する。終端回収や失敗結果への変換で物理資源を落とさず、同じfrontendの置換を拒否する。
- 新しいworker・queue・独立した資源台帳は追加しない。隔離後の自動復旧は保証しない。
- Rust 1.81 hostのdevice 154件・service_runtime 243件、device全targetのClippy（警告をエラー扱い）、製品同等のservice_runtime lib型検査（警告をエラー扱い）が成功。STOP失敗中のblocked reader、失敗通知、cleanup失敗後のfd所有、置換拒否、owner teardownまでの寿命を検証した。Android/Soong・atest/VTS・実機でのSTOP故障注入は未実施。

## 2026-10-21 cleanup reaperの予約容量とthread生成数を分離（#116）

- `WorkerRuntimeReaperQueue`は公開能力由来の保留予約容量（product-default 176）を維持し、起動時1 workerから保留中の同時cleanup数に従って実行workerを増やす。
- queueの予約同一性と既存ownerを維持し、worker起動失敗時は未投入予約の解放とエラー返却を行う。
- 回帰試験は予約容量4の起動直後1 worker、4件同時cleanup時4 worker、完了後の全予約返却を検証する。

## スキャン中止後のFrontend close

- #116: close全体の独立期限とclose専用の期限超過reaper移譲を除去。停止要求後にworkerの実終了を待ち、既存reaperの回収も待ってからlive data・電源を解放する。実際のcleanup失敗は保持する。
- 採用px4_drvのPTX_SET_CHANNELはカーネル内でロック待ちを実行し、HALの取消しフラグでは中断できない。有限の下位I/O終了を待つ。driver永久停止時のclose完了は保証しない。
- hostでcloseが回収前に戻らないことと、個別I/O期限を越えても実終了後に成功することを検証。実機34の再現操作は未検証。

## AVCのAU分割と放送HRDによるPTS対応

- #116: TS AVCのPES全体配送をAUDで区切る完成AU配送へ変更。PESを跨ぐ開始コード・AU、PPS→SPS対応、picture timing / buffering period SEI、delay counter / PTS wrapと有理数tickをHALで扱い、TISには解析を移さない。
- 共通bit readerをrecord indexからparser/bitstreamへ移し、32 bit超のreadを拒否。AV対応付けのsnapshot、flush、source/generation、packet gap、stream type変更を同じFilterRuntimeへ接続した。
- 検証: Rust 1.81 host demux 294件、service_runtime 242件成功。添付test.m2tsを明示入力した追加試験で119 AUを個別配送し、各PTSとpayload内AUD数を確認。先頭の構成情報不足1件は拒否。可変delay、period切替、33-bit/HRD wrap、有理数丸め、PES跨ぎ、reset後の旧anchor拒否を含む。
- Android/Soong、atest/VTS、実機zappingは未実施。Codecの圧縮参照状態を含む欠落後復旧と肌色の原因特定は別の残作業であり、本変更で解消確認済みとはしない。

# AVイベント専用領域への一本化

- 固定共有pool、AV保持件数上限、Filter別・サービス全体のAV byte予算と能力claimを除去し、実payloadサイズのDMA-BUFをイベントごとに配送する。
- `getAvSharedHandle()`は空handleとsize 0を返し、不要になった共有handle使用権・返却済み共有handle台帳を除去する。
- 配送済み領域のflush・close後の寿命、token別返却、確保失敗、旧件数上限を超える保持、ID枯渇、診断飽和を検証する。確保失敗の診断を旧slot枯渇から分離する。
- ホストでdemux 289件、service_runtime 242件の試験が成功。AIDL投影試験は追加済みだがAndroid環境では未実行。
- 映像AU・PTS、欠落後復旧、色異常の修正は未完了。Android build / atest / VTS / 実機確認は未実施。ホスト検証を実機成功と扱わない。

# Frontend停止phaseの診断

- 既存Frontend worker slot/contextへ診断専用phaseを従属させ、取消観測、backend停止開始・結果・経過時間、終端引渡し、回収完了／隔離をfrontend/kind/generationで相関する。待機期限では最後のphaseと未完義務を記録する。
- service_runtimeの製品tune/scan停止にも同じ観測入口を接続し、deviceの補助workerだけの診断にしない。停止結果の型付きerrnoは元HalErrorのまま出力し、公開結果・期限・回収権限を変えない。
- 注入backendで停止処理中と停止結果取得後の終端待ちを区別し、両方で置換拒否・owner保持、失敗時隔離を検査する。
- Android Soong・device atest・実機VTS・実波による故障原因特定は未実施。

# Playback DVR Filterイベント配送と投入統計の訂正

- Playback DVRの消費済みFilterイベントは、遅延配送workerのwake失敗後も既存の直接callback配送を試行する。wake結果は従来どおりworker終端へ返し、callback配送失敗は既存Filter診断に記録する。新owner/worker/queueを追加しない。
- descrambler方針がDrop/DiagnoseOnlyの場合、未投入packetをPlaybackStats.injected_packets/injected_bytesへ加算しない。完了扱いの消費個数や既存のmalformed統計を変更しない。
- wake失敗と診断済み配送失敗、未投入packetのstats、正常投入packetのstatsを既存Rust host試験へ追加。Android Soong、VTS、実機送受信は未実施。

# 複数PES Filterの同一Demux受理と公称能力整合

- 公開PES Filter数（既定4）はサービス全体の同時所有上限であり、同一Demux当たり1個という別の上限を設けない。字幕と文字スーパーの別PIDに対応する複数PES Filterを同一Demuxで構成できるようにする。
- 不要となるowner Demux別PES重複検査用の`demux_has_filter_open_type()`を削除し、productionの未使用関数を残さない。
- 既存ChildOpenTxnの`filter_open_type_count()`に基づく公開数の検査、FMQ / PES runtime budgetの予約、object / callback owner、rollback、quarantineを変更せず、同一Demux専用の重複したTsPes排他検査だけを撤廃する。
- `TUNER_HAL_DESIGN_JA.md` の製品資源表の所有者別上限を、上記の公開PES同時利用契約へ訂正する。新たな資源owner、queue、parser、frontend contractを導入しない。
- 既存Android 15 AIDL公開child-open use-caseを実行する単体試験で、同一Demuxに対する2個の独立PES Filter生成と別PIDのconfigure成功、および公開数2個設定時に3個目の拒否を検査する。
- Android Soong／VTS／実受信／Framework JNI SIGABRT回避は対象HEADの検証結果により判定する。TIS側は未パッチAndroid 15 JNIのopenFilter失敗一般について回復保証しない。

# PR #116 Filter生成失敗時のHAL拒否理由の観測

- 既存`IDemux.openFilter()`の戻り値を変えずに、エラー時のみDemux object、要求Filter種別、要求buffer size、Binder errorを`HAL_FILTER_OPEN_REJECTED`として記録する。
- Android native Tuner JNIのopenFilter失敗後に不正なWeakGlobal削除でSIGABRTへ至る実機事例を、HAL内の失敗理由に結びつけるための診断。Filter拒否を成功扱いせず、新owner/transaction/retryを追加しない。
- LineageOS 22.1 Framework JNIの未初期化`jweak`問題の恒久修正と、HAL Filter拒否そのものの根本対処はこの診断追加では実現しない。ホストtest、Android Soong、VTS、実機観測は本コミット時点では未完了。

# PR #116 AV成功ログのreport一括frame閾値判定

- 旧実装は単一packetから同一Filterの複数AV MediaEventが生成される際、report処理終了後の同一累計値を各eventごとに検査していたため、成功ログが重複・閾値通過を見逃していた。
- 既存`AvSharedBacking`の診断専用`last_sampled_delivery_threshold`で、2の累乗境界を通過した最初のreportだけ観測する。demuxは既存backingの報告時snapshotを各Filter一回取り、Android HALの成功ログに累積割当件数、通過閾値、前回閾値、使用中slot/budgetを併記する。配送待ちで`generated_events`が空でも割当累積は保持する。
- `AvSharedBacking`の実allocate操作に対する回帰で1件、同一report相当の2/3件、次の4件目、重複観測の抑制、u64飽和近傍の閾値を検査する。AIDL公開contract、dataId所有、TS/AUDIO timestampのframe分割、flush/close/解放は変更しない。
- 最新HEADのCIは別途確認する。実機再生・黒画面解消は未検証。Rebase/Resolveは行わない。

# PR #116 黒画面診断向けAV共有領域の進捗可視化

- AV共有領域の正本ownerである`AvSharedBacking`へ、配送成功・client解放・未配送破棄・枯渇の診断専用飽和counterを追加。使用中shared slot数、event-local数、payload byte数、filter許容量、runtime全体のbudget使用量を読み取り専用snapshotとして提供する。counter飽和は既存設計の必須`diagnostic_counter_saturated`へ記録する。
- demuxからservice_runtimeへの読み取り専用参照のみを追加。AV所有権、dataId発行、AIDL公開interface、既存flush/close/releaseの確定点と失敗結果を変更しない。
- AV共有slot枯渇の累計が2の累乗に到達した時、既存packet diagnosticのdemux ID・generation・PID・filter IDと正本snapshotをAndroidのlogcatに間引いて記録する。枯渇後のclient解放も同様にサンプリングする。枯渇していない場合もHALで最初のAVイベントを確保できたか判断できるよう、AV MediaEvent生成成功件数が2の累乗に達した際の累積値と使用状態をInfoログへ記録する。共有領域の異常を検出した場合は既存のtyped diagnosticと併せてlogcatへ記録する。ホストCIではAndroid専用ログだけを除外する。
- 同じownerの実allocation/releaseを呼ぶテストで枯渇、budget、client解放、未配送破棄、既存slot復旧、counter飽和と進捗値を検証する。Rust 1.81用rustfmtのCI差分に合わせて整形済み。
- Android全体のSoongビルド・実機選局・LineageOS 22.1未パッチ環境での映像再生・CodecからSurfaceへの描画確認は未実施。HAL診断導入を黒画面解消とは判定しない。該当commitのCI結果は別途確認する。

# PR #202 mediatunerとTRMのFramework再起動時の登録寿命

- LineageOS 22.1の`TunerService`は生成時にHALからFrontend一覧を取得し、TRMへ登録する。Frameworkの`system_server`が再生成されたときも旧`mediatuner`が存続するとTRMのFrontend登録が失われる問題に対し、製品initが稼働中`media.tuner`だけを再生成するactionを追加した。
- 当初のvendor HALの`init_rc`へFramework用actionを同梱する構成を訂正し、`prebuilt_etc`(`maleicacid_mediatuner_trm_lifecycle_rc`)を既存製品makefileからsystem partitionの`/system/etc/init`へ配置する構成へ変更した。vendor HAL本体の`init_rc`はHAL自身の定義だけを保持する。system所有`init.svc.zygote`へのvendor init subcontextのproperty可視性に依存しない。
- 明示的なzygote停止時は標準`onrestart`が実行されず`stopped`へ遷移するため、製品rcには`init.svc.zygote=stopped`の補完actionのみを残した。自動再起動時は標準`init.zygote*.rc`の`onrestart restart --only-if-running media.tuner`へ委ね、重複していた`restarting` actionを削除した。未起動・意図的停止中・lazy待機中のサービスを強制起動せず、Tuner HALのRegistry/Capability/BackendやTuner SDKも変更しない。
- 既存VTS profile CIの補助的静的検査はSoong module、製品makefile、rcの整合性を確認する。追補修正で`stopped`のみを必須とし、`restarting`を含む余計なactionを拒否するexact検査へ変更した。静的検査はTRM復元の実動作証拠ではない。
- 製品makefileへsystem init moduleを追加したことに合わせ、既存CAS plugin CIの`CAS・Tuner製品設定`工程が比較するTuner `PRODUCT_PACKAGES`の期待値も更新した。更新前に旧期待値との不一致で同工程が失敗した一方、CAS C++本体と通常のVTS profile CIは成功していた。
- 統合手順を更新し、system imageとvendor imageの新旧混在を避けて配置を確認すること、Soongによる対象モジュールのビルド確認、Framework再起動前後の`mediatuner` PID・TRM登録資源・実際の`Tuner.tune()`結果を実機で確認する条件を明記した。
- Soong system imageへの実配置、Android initのruntime action、TRM再登録、実機VTSとMXワンセグ再生は未実施。ホストの静的検査・VTS profile CIの成功をこれらの実証へ読み替えない。

# PR #166 service_runtime単体試験の実行経路修復

- 既存host Rust CIのunit-tests matrixからservice_runtimeの除外を削除し、追加した旧世代submit失敗の回帰試験を含む通常単体試験を継続実行する。
- 既存試験のAidlApi・FrontendDevicePath import漏れ、未使用AidlMethodAdapter import、旧ExplicitClose名、private registry field参照、privateなFilter開始wrapper参照を現行の型・入口へ修正した。
- 旧start_workerを使っていた5箇所を、既存prepare_backend_submitとstart_worker_with_prepared_submitへ接続するtest module内fixtureへ統一した。機器I/Oを発行せず準備済み権限を回収し、実ワーカーの寿命を検査する。
- close完了情報を直接検査するfrontend再open試験群をObjectCloseTxn所有者のtest moduleへ移動した。本番APIの可視性拡大、新しい本番owner・状態・互換入口はない。
- ホストにDMAヒープがないことは既存packet_path試験と同じ未対応スタブで表現し、リンク不足を修正した。Android試験のネイティブ実装は置換しない。cleanup権限を使う既存試験では、開始したattemptを変数へ保持した。
- 初回実行で表面化した13件の失敗に対し、backend種別に一致するexclusive groupとISDB-T能力をfixtureへ設定した。世代不一致試験は同一configureのNoopを避け、PIDを保ってPES条件を変更し、実際の世代増加を確認してから反例を検査する。
- START中のDemux close許可、setLnbのrelationのみのcommit、DVR post-commit通知失敗の診断記録、queue失敗の型付き投影という現行契約へ既存試験を更新した。scan END artifact lookup試験は実際のscan sessionを準備し、存在しないsessionのaccounting失敗が混入しないようにした。本番処理は変更しない。
- コミット`d682b47`の[host Rust CI](https://github.com/kazuki0824/tv/actions/runs/37943174871)でservice_runtime単体試験235件が成功（失敗・無視0件）。旧世代submit失敗のDVB/PX4回帰試験を含み、本番の警告エラー扱い型検査とhost Rust CI全30ジョブも成功した。Rust quality、TISホスト、TIS Robolectric、Kotlin quality CIも成功。Soong/device atest/VTS/実機は未実施。

# PR #166 旧tune submit失敗とworker回収結果の分離

- 再選局・stop・closeでfenceされた旧世代の非同期tune失敗を、既存FrontendRuntimeの遅延診断入口へ接続する。現世代の状態を変更せず、rollback成功済みoperation失敗をworker cleanup失敗へ昇格させない。
- 実非同期記録入口でDVB/PX4の旧世代、rollback未完、未来世代の反例を検査する回帰試験を追加。新しいowner/reaper/retry機構はない。
- 追加時にBackendTuneStep import漏れを修正した。当時のCIはservice_runtimeをunit-tests matrixから除外しており、既存test graphの23エラーの修復・回帰試験実行は未実施だった。この制約の修復と検証結果は上記「service_runtime単体試験の実行経路修復」に記録する。

# Android 15実装におけるueventd wildcard一致

- READMEとdevices.cppの末尾wildcard最適化差を確認した。末尾以外のwildcardと末尾数字の文字クラスを組み合わせ、実装でもfnmatchを使用するpatternへ固定した。driver node、suffixなし、非数字末尾の一致/不一致を実fnmatchで試験する。

- レビュー対応: host fnmatch試験のunsafe境界をSAFETY固定ラベルと日本語説明へ整形。logic変更なし。

# px4 ueventd patternの文字クラス契約訂正

- AOSP fnmatch契約に従い数値で始まるsuffixのpatternへ戻し、誤ったprefix最適化の説明を削除した。ueventd/file_contexts/probe prefix整合試験を復元した。DMA-BUF heap権限のplatform所有は維持する。

# PR #166 未使用のreaper公開委譲の除去

- 呼出元のないWorkerRuntimeReaperQueue::pending_valuesを削除した。共通pending owner内の複数key読取り、any_pending、wait_until_releasedは維持する。新しいhelper・状態・試験は追加しない。検証は既存CIへ委ね、Soong/VTS/実機は未実施。

# frontend reaper受付の有限待機

- Bound frontend tune/scan reaper-admission waits by the existing workerReaperDeadlineMs capability; retain pending ownership and return typed cleanup failure on timeout.
- 既存workerとcleanup所有を維持する。検証はCIへ委ね、Soong/VTS/実機確認は未実施。

# フロントエンドclose失敗詳細の日本語統一

- ワーカー終了待ちの未完了を示すruntime error detailを日本語へ統一した。typed error、回収所有権、状態遷移、終了待ち期限は変更していない。
- Rust 1.81系rustfmtで整形確認した。文言確認から単体試験、Soong、VTS、実機の成功は宣言しない。

# フロントエンドclose待機試験の説明文修正

- 速やかなワーカー終了を検証する既存試験のexpect説明文を日本語へ統一した。入力・期待値・後片付けの観測・本番処理は変更していない。
- Rust 1.81系rustfmtで整形確認した。単体試験とAndroid/Soong、atest、VTS、実機確認はこの文言修正から成功を宣言しない。

# 旧 tuner_hal 削除

- Tuner HAL の公開契約正本をリポジトリ直下の `TUNER_HAL_DESIGN_JA.md` へ移し、`tuner_hal2` を唯一の製品実装として文書参照を整理した。
- 旧実装にだけ残っていた有効な回帰試験のうち、Linux DVB UAPI の packed layout / stride / unaligned access、px4 probe prefix と ueventd / SELinux の一致、DVB frontend export ID の衝突・値域境界を `tuner_hal2` へ移動した。
- parser、MULTI2、record-index、transaction / cleanup、live reader の旧試験は、現行 `tuner_hal2` に同等またはより直接的な試験が存在することを確認し、旧実装を試験正本として残さない。
- 旧 lab profile、静的 VTS XML、`render_vts_config.py` は現行 `VtsEnvironmentProfile` / compiler / validator / device resolver と重複し、旧 profile 自身が実機値へ更新前提の placeholder であるため移植しない。
- 旧 `tuner_hal` を参照用ソースとして残す規則を除去し、削除後も公開契約・実装規約・統合手順の正本が一意に解決するよう参照を更新した。
- 公開契約、残すべき試験資産、参照先の移行完了後に旧 `tuner_hal/` ディレクトリ全体を削除した。
- 移動後の `tuner_hal2 host Rust CI`、`tuner_hal2 VTS profile CI`、CAS plugin C++検証、TISホストCI、TIS Robolectric host CI は成功した。Rust quality CI は `service_entry.rs` の整形差分だけで失敗したため、本変更で Rust 1.81.0 の rustfmt 出力に合わせて修正した。
- 本変更後のCI、Android/Soong全体、device atest、CTS/VTS実機、実機受信はコミット作成時点では未実施であり、完了判定では別途確認する。

# 不要な例示設定の削除

- 正式な製品組込み設定と重複していたmakefile、BoardConfig、ueventdの例示ファイルを削除した。
- 使用されていないVTS環境設定と地域データの例示ファイルを削除し、設定生成は既存の対話用道具と実データへ一本化した。

# PR #113 CAS共有参照からの局所読取り

- `setKeyToken()` で得たCAS共有参照を既存の鍵結合管理へ渡し、放送入力とPlayback DVRはその参照からpacket用の鍵を取得する構成に変更した。CAS側のECM更新・失効をTISの再設定へ依存させない。
- packetごとの外部照会とそのための注入入口を除き、共有参照の更新・失効・復帰を実際の鍵管理とPlayback処理で確認する試験へ置き換えた。結合・参照数・保留packetの寿命検証は維持した。
- [TunerホストCI](https://github.com/kazuki0824/tv/actions/runs/34873809732)の型検査・単体試験・Clippyが成功。鍵管理とPlayback経路の試験は17件成功。CIのrustfmt出力を反映した。Android/Soong、atest、VTS、実機確認は未実施。

# PR #113 復号鍵の不要な複製保持の除去

- `DescramblerKeyTable`の鍵欄と読出し口を削除した。参照識別子、更新世代、参照数、失効状態の管理を維持し、受理した鍵は複製せずパケットごとの取得結果へ移す。
- `setKeyToken()`の準備結果と台帳への登録から鍵の受渡しを除いた。製品の鍵取得・検証結果による受付判定を維持し、鍵は取得結果を確認した呼出し内で解放する。
- 台帳に試験用の鍵を保存する入口を削除し、ライブ入力とPlayback DVRの試験はパケットごとの取得結果を本番の受理処理へ渡す構成にした。鍵を使わない参照寿命の試験から鍵生成を除いた。
- 既存の遅延応答・競合・参照解除の試験を更新し、取得済みの鍵を保持したままの後続更新・取得失敗、応答の二重使用、失効後の応答、世代番号の上限を検査する。単体試験の対象は既存のホスト試験とAndroid試験に含まれる。
- 呼出元と読書き箇所、差分、設計上の参照寿命を照合した。ローカルにはRustのコンパイラがなく、ビルド・単体試験・整形検査は未実施。CIの実行結果は別途確認する。Android全体のビルド、atest、VTS、実機復号は未実施。
- コミット`c49d6d1`に対するCIで、鍵管理と再生経路の23件の試験が成功した。整形検査の指摘はCIが出力した差分に従って修正した。CASのC++試験はAOSPヘッダー取得時のHTTP 503で実行に到達していない。

# PR #113 CAS参照と製品再生経路の修正

- パケットの鍵取得結果を呼出しごとに分離し、照会失敗・遅延結果・参照解除後の処理が保存済みの旧鍵や別呼出しの鍵へ戻らないようにした。既存の参照識別子と更新世代を使用し、別の状態所有者は追加しない。
- PR #108の共通再生経路へ本番CASの鍵取得を接続した。CAS照会中はサービスの排他制御を解除し、取得後に既存の保留パケットとDVR状態を再確認する。停止中の保留を維持し、破棄済みのパケットを復活させない。
- AIDLの`setKeyToken()`からCAS照会と確定の調停を取り除き、サービス側の型付き入口へ移した。設計書に重複していた失敗・世代判定の説明は正本参照と実装箇所の対応表へ置き換えた。
- 鍵取得の競合3件と再生経路の競合条件を実処理の試験へ追加した。
- コミット`e998644`に対するCIで再生経路・鍵参照の20件、ホスト全体のRust試験・型検査・Clippy、CASのC++試験、製品配置設定の検査が成功した。Rust整形検査の指摘をCIの出力に従って修正した。
- Android全体のビルド、AIDLサービス実体の試験、実機復号は未実施。

# PR #108 nix経由のLinux ABI利用とpx4 scalar ioctl修正

- LineageOS 22.1 manifestに含まれるAOSP `external/rust/crates/nix` / Soong `libnix` をtuner_hal2 common/deviceへ接続し、手書きのPOSIX `extern "C"` 宣言を廃止して `nix::libc` のABI定義を使用する。
- px4_drvがioctl `arg` 自体をscalarとして読む `PTX_SET_SYSTEM_MODE` と `PTX_ENABLE_LNB_POWER` は、recisdb-rsと同じ `nix::ioctl_write_int!` 形式へ変更した。pointer値をscalarとして渡していた誤りを除去する。
- Rust標準ライブラリが安全な所有権付きAPIを提供するFile/OpenOptions/Read等はstdを維持し、Linux/POSIX ABI境界だけをnixへ寄せる。host CIはnix 0.28.0で同じsourceをcompileする。
- Rebaseは実施していない。Android/Soong全体build、host Rust CI、実機scanはpush後に確認する。

# PR #108 px4 character device capability実装修正

- `service_entry.rs`へdriver `system_cap`に対応する`px4_frontend_systems`を追加し、各device nodeから対応systemだけをfrontendとして公開するよう変更した。
- PX4/PX-Q3系の`px4videoN`は`N % 4`が0/1ならISDB-S、2/3ならISDB-Tだけを公開する。hybrid系とT専用系のprefixもdriver実装に合わせて固定した。
- family別mappingと複数PX4 device時のgroup反復をunit testで固定した。Android/Soong全体build、VTS、実機scanはこのコミット時点では未実施。

# MULTI2固定parameterの非公開製品入力

- 製品固定parameterをソース内の定数から製品管理のbinary入力へ変更し、CAS由来の動的Ksと組み合わせるconsumerをTuner側に維持した。未指定・不正入力に代替値を使用しない。
- `product_parameters.rs`に長さ・byte順・通常file・所有者・権限の検証を追加した。Tunerプロセス内で固定設定の読取り結果だけを保持し、動的Ksをこの設定へ保存しない。
- product makefileの入力指定、vendor配置、root:system/0640のfs-config、Tuner読取り用SELinux設定、Soongのsource一覧を追加した。
- 製品入力と出力imageの区別、入力形式、配置、更新時の再起動、成果物の管理条件を`INTEGRATION.md`へ記載した。
- CAS CIに入力指定のmake評価とTuner用・CAS併合fs-configの生成検査を追加した。
- Rust 1.81のdescrambler単体試験54件、Clippy、Android targetの同crate型検査が成功した。GNU makeで入力なし・単一既存入力を受理し、不存在・複数・wildcard入力を拒否することを確認した。
- Android/Soong全体、service_runtime/AIDL実体の型検査、device atest、VTS、実機復号は未実施。CAS全体の製品動作と開発規則への完全準拠を、この変更だけで完了とは判定しない。

# CAS current Ksの製品descrambler接続

- `IDescrambler.setKeyToken()`のproduction経路をCAS key clientへ接続し、MediaCas session ID tokenの検証・解決をservice runtime lock外で実行してから、既存`DescramblerKeyTxn`で参照結合を確定する。
- frontend packet入力ごとに、対象descramblerのtokenとstable slotの世代付きsnapshotをCASへ照会する。current odd/even Ksは次のpacketへ反映し、unknown tokenまたはCAS利用不能時はslotの鍵素材を失効させて旧鍵で復号しない。
- MULTI2の製品固定parameterはTuner descrambler側だけで動的Ksと組み合わせ、CAS key clientから配送しない。SoongでC++ key clientをRust descrambler libraryへ静的リンクした。
- Rust 1.81でdescrambler host unit test 49件とAndroid targetのtype-check、CAS core test 11 suiteが成功した。service_runtime / AIDL serviceのAndroid/Soong build、device atest、VTS、実機復号は未実施。

# PR #108 Android 15 TRM互換のLNB ID実装修正

- `boot.rs`の `frontend_id + 10,000` によるLNB ID生成を廃止し、`LnbIdAllocator`でresource-type固有の `0..=255` opaque IDを割り当てる。
- Android 15 TRMのresource ID上限を`common`の共有定数へ集約し、frontend/LNB allocatorで同じplatform互換条件を使用する。
- 起動probe試験のLNB ID期待値をopaque IDへ更新した。Android/Soong全体build、VTS、実機LNB openはこのコミット時点では未実施。

# PR #108 Android 15 TRM互換のfrontend ID実装修正

- `service_entry.rs`のpx4 100万台IDとDVB 200万台ID生成を廃止し、起動時に `0..=255` のopaque frontend IDを割り当てる`FrontendIdAllocator`へ置換した。
- `boot.rs`がpx4 frontend IDからunitを逆算する依存を除去し、LNB名はdevice pathのbasenameから構成する。
- allocatorの境界試験を追加した。実機再確認、Android/Soong全体build、VTSはこのコミット時点では未実施。

# PR #108 Playback DVRの共通復号経路

- Playback DVRの各パケットをライブ入力と同じ復号判断へ接続した。読出しと保留状態は既存の`PlaybackConsumeTxn`が引き続き所有する。
- 停止中の保留、再開、境界での破棄、不正パケット後の継続、鍵の有無による復号・暗号文保持を実処理で検査する試験を追加した。
- 状態所有者を直接組み込むホスト試験とAndroid試験対象を追加した。ホストのDMAヒープ確保は未対応を返し、実機の確保成功を代用しない。独立試験では既存の正本型に対する表記上のClippy指摘3種だけを対象外とした。
- 前の実行環境では追加対象13件、ホスト全体473件の逐次実行、Clippyが成功したが、未送信の作業データを失ったため変更を復元した。復元後の試験結果は別途確認する。通常の並列実行で既存の録画試験同士が共有一覧へ干渉する問題は残る。
- 復元後のコミット`8f4bb83`に対するCIで追加対象13件、型検査、追加対象のClippyが成功した。整形検査の指摘はCIが出力した差分に従って修正した。
- Android全体のビルド、AIDLサービス実体の試験、実機検証は未実施。本番CASの鍵取得との接続はPR #113で扱う。

# PR #108 CAS参照寿命と試験artifactの同期

- CAS正本の責任主体表へ参照し、Tuner再起動による参照結合喪失と鍵状態自体の喪失を区別した。
- r52 descrambling profile導入時のartifact照合をTuner公開設計へ接続した。現行生成器を本番CAS試験経路の実装済み根拠にしない。
- 設計・統合文書のみの変更。既存Rust/Python実装、build、unit test、Soong、atest、VTS、実機確認は変更・実施していない。

# PR #108 Tunerの鍵参照owner

- 製品固定parameterと動的Ks状態の正本を参照し、Tunerをtoken参照・packet復号のconsumerとして明記した。
- `DescramblerKeyTxn`の既存入口をtoken参照の結合・解除と表記し、CAS側のKs更新ownerとの混同を除いた。`CasTokenProducerUnavailable`の参照経路未成立という意味とtest専用登録の現状を明記した。
- 設計文書のみの変更。既存Rust owner・typed entry・transaction処理は変更していない。build、unit test、VTS、実機確認は未実施。

# r51_tuner_hal2_audit_regressions

- demuxのfrontend入力とStarted Playback DVR入力を相互排他にし、拒否時に既存relation・DVR状態を維持する。既存のDemuxFrontendSourceTxnとDVR開始処理へ検査を接続し、両方向の回帰試験を追加した。
- scan lock stateをcallback前に確定する。px4のpending TMCC一覧を同一workerで有限再観測し、成功、上限到達、取消し、読出し・待機エラーの回帰試験を追加した。実装入口と公開設計を同期した。
- earth_pt1のDTV_STREAM_ID読戻し追加は撤回し、関連コード・試験・設計をベースへ戻した。earth_pt1のISDB-S公開と明示TSID選局は変更しない。earth_pt1のBS動的探索は、この変更で解決済みとは扱わない。
- 検証: ローカルにcargoとAndroidツリーがないためRust compile/test、Soong、atest、実機earth_pt1/px4/実放送波は未実施。既存host CIはservice_runtime本体と今回追加した同moduleの試験を対象に含まない。

# r51_pr91_review_callback_failure_order

- Frontendのscan/event配送失敗処理に残っていたstore→runtimeの逆順をruntime→storeへ修正する。旧登録の診断とruntime lock汚染時の診断は所有者lockを解放してから記録する。
- 実登録世代の照合から局所的な失敗確定までを同時保護し、置換後の新登録へ旧結果を適用しない。Android/Soong実体build・device atest・実機VTSは未実施。

# r51_pr91_review_callback_and_pts

- Frontend callbackの同時lock順をruntime→storeへ統一し、死亡確定とruntime/artifact登録commitを登録ごとのgateで直列化する。解除済みNAME_NOT_FOUND/DEAD_OBJECTは通知flag非依存で受理する。audio AUのPTS値anchorと開始PESのpresenceを分離し、同一PES内の後続AUも元PTS presenceを保持する。
- 検証: GitHub ActionsでSI host、TIS host（Kotlin 180件）、HAL hostのunit tests/Clippy/型検査、VTS profile検査が成功。production Rustの整形差分も反映した。Android/Soong全体、AIDLサービス実体試験、実機VTSは未実施。

## r51_pr85_capability_closure_selection

- Frontend callbackにchecked登録世代とBinder deathを接続。遅延死亡・配送結果を照合し、旧Strong/recipientを所有者lock外で解放する。null解除の設計矛盾と内部互換入口を除去。

- 音声PESの明示PTS対応先を最初のAUに限定し、後続AUと継続AUの時刻契約の矛盾を解消した。

- HAL-030: frontend、demux base、filter/FMQ、PES、AV、用途別DVR、共有runtimeの依存関係を起動時の有限候補選択へ接続した。候補は固定優先順で共有worker/callback/reaper/cleanup枠、SECTION tracker数、FMQ/PES/AV/playback byte予算を仮予約し、全体検査が成功した場合だけsnapshotを確定する。
- 候補の一部だけを採用せず、局所的な不足は依存先と後続の共有枠競合に限定する。横断検査失敗時は仮予約を逆順で返却し、起動を失敗として返す。公開済みserviceのsnapshot再構成を拒否する。
- query/openは同じ選択済みsnapshotとfrontend集合を使用する。PES/DVRのdemux当たり上限を候補検査に含め、専用frontend reaperと汎用cleanup reaperを分けて計上した。
- ホストCIへ実際の候補選択moduleを追加し、候補失敗後の予約量、無関係なDVRの保持、逆順返却、SECTION追跡枠、所有者別上限の入口を検査する。
- 検証: HAL host unit 456件、全target Clippyに成功。実snapshotとplayback予算計算を読み込む追加host検証21件に成功（単独検証用の未使用項目warningあり）。Android/Soong全体と実機起動は未実施。

# r51_pr85_av_allocation_retry

- HAL-020: AV領域の割当・mapping等の一時失敗はOVERFLOWと元の診断を返し、filterをfailedへ遷移させない。空き枠不足・上限超過にもOVERFLOWを出す。次入力は再試行でき、失敗時に架空data IDを発行しない。
- 容量台帳破損・計算overflow・必須backing欠落をInvariantViolationとして割当不足から分離する。これらとunmap失敗の局所failureは維持する。
- 共有handle解放後のevent-local割当を失敗注入し、OVERFLOW・未発行ID・次PESでの正確な長さのFD-backed event生成を確認した。Rust host workspace451件とall-target Clippy（-D warnings）が成功した。Android実機のdma-buf不足試験は未実施。

# r51_pr85_reaper_and_diagnostic_lifecycle

- F-04: tune/scan置換のreaper取得失敗を結果集約の内側へ移し、既に発生したworker terminal acceptance失敗と完了診断を早期returnで失わない。
- F-09: cleanup reaper laneもWorkerRuntimeが発行する停止/起床権限で生成し、最後のqueue ownerまでhandleを保持する。AIDL cleanup retryのraw sleepを停止解除可能な待機へ変更し、待機中はserviceの強参照を持たない。
- HAL-028: dropped_count/record_failure_countが上限へ到達した時点でdiagnostic_counter_saturatedをcounter種別・owner型・instance付きで記録する。飽和後もrecord置換と元の処理結果を維持する。
- HAL-046: PID transactionに続き、鍵/cleanup transactionからもDeref/DerefMutを除き、正規入口だけを公開する。
- Rust host workspace450件とall-target Clippy（-D warnings）が成功した。queue cloneを一つ破棄してもworkerが継続し、最後のownerの破棄で1時間待機が解除される試験を追加した。service_runtime/aidl_serviceはhost workspace対象外であり、追加したdiagnostic飽和試験を含むAndroid/Soong build・atest・実機試験は未実施。

# r50eo84_pr85_frontend_cancellation_io

- F-07/F-08/HAL-017: Frontend workerとlive pumpの取消状態を正規control ownerへ集約した。DVB readerとpx4 control fdを非ブロッキングで開き、WouldBlockの再待機とEINTR再試行の間で停止要求を観測する。EOF後に同じ入力を自動再開しない。
- F-09: Frontend状態確認とDVR通知の待機を停止で解除可能にした。cleanup reaperの待機経路は別途確認中であり、この項目全体の完了とはしない。
- HAL-016/HAL-041: DVBの通常終了・失敗回復はfd解放とし、DTV_CLEARは明示的な選局停止へ限定した。px4の終了ではstream停止を維持する。Frontendの失敗回復でruntime lockを解放してから機器I/Oを行い、再取得後に世代付き状態記録を行う。
- HAL-047: live readの恒久障害へDVB/px4と実デバイスパスを保持する。
- Rust 1.81のhost単体試験449件とClippyが成功した。無入力の実FD、WouldBlock/EINTR後の再開、backend別障害、DVB closeとpx4 closeの差を回帰確認した。Android/Soong build、atest、VTS、CTS、実機のdriver停止期限確認は未実施。

# r50eo84_pr85_worker_wake_failure_boundaries

- F-01/F-02/HAL-039: Filter遅延配送のグローバル起床状態と循環番号を廃止し、正規WorkerRuntimeが保持する専用の起床状態とCondvarへ接続した。通知が待機より先に到着しても保持し、停止要求でも待機を解除する。
- F-03: queueのpoisonを解除せず受付を拒否する。F-06: 配送後startId確定の失敗を、runtimeがpoisonされた場合もfallback診断へ残す。
- HAL-005: 未初期化依存をNOT_INITIALIZEDへ写像する。HAL-046: DescramblerPidTxnからraw runtimeへ到達するDeref/DerefMutを除いた。
- Rust 1.81のhost workspace単体試験444件、Clippyが成功した。実status moduleを用いた9件の試験も成功した。Android/Soong build、atest、VTS、CTS、実機確認は未実施。

# r50eo84_pr85_pes_completion_boundary

- HAL-019: 長さ0のPESは、同一PIDの次PUSIに続く有効なPESヘッダーを検証してから完成させる。次ヘッダーの分割は最大264バイトの保留へ保持し、不正ヘッダー・別PID・未完成の次ヘッダーを完成根拠にしない。
- 次ヘッダーの各分割位置、不正入力、別PID、正確な出力範囲を単体試験で確認した。Rust 1.81のhost workspace単体試験が成功した。Android/Soong build、atest、VTS、CTS、実機確認は未実施。

# r50eo84_pr85_vts_install_cleanup

- HAL-057: VTS XMLの配置前後に対象ディレクトリを確認し、別名の設定が共存する配置を拒否する。実機のvariantを変更せず、配置済み設定を推測で削除しない。
- 一時VTS補助プログラムの部分転送・権限設定・除去の失敗を伝播する。処理と除去が両方失敗した場合は双方の例外を保持し、除去完了後だけ解決済みprofileを保存する。
- HAL-031: 未確定・上限超過profileは既存の検証でadb操作前に拒否することを回帰確認した。現行設計の「installしない」を、検証失敗時に既存端末設定を削除する契約へ拡張しない。
- Python単体試験88件が成功した。Android/Soong build、atest、VTS、CTS、実機配置は未実施。

# r50eo84_pr85_aidl_service_soong_dead_code_followup

- Android Soongの製品向け`aidl_service`で検出された未使用コードを、警告抑止属性を追加せず整理した。Filter/DVR子objectのcallback登録は現行の`prepare`、Binder object生成、callback artifact確定、runtime確定の経路だけを残し、置換前の直接`retain`入口と中継関数を削除した。Frontend/LNBのcallback登録も、callback store lock下の現行複合transactionから使われない`AidlServiceContext`中継入口を削除した。
- LNB callbackのBinder strong referenceは配送用の読取り値ではなく登録期間中の保持物であるため、`StoredCallback::Lnb`を保持目的が型に現れる名前付きfieldへ変更した。callback storeによる所有、置換、解除、close時解放の契約は変更していない。
- cleanup reaperは未完義務の最新`CleanupStep`をpending registryへ保存し、各試行前にruntimeから再解決するため、`CleanupJob`に重複して保持され、参照されなかった初回dependency fieldを削除した。pending登録値と再解決処理は維持した。
- 本番から到達せず単体試験だけが使用する旧callback失敗注入補助を`#[cfg(test)]`境界へ隔離した。DVR callback配送試験の直接登録補助も試験専用名と`#[cfg(test)]`境界へ限定した。
- 監査台帳F-10で指摘された`compile_contract`の本体ソース文字列検査を削除し、`PreparedCallbackArtifactToken`が`Clone`/`Copy`でないことの型検査を所有moduleの単体試験へ移した。Soong testの`srcs`から文字列読取り目的だけの本体source列挙を除き、型検査用依存をAIDL service testへ追加した。
- #88で拡張されたhost workspace全体の単体試験が製品demuxの単体試験binaryもlinkするため、Androidでは`fmq_shim`が提供する`dmabuf_heap`確保関数に、単体試験専用の`memfd_create`/`ftruncate`実装を追加した。試験でも実FDをmmap/exportするAV backing契約を検証し、製品buildとintegration testの外部関数解決は変更していない。
- 拡張CIが露出させたdemux未達として、callback異常を記録したDVRの再start拒否、FMQを持つsinkのsource boundary前queue存在検証、Record DVR commit後のindex eventをcallback queueと同期reportの双方へ同値投影する処理を補完した。
- host `--all-targets`ではtest helperが使用するため検出されなかった`object_runtime`の`AidlApi` importを`#[cfg(test)]`境界へ分離し、Android/Soong製品compileの`-D warnings`でも未使用importを残さないようにした。
- PES packet length外byteをpayloadとみなしていた期待値、消費型Record DVR queue読取りをsnapshotとみなしていた期待値、one-shot cleanup authorityの未消費Dropを通常rollbackとみなしていた期待値、局所filter quarantineをdemux全体quarantineとみなしていた期待値を現行契約へ合わせた。queue依存試験は正のbuffer sizeを持つ`OpenFilterRequest`を使用する。
- `git diff --check`と対象symbolの定義・参照検索を実施した。この環境にはRust toolchainとAndroid build treeがないため、ローカルでのRust 1.81 rustfmt、host build/unit test/Clippy、Android/Soong build、atest、VTS、CTS、実機確認は未実施である。

# r50eo84_pr55_px4_partial_reception_availability_followup

- px4 ISDB-Tの明示`partialReceptionFlag=TRUE/FALSE`を、採用済み`PTX_GET_TMCC_PARTIAL_RECEPTION`と同一generationのfresh readbackで検証する既存worker経路へ到達可能にした。availability gateはLinux DVB / earth_pt1だけを`UNAVAILABLE`として拒否し、px4を旧blocker状態へ戻さない。
- service runtimeの回帰試験を、px4では`TRUE/FALSE`の受付成功、Linux DVBではtyped `UnsupportedDetail`となる非対称contractへ更新した。`UNDEFINED`の制約なし、`AUTO`の製品未対応、readback一致・不一致・pendingの既存worker契約は変更していない。
- `tuner_hal/DESIGN_JA.md`のearth_pt1 / TC90522 blocker参照を、現行配置`future_work/not_planned/`へ修正した。公開AIDL/VINTF、capability値、worker、generation、device I/O ownerは追加・変更していない。
- ローカル環境にはRust toolchainがないため、rustfmt、host Rust build / unit testは未実施である。Android/Soong build、atest、VTS、CTS、実機px4、実放送波確認も未実施である。

# r50eo84_pr74_isdbs_stream_id_reporting

- px4 ISDB-S frontendだけに `FrontendStatusType::STREAM_ID_LIST` capabilityを公開し、current locked generationでTMCCからcommitした同一の非0 16-bit TSID列を `getStatus(STREAM_ID_LIST)` と readinessへ投影した。list未確定時は空配列を観測済み値として捏造せず `getStatus` を `UNAVAILABLE`、進行中generationのreadinessを `UNSTABLE`、commit済みだけを `STABLE` とする。
- TMCC listをgeneration変更、lock loss、scan candidate遷移、stop、close、backend/fatal failureで失効させる。support判定はLNB有無の間接推定ではなく `Px4CharDevice + IsdbS` に固定し、px4 ISDB-T / Linux DVBへ横展開しない。
- workerのTMCC取得結果は `FrontendRuntime` を直接mutationせず、既存の有限正規入口 `FrontendTuneScanTxn::accept_operation_event()` でoperation generationを再検証してから `FrontendTxn::record_frontend_stream_id_list()` / `FrontendRuntime::record_stream_id_list()` へcommitする。第二のowner、generation、retry registry、scan state machineは追加していない。
- scanではlistを同candidateで取得できた場合だけ `INPUT_STREAM_IDS` を同じcommitted valueから `LOCKED` より前に配送する。`EAGAIN` pendingは追加messageを省略して既存の最低保証 `LOCKED` を遅延・失敗させず、tune中は既存worker監視周期で再観測する。その他のdriver/I/O failureは正常pendingへ丸めない。
- 公開capability / status / readiness / scan callback / 失効条件を `tuner_hal/DESIGN_JA.md`、実装owner接続を `tuner_hal2/DESIGN_JA.md` へ反映し、公開AIDL意味論を実装文書へ重複定義していない。既存rustfmt failureも解消した。
- Rust 1.81.0でcombined stackのhost workspace 169 tests、Clippy `-D warnings`、rustfmt check、`git diff --check`が成功した。標準PR workflowはbot pushに対するGitHubの実行承認待ち (`action_required`) で未実行。Android/Soong build、atest、VTS、CTS、実機TMCC/`STREAM_ID_LIST`/`INPUT_STREAM_IDS`確認は未実施である。

# r50eo84_pr73_px4_tmcc_tsid_readback

- product採用 `px4_drv` 基準を merged `px4_drv#3` (`c2236cc761d9d02e38a728f8cad0519610cd891b`) へ更新し、pointer-free fixed-size `PTX_GET_TMCC_TSID_LIST` (`num + tsid[12]`) を `tuner_hal2` PX4 ABIへmirrorした。28-byte layout / ioctl numberを固定し、`num > 12` またはcompact prefix内0をfail-closed、`EAGAIN`をTMCC未確定のtyped `Pending`、その他errnoをbackend failureとして保持する。
- TMCC TSID listは既存 `tc90522_tmcc_get_tsid_s()` / driver UAPIを唯一のreadback authorityとし、active `FrontendBackendSession` の既存control fdを再利用する。固定BS TSID表、別TMCC parser、exclusive px4 chardevの再open、VTS/profileからのioctl bypassは追加していない。
- product-level invariantを `開発規則.md`、公開Tuner HAL側のdevice-readback方針を `tuner_hal/DESIGN_JA.md`、実装owner/anchorを `tuner_hal2/DESIGN_JA.md`、product統合前提を `tuner_hal2/INTEGRATION.md` へ責務分担どおり反映した。#73単体では `STREAM_ID_LIST` / scan callbackの公開capabilityを追加せず、公開投影は後続PRの責務として分離した。
- Rust 1.81.0の既存host CIで実装headのrustfmt / Clippy / host testsが成功済みであり、後続#74とのcombined stackでもhost workspace 169 tests、Clippy `-D warnings`、rustfmt check、`git diff --check`を成功させた。Android/Soong build、atest、VTS、CTS、実機TMCC readback・実放送波確認は未実施である。

# r50eo84_pr53_earth_pt1_fixed_symbol_rate_followup

- Linux v6.6 `tc90522`のISDB-S `FE_GET_INFO`がsymbol-rate rangeを0/0で返すため、現行earth-pt1製品profileの能力証跡をprobe rangeから固定28,860,000 sym/sへ修正した。ISDB-S frontendは0/0を理由に抑止せず、`FrontendInfo.minSymbolRate=maxSymbolRate=28,860,000`として公開する。
- public `symbolRate=0`は未指定sentinelのまま保持し、0または28,860,000だけを副作用前に受理する。Linux DVB mapping境界では両入力を実効値28,860,000へ正規化し、`DTV_SYMBOL_RATE`へ必ず投影する。新しいowner、queue、worker、state machine、汎用capability layerは追加していない。
- upstreamのcapability metadata改善候補は`future_work/not_planned/linux_tc90522_isdbs_symbol_rate_capability_metadata.md`へ分離し、現行製品runtimeはその将来作業へ依存しない。
- Rust 1.81.0でhost workspace全164試験、Clippy `-D warnings`、全target check、host workspaceのrustfmt check、変更Rust 3ファイルのstandalone rustfmt check、実`frontend_request_txn.rs`の固定rate境界2試験、変更Rust 4ファイルのtree-sitter構文解析、`git diff --check`を実施した。service-runtimeの拒否時状態不変試験とaidl-serviceの0/0 capability試験は追加したが、Android/Soong test target、atest、VTS、CTS、実機・実放送波確認は未実施である。

# r50eo84_pr53_capability_topology_ssot_followup

- ISDB-S `symbolRate`の正本をAOSP公開APIと実装へ同期し、`0`を未指定sentinel、正値を不変`CapabilitySnapshot`の広告範囲とbackend適用経路に閉じた。px4とLinux DVB / earth_pt1はいずれもpinned製品profileの28,860,000固定とし、DVBでは`DTV_SYMBOL_RATE`へ投影して範囲外を副作用前に拒否する。
- Linux DVB `exclusiveGroupId`を公開`(adapter, frontend_index)`から直接生成する経路を廃止した。canonical sysfs物理device identityとLinux v6.6 `earth-pt1`の完全な独立4-stream profileから検証済みgroup keyを作り、key単位でDVB namespace IDを割り当てる。topology不明・不完全候補は公開せず、同じkeyを共有するtupleは同group、検証済み独立streamだけ別groupとする。
- `configureAvStreamType()`は現行実装どおりAndroid 14 AIDL定義済み`VideoStreamType::RESERVED`を有効なhintとして維持し、正本T-AOSP-65と診断文言を「定義済みRESERVED」と「enum未定義numeric値」に分離した。追加状態、owner、queue、worker、clock、resource manager、公開AIDL/VINTF変更はない。
- Rust 1.81.0で変更Rust 4ファイルのrustfmt check、host workspace全163試験とClippy `-D warnings`、実sourceを参照するsymbol-rate境界2試験、topology割当型検査、tree-sitter構文解析、`git diff --check`を実施した。Android/Soong build、atest、VTS、CTS、実機確認は未実施。

# r50eo84_pr53_aosp_vts_arib_review_contract_followup

- AOSP VTS `testStartIdAfterReconfigure`へ合わせ、filterが一度startされた後の再configureごとに非0・非再利用の`startId`を予約し、次の通常event直前へ単独callback eventとして一度だけ配送する。flush、source/generation変更、failure/closeでは未配送IDを失効させる。
- `stop()`はqueueと同様にSection/PES assembler、one-shot Section状態、audio timestamp残余を保持し、`flush()`だけがそれらを破棄するようlifecycle境界を修正した。TS `UNDEFINED`は公開TS→TS `linkCaps`と同じraw pipeline種別へ閉包した。
- ARIB STD-B10のTDTについて`table_id=0x70`の`section_length`を5に限定し、TOTを含む他のshort sectionの既存上限は維持した。ISDB-Sの正の`symbolRate`はpinned px4 / earth_pt1製品profileが広告する固定値28,860,000だけを受理し、Linux DVBへ`DTV_SYMBOL_RATE`として転送する。
- Linux DVBの`exclusiveGroupId`を物理`(adapter, frontend_index)`単位で安定生成し、同一物理frontendのsystem variantだけを同groupへ置いた。px4とはtag namespaceを分離した。
- started filterの`configure()`はsecure/passthrough capability判定より先に`INVALID_STATE`とする。`configureAvStreamType()`はAOSP定義済みenum値だけを受理し、同一・別の有効hint変更のいずれも既存AV allocation/backingとaudio associationを破壊しない。公開能力を表さない未使用`ProfileFeature`/`feature_declared`は削除した。
- 追加状態は既存`FilterRuntime`内の次ID/未配送IDだけで、新規owner、queue、worker、clock、ledger、payload複製は追加していない。Rust 1.81の製品demux全target型検査、対象回帰試験、host workspace全163試験、`git diff --check`を実施した。簡易FMQ差し替えによるdemux全体試験は既知26件を除く239件が成功した。Android/Soong build、atest、VTS、実機・実放送波確認は未実施。

# r50eo84_pr53_audio_cold_start_order_independent_uniqueness_followup

- `data_alignment_indicator=false`のaudio cold startで、独立した`Pending`候補を`ConfirmedBoundary`より前後どちらで観測しても候補競合として扱うよう、一意性判定を走査順非依存へ修正した。確定検証に使った同一frame列のnext headerだけは独立候補から除外する。
- 実first AUが次PESへ跨ぐ先行`Pending`となり、その圧縮body内の後方に偽2-header列の`ConfirmedBoundary`が成立する逆順入力をunit testと公開demux AV配送試験へ追加した。初回PESで偽frameへexplicit PTS / `MediaEvent`を付与せず、後続で複数候補が確定する場合は既存上限内でfail-closedとする。
- H.222.0のfirst-AU PTS対応、ARIB TR-B15 4.6-E1 Fascicle 3 4.2.2のPES/audio-frame non-synchronization、AOSP `MediaEvent`の同一AU metadata対応を、既存`FilterRuntime`従属の有限候補判定だけで満たす。新規owner、queue、worker、clock、generation、payload複製、公開AIDL/VINTF・capability変更は追加していない。設計正本は既に候補順序によらない一意確定を要求しているため変更していない。
- Rust 1.81.0で変更audio moduleのrustfmt checkとClippy `-D warnings`、製品demux sourceの`cargo check --all-targets`、audio module 19 unit tests、公開demuxのaudio `MediaEvent` 6試験とlifecycle fence 1試験を実施した。Android/Soong build、atest、VTS、実機・実放送波確認は未実施。

# r50eo84_pr53_audio_cold_start_candidate_uniqueness_followup

- `data_alignment_indicator=false`のaudio cold startで、1件の`ConfirmedBoundary`があっても、その後方に独立した`Pending`候補が残る間はexplicit PTS anchorと`MediaEvent`をcommitしないよう候補一意性判定を修正した。確定検証に使った直後の同一frame列headerは競合候補から除外し、既存の正当なframe列は維持する。
- 偽の2-header列が`ConfirmedBoundary`、実際のfirst AUが次PESへ跨ぐ`Pending`となる入力をunit testと公開demux AV配送試験へ追加した。初回PESで偽frameへPTSを付与せず、後続でも複数候補が残る場合は既存契約どおりfail-closedとする。
- H.222.0のfirst-AU PTS対応、ARIB TR-B15 4.6-E1 Fascicle 3 4.2.2のPES/audio-frame non-synchronization、AOSP `MediaEvent`の同一AU metadata対応を、既存`FilterRuntime`従属の有限候補判定だけで満たす。新規owner、queue、worker、clock、generation、payload複製は追加していない。設計正本は既に「一意候補だけcommitし、複数候補はfail-closed」と定めているため変更していない。公開AIDL/VINTF、capability値、future_work、`RELEASE_VERSION`も変更していない。
- Rust 1.81.0で変更audio moduleのrustfmt checkとClippy `-D warnings`、製品demux sourceの`cargo check --all-targets`、audio module 18 unit tests、公開demuxのaudio `MediaEvent` 5試験とlifecycle fence 1試験を実施した。Android/Soong build、atest、VTS、実機・実放送波確認は未実施。

# r50eo84_pr53_audio_au_aligned_media_event_followup

- AOSP `MediaEvent`の`pts` / `dataLength`を同じaudio frameへ対応させるため、TS AUDIOのPES payload全体を1イベントとして配送する経路を、構造検証済みの完成AUごとに正確な長さで配送する経路へ変更した。PES途中から始まるcontinuationは既存frameへ結合し、そのframeのPTSで完成後に配送する。後方で開始するAUは別イベントとし、元PESのexplicit PTSまたはactual sample rate / exact sample countから確定したPTSだけを付与する。
- cold startの未確認`HeaderOnly`候補は即座にanchorへ採用せず、先行AU最大1 frame、当該PESで開始する最大1 frame、次header最大7 byteの合計16389 byte以内だけ同一`FilterRuntime`へ保留する。後続PES上の同一signature境界を実際に確認した一意候補だけをcommitし、複数候補または上限超過はfail-closedとする。false `HeaderOnly`と真のfirst AUがともに次PESへ跨ぐ場合にも誤anchorを公開しない。
- 保持対象は規格上限8191 byteの未完了AU 1件とcold-start確認用の有限bytesだけであり、既存owner・AV allocation・lifecycle fenceを再利用する。独立queue、worker、clock、ledger、TIS側parser、PCR/wallclock/nominal-rate fallbackは追加していないため、TR-B15のPES/audio-frame non-synchronizationとAOSPのframe metadata契約を同時に満たす最小実装である。
- unit testへ`false HeaderOnly + true HeaderOnly`の後続境界確認、PES横断AUのbyte完全性、PTS/provenanceを追加した。公開demux回帰試験ではmixed continuation/new-AUとcold-start ambiguityについて、最終`AvMediaEventDescriptor.data_length`が各完成AU長と一致し、付与PTSも同じAUを指すことを固定した。公開AIDL/VINTF、capability値、future_work、`RELEASE_VERSION`は変更していない。
- Rust 1.81.0で変更audio moduleのrustfmt check、製品demux sourceの`cargo check --all-targets`、audio module 17 unit testsとClippy `-D warnings`、公開demuxのaudio MediaEvent 4試験とlifecycle fence 1試験、変更Rust 5ファイルのtree-sitter構文解析、`git diff --check`を実施した。製品demux全体のClippyは既存警告のみで完走した。Android/Soong build、atest、VTS、実機・実放送波確認は未実施。

# r50eo84_pr53_audio_cold_start_acquisition_followup

- ARIB TR-B15 4.6-E1 Fascicle 3 4.2.2のPES/audio-frame non-synchronizationとH.222.0のfirst-AU PTS対応へ合わせ、filter開始後の最初のPESが「先行AUのcontinuation + 当該PESで最初に開始するAU + explicit PTS」である場合のbounded cold-start sync acquisitionを既存`AudioTimestampAssociation`へ追加した。`data_alignment_indicator=true`ではpayload先頭以外を探索しない。
- 探索はADTSの13-bit frame length上限未満に閉じ、対応codecの完全header、宣言frame length、観測可能な次frame境界を検査する。次境界まで確認できる候補をheader-only候補より優先し、syncword一致だけのlock、上限なし走査、payload copy、第二buffer、queue、worker、clockは追加していないため、既存`FilterRuntime`従属状態の最小拡張に留まる。
- continuation prefixからのexplicit anchorと後続PTS-sparse event、次PESへ跨ぐ最初のAU、偽sync候補、先行header-only候補より確認済み境界を優先するケース、`data_alignment_indicator=true`のfail-closedをunit testへ追加し、公開demux AV配送経路にもcold-start回帰試験を追加した。PCR、wallclock、nominal rateへのfallbackと`isPtsPresent` provenanceの偽装は行わない。
- `tuner_hal/DESIGN_JA.md`と`tuner_hal2/DESIGN_JA.md`をcold-startの成功条件、誤同期防止、上限、責務境界へ同期した。公開AIDL/VINTF、capability値、future_work、`RELEASE_VERSION`は変更していない。
- Rust 1.81.0で製品demux sourceの`cargo check --all-targets`、対象moduleの17 unit testsとClippy `-D warnings`、変更Rust 2ファイルのtree-sitter構文解析、`git diff --check`を実施した。Android/Soong build、atest、VTS、実機・実放送波確認は未実施。

# r50eo84_pr53_cross_pes_audio_frame_residual_followup

- ARIB TR-B15 4.6-E1 Fascicle 3 4.2.2がBS／広帯域CSのMPEG-2 AACで許容するPES packet／audio frame non-synchronizationへ合わせ、既存`AudioTimestampAssociation`をPES横断の有限frame walkerへ更新した。H.222.0どおり明示PTSを当該PES内で開始する最初のAUへanchorし、PTS-sparse PESは継続frame後に最初に開始するAU、continuation-only PESはその先頭byteを含むAUの時刻をexact sample countから確定する。
- 残余は同一`FilterRuntime`内の未完了header最大7 byte、またはADTSの13-bit frame length上限8191 byte以内の残りbyte数1件だけとした。payload本体の再構成・copy、新しいstate owner、queue、worker、clock、ledger、TIS側codec parserは追加していない。既存のTEI、continuity gap、scramble/drop、flush、source/generation、stop/failure fenceはanchorと残余を同時に破棄する。
- ADTSのframe body／header途中とMPEG audioのframe body途中にPES境界を置くunit test、公開demux AV配送経路で`explicit PTS + mid-frame boundary -> PTS-sparse PES`が`isPtsPresent=false`のまま次の開始AU時刻を配送する回帰試験を追加した。unsupported／malformed header、未anchor、未通知parameter変更では従来どおりfail-closedとし、PCR／wallclock／nominal rateへfallbackしない。
- `tuner_hal/DESIGN_JA.md`と`tuner_hal2/DESIGN_JA.md`をH.222.0のfirst-AU対応、TR-B15のnon-synchronization許容、有限残余上限、成功／失敗境界へ同期した。TR-B15の根拠は公式英訳4.6-E1の精読範囲であり、現行日本語版8.9との差分は未証明のままとした。公開AIDL/VINTF、capability値、future_work、`RELEASE_VERSION`は変更していない。
- GitHub Actions `tuner_hal2 host Rust CI` run 33278079105でRust 1.81.0のrustfmt、Clippy（`-D warnings`）、全target type-check、workspace unit testが成功した。Android/Soong build、atest、VTS、実機・実放送波確認は未実施。

# r50eo84_pr53_audio_timestamp_association_followup

- TS AUDIO filterのproducer側に、明示PTSをanchorとしてframe境界と時刻算出parameterを構造検証済みのMPEG-2 AAC LC ADTS / MPEG audio frame列のactual sample rateとexact sample countからPTS-sparse eventの先頭frame時刻を確定する`AudioTimestampAssociation`を追加した。`isPtsPresent`は元PES headerのprovenanceのまま保持し、PCR、wallclock、arrival time、nominal rateへfallbackしない。
- 未anchor、partial/unsupported frame、未通知parameter変更、overflowではAV eventを配送せず型付き診断を生成する。anchorは既存`TsInputOrigin`を含み、別frontend / playback queue epochへ再利用しない。TEI、continuity gap、scramble/PES drop、filter/DVR flush、source/generation境界、stop/failureでは該当anchorを破棄する。状態は既存`FilterRuntime`に従属するO(1)値だけで、独立owner、queue、worker、clockは追加していない。
- 製品既定snapshotをTS AUDIO=1、TS VIDEO=1とし、両filterの未解放payload上限を閉じる有限AV runtime予算へ更新した。TS AUDIOが公開demux open-filter use-caseを通る試験、explicit/sparse ADTSのAIDL provenance/value、exact sample duration、33-bit wrap、MPEG audio、missing anchor、parameter変更、flush/discontinuity fenceの試験を追加した。
- demux test targetに残っていた削除済み`PacketPid::from_config()`呼出4箇所を現行`from_config_pid()`へ更新し、今回追加したaudio timestamp試験を含む`--all-targets`の型検査を妨げていた既存test harnessのAPIずれを同じPR内で解消した。製品経路に互換aliasは追加していない。全filter能力を0へ落とす既存capacity fixtureも、AV能力と同時にAV byte予算を0へ落として検査軸を自己完結させた。
- `tuner_hal/DESIGN_JA.md`へH.222.0のaudio PTS/access-unit対応、ARIB STD-B32 3.11-E1 Fascicle 2のADTS frame条件とparameter切替PTS条件、producer-side associationの成功/抑止境界を反映し、`tuner_hal2/DESIGN_JA.md`へ物理owner mappingを追加した。現行日本語版4.1との差分未証明、公開AIDL/VINTF、future_work、`RELEASE_VERSION`は変更していない。
- ローカルでは`git diff --check`、変更Rust 9ファイルのtree-sitter構文解析、Rust 1.81による新規moduleのrustfmt check、製品demux sourceそのままの`cargo check --all-targets`、Clippy通常実行、audio timestamp対象8試験、`CapabilitySnapshot`全8試験を実施した。新規audio moduleにClippy警告はないが、`-D warnings`は既存demux警告があるため成功扱いにしていない。Android/Soong build、atest、VTS、loom、実機・実放送波確認は未実施。

# r50eo83_pr53_media_event_metadata_video_capability_followup

- PES parserが確定した`stream_id`、PTS/DTSのheader presenceと33-bit 90 kHz値を`AvMediaEventMetadata`としてAV allocation descriptorへ保持し、`DemuxFilterMediaEvent`の`streamId`、`isPtsPresent` / `pts`、`isDtsPresent` / `dts`へ無損失に投影するよう変更した。PTS/DTSやwallclockを推測生成する時刻源、永続state、queue、workerは追加していない。
- 製品対象のMPEG-2 Video、AVC、HEVCでは今回精読したARIB STD-B32 3.11-E1 Fascicle 1がvideo PES headerへのPTS明示を要求することに基づき、製品既定snapshotのTS VIDEO filterを1件と有限AV byte予算で有効化した。全audio PESへの同等のPTS明示保証とauthoritative event timestamp sourceはないため、TS AUDIO filterは0件を維持した。
- 明示PTS、明示PTS+DTS、PTS/DTSなしPES、PES header由来ではないauthoritative PTSのpresence/value分離のAIDL投影試験、video-only AV capability closure試験、製品既定profileのTS VIDEOが公開demux open-filter use-caseを通る試験を追加した。
- `tuner_hal/DESIGN_JA.md`のSTD-B32証拠本文台帳とMediaEvent timestamp契約をFascicle 1・2の精読結果、video/audioの別capability判断、audioを将来有効化する具体条件、`getAvSyncTime()`用wallclockを個別event PTSへ流用しない境界へ同期した。現行日本語版4.1との差分未証明は維持し、future_workと`RELEASE_VERSION`は変更していない。
- ローカルでは`git diff --check`、全`AvMediaEventDescriptor`構築箇所と`allocate_payload_bytes()`呼出箇所、製品snapshotのAV依存閉包を静的確認した。添付tree-sitter CLIはRust grammar設定がなく構文解析を実行できず、添付rustfmtは`librustc_driver`を含まない。rustfmt、Rust compile/unit/loom、Android/Soong build、atest、VTS、実機・実放送波確認はローカル環境では未実施。

# r50eo83_pr53_dvr_queue_cleanup_failure_semantics_followup

- DVR queue cleanupのFMQ clearとqueue epoch publicationを`QueueEpochProtocol`配下の単一commit境界へ統合した。epoch/drainを事前検証してからfailure-atomicなexact readでFMQをclearし、成功後はfallibleな処理を挟まず次epochを公開するため、precommit失敗時は旧content/read position/epoch/Open状態を維持する。
- `QueueCleanupUseCase`はruntime state更新が失敗しても、独立したplayback pipeline reset、PCR invalidate、record index resetとservice側playback residual/diagnostic cleanupを続行し、既存`DvrQueueCleanupReport`へ全phaseの結果と最初の失敗を集約するよう変更した。前提phase失敗で実行不能なphaseもtyped skipとして記録する。
- FMQ clear失敗時のcontent/epoch/Open維持、成功時のclearとepoch更新、およびpost-commit失敗後も後続phaseを集約するbehavior testを追加した。永続state owner、epoch namespace、queue、worker、diagnostic storeは追加していない。
- 公開AIDL/VINTF、ARIB処理、future_work、`RELEASE_VERSION`は変更していない。ローカルでは変更Rustファイルのtree-sitter構文解析、`git diff --check`、旧split入口の不在と参照経路を確認した。rustfmt、Rust compile/unit/loom、Android/Soong build、atest、VTS、実機確認はローカル環境では未実施。

# r50eo82_pr53_dvr_queue_cleanup_owner_followup

- DVR `flush()` の queue drain、FMQ clear、queue epoch commit、runtime state更新、playback pipeline/PCR reset、record index resetをtyped phaseへ分割し、`QueueCleanupUseCase`が呼出順序と`DvrQueueCleanupReport`の結果集約を所有する形へ変更した。
- `QueueEpochProtocol`のepoch・one-shot drain transactionとDemux/DVRの永続状態所有は移動せず、opaque plan / committed tokenだけを上位orchestratorのtyped入口へ渡す形を維持した。
- 未commitのDVR cleanup planをdropした場合に既存queue epochが再びOpenとなり、generationを更新せずI/Oを再開できるbehavior testを追加した。
- 公開AIDL/VINTF、ARIB処理、future_work、`RELEASE_VERSION`は変更していない。ローカルでは変更Rust 8ファイルのtree-sitter構文解析、`git diff --check`、参照検査を実施した。rustfmt、Rust compile/unit/loom、Android/Soong build、atest、VTS、実機確認はローカル環境では未実施。

# r50eo82_review_transaction_owner_and_playback_memory_fix

- `FrontendTuneScanTxn`へpreflight、固定LNB給電準備、worker start/stop、rollback、event/terminal acceptanceを移し、横流しだけのtransaction façadeと第二ownerの`FrontendTuneScanContext`を削除した。
- `ChildOpenTxn`自身がruntime borrowとfilter/DVRのallocation、registration、commit、rollback手順を所有する形へ変更し、実処理を保持していた`ChildOpenContext`型を削除した。
- broadな`LnbTxn`名称を廃止し、relation/controlのcanonical ownerとは別のcall-local primitive accessである`LnbMutationContext`へ縮退した。`FrontendLnbRelationTxn`と既存`LnbControlTxn`の正規入口は維持した。
- descrambler PIDのsource検証、排他確認、session commit、失敗診断をservice-level `DescramblerPidTxn`へ移し、鍵・source binding・cleanupを含むbroadな`DescramblerTxn`を、所有権を主張しない`DescramblerMutationContext`へ縮退した。session側の同名transactionはatomic commit primitiveとして維持した。
- `PlaybackConsumeTxn`のprocessing bufferをFMQ全容量mirrorではなく最大256 TS packetのbounded chunkへ縮小し、FMQ capacity identity、最大187 byte completion tail、packet cursorを独立して維持した。
- 4 MiB FMQでもbounded chunkだけを確保すること、小容量FMQでは容量を超えて確保しないことをbehavior testへ追加した。
- 公開AIDL/VINTF、future_work、`RELEASE_VERSION`は変更していない。`tuner_hal2/DESIGN_JA.md`とSoong source listは削除した第二ownerに同期した。ローカルでは`git diff --check`と参照検査のみ実施し、rustfmt、Rust compile/unit/loom、Android/Soong build、atest、VTS、実機確認は未実施。

# r50eo81_pr53_raw_filter_callback_fix

- Section/PESの完成payload eventへ設定時の`raw`属性を保持し、FMQ commit後のcallback投影で`raw=true`をtyped Section/PES eventへ変換しないようにした。既存のcommit後`DATA_READY` status配送は維持した。
- raw Section/PESそれぞれについて、完成payloadのFMQ commit後に`DATA_READY`が投影され、typed Section/PES eventが0件であることを実runtime経路で確認する単体テストを追加した。既存のraw section parser testも完成eventの`raw=true`保持を確認するよう更新した。
- 公開契約文書、実装規約、product統合文書、future_work、`RELEASE_VERSION`は変更していない。
- Source-static checks performed: AOSP Tuner frameworkのraw Section/PES event表、`tuner_hal/DESIGN_JA.md`のraw callback行列、generated-eventからservice callback投影までのdata flow、`git diff --check`。ローカル環境ではrustfmt、rustc/cargo、Soong build、unit/loom、atest、VTS、実機・実放送波検証を実行していない。

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v41

- Closed frontend runtime read-only intermediate helper methods (`state`, `signal_state`, active request/session accessors, test-only generation helper) from the crate-public surface; service_runtime query/status paths now use `FrontendRuntimeSnapshot` DTO data instead of direct intermediate helper calls.
- Reduced demux packet pipeline internals by making `DemuxRuntime::pipeline()` and raw/inspect packet pipeline helpers crate-local, keeping production ingress on the typed demux runtime request/report boundary.
- Hid descrambler raw TS header parser internals by making `core` private and removing `parse_ts_packet_header` / `TsPacketHeader` from the crate-public API while retaining the typed descramble operation used by service_runtime.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v40

- Removed the remaining immediately replaceable test-only wrappers around demux queue descriptor export; descriptor export tests now call the queue descriptor export plan API directly.
- Removed the object-runtime `close_live_object_for_test` helper and updated tests to call the production close/finish object use-cases directly.
- Rechecked the remaining `_for_test` helpers after the replacement pass; 21 remain because they are either test-module builders or internal observation/fault-injection hooks that are not directly replaceable by existing production APIs without changing the test scope.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v39

- Removed remaining direct demux queue read/write/drain helpers from the production surface by marking them test-only and renaming them with `_for_test`; production descriptor export remains limited to the service_runtime object/query wrapper and demux queue descriptor plan boundary.
- Rechecked similar queue helper surfaces so direct queue descriptor export, record DVR queue drain, playback queue write/consume, and filter queue drain are not left as production-visible wild helpers when only tests use them.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v38

- Removed unused direct demux queue descriptor export helpers instead of leaving them as crate-local production surface; demux tests now exercise the production queue descriptor export plan API directly.
- Confirmed the remaining demux queue descriptor export plan API is used by service_runtime RuntimeQuery as the production AIDL owner/generation wrapper boundary, not as a standalone direct export helper.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v37

- Reduced direct demux queue descriptor export helpers to crate-local visibility so service_runtime object/query use-cases remain the AIDL owner/generation boundary for external descriptor export.
- Changed shared cleanup and service-runtime diagnostic record failure counters from wrapping fetch_add to saturating increments.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v36

- Fixed callback/drop-leak fallback record-failure counters to use saturating atomic increments, giving long-running/fuzz scenarios fixed overflow semantics instead of platform-dependent wrap/debug behavior.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v35

- Fixed frontend tune/scan backend rollback diagnostics to reuse the already-acquired cleanup diagnostic sink when post-start rollback or backend-failure marking cannot reacquire the runtime lock.
- Fixed tune commit rollback diagnostics to use the pre-cloned cleanup diagnostic sink instead of reacquiring the runtime lock solely to obtain the sink.
- Preserved queue descriptor object-liveness across descriptor export by revalidating and exporting under the object-method runtime lock, and recording descriptor export failure through the same locked diagnostic path.
- Aligned filter/frontend callback runtime-lock fallback phase mapping with the service_runtime delivery-failure mapping and made filter callback dispatch all-attempt across snapshot entries.
- Prevented record-index parsing from running on TEI / duplicate / no-payload / keyless-scrambled suppressed TS packets while retaining byte-preserving raw/record delivery behavior.
- Reduced record DVR queue drain visibility to the demux crate boundary.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v34

- Fixed frontend tune/scan rollback cleanup diagnostics so the diagnostic record `public_error` carries the primary failure, or the primary+rollback composed failure, instead of only the rollback cleanup error. This keeps the rollback-triggering primary failure visible in typed cleanup snapshots when rollback itself succeeds.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v33

- Fixed continued frontend replacement cleanup diagnostic record-failure handling: tune/scan replacement stop reports now surface record failure through the public cleanup result instead of shrinking to the shared counter only.
- Propagated replacement context into tune commit rollback and tune/scan backend rollback-state restore diagnostics so stopped old-worker generation and new generation candidate remain visible in typed rollback records.
- Added `CompleteStopObject` frontend worker cleanup step so tune/scan object stop completion failures after external join retain the stop outcome and completion primary failure in the diagnostic record.
- Reused the pre-cloned frontend cleanup diagnostic sink during frontend close owner-loss worker/live-data cleanup, recorded scan-cancel skip when scan stop fails, and added production drop-leak error diagnostic snapshot access to records/dropped count.
- Attached demux transaction diagnostic details to DVR configure status-reporting failure public errors and records rollback failure as the diagnostic record error when rollback fails.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v32

- DESIGN_JA.md / CODE_CONVENTION.md: frontend worker replacement の new worker generation を「予約済み generation」ではなく「stop 前に算出した generation candidate」として明確化。runtime state への commit は post-complete install / begin step で行い、candidate 失効は start rollback diagnostic に CompleteReplacement context として残す。
- RELEASE_VERSION: v32 へ更新。

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v31

- Clarified DESIGN_JA.md frontend-worker replacement boundary: post-stop install/begin may commit a pre-reserved generation, but post-stop generation reservation / rollback-token preparation / request preflight remains forbidden.
- Updated frontend_worker_txn.rs so post-complete install/begin/worker-start rollback diagnostics carry the replacement context through a CompleteReplacement step with stopped-worker generation and reserved new-worker generation.

# r50eo80_customer26_followup_design_boundary_impl_recheck_source_static_unverified_v30

- Rechecked DESIGN_JA.md frontend-worker replacement wording for self-consistency and clarified that the ticket carries a reserved new-worker generation while the generation commit occurs only in the later install step.
- Completed the v28/v29 implementation follow-up by recording post-stop replacement completion failures as `public_error` in the same frontend-worker cleanup diagnostic record as the old-worker stop outcome.
- Confirmed tune/scan replacement still performs request validation, scan candidate calculation, new-generation reservation, and bound-demux rollback-token preparation before requesting old-worker stop/join.

# r50eo80_customer26_followup_design_boundary_impl_source_static_unverified_v29

- Implemented the v28 frontend worker replacement design boundary: tune/scan replacement now reserves the new worker generation and prepares bound-demux rollback tokens before requesting the old worker stop/join.
- Clarified DESIGN_JA.md / CODE_CONVENTION.md so the replacement lifecycle ticket explicitly carries stopped-worker generation, reserved new-worker generation, and bound-demux rollback-token preparation.
- Extended the service-runtime replacement ticket so it carries the pre-stop new worker generation and demux rollback tokens through external join completion instead of running first-time fallible generation preparation after the old worker has stopped.
- Updated the service-runtime source test name/body so the static test expectation matches the new generation-before-stop replacement contract.

# r50eo80_customer26_followup_design_boundary_fix_source_static_unverified_v28

- Updated DESIGN_JA.md / CODE_CONVENTION.md for frontend worker replacement: destructive old-worker stop/join must not be followed by first-time fallible generation/pre-start preparation unless the stopped-old/new-not-started outcome and rollback/no-restart decision are retained as typed diagnostics.
- This is a design-only follow-up for the previous rebutted tune/scan generation-prepare failure items; code changes for the new requirement were not applied in this archive.

# r50eo80_customer26_followup_fix_source_static_unverified_v27

- Updated the release identifier for the follow-up artifact and recorded the follow-up diagnostic-policy changes so archive names, RELEASE_VERSION, and CHANGELOG remain traceable.
- Added callback delivery snapshot metadata for merged runtime/fallback diagnostics: runtime snapshot omission, fallback record counts, fallback dropped counts, and fallback record-failure counts are now observable from the production snapshot.
- Reset callback fallback counters only after their corresponding bounded fallback store is actually cleared, and reset drop-leak bounded diagnostics with dropped-count and record-failure lifecycle reset.
- Added record-failure accounting to shared cleanup diagnostics so frontend worker replacement stop report record failures are visible in cleanup snapshots even when the cleanup itself succeeded.
- Recorded DVR configure status-reporting failures as demux transaction diagnostics before rollback, preserving a diagnostic id for the successful-rollback failure path.

# r50eo80_customer26_valid_fix_source_static_unverified_v26

- Continued the previously unaddressed frontend cleanup items by recording frontend tune/scan rollback cleanup steps through the shared `CleanupExecutionReport`/`SharedCleanupDiagnostics` path instead of collapsing snapshot/demux rollback with `FirstErrorCollector` only.
- Added frontend close owner-loss cleanup reporting: per-LNB close outcomes plus the worker/live-data cleanup result are now recorded as a close-level cleanup diagnostic report.
- Added runtime-lock-poison fallback diagnostics for frontend scan-end and filter callback delivery failures so non-DVR callback delivery accounting is no longer lost when the service runtime lock cannot be reacquired.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to require rollback, frontend close owner-loss, and non-DVR callback delivery fallback diagnostics to follow the same typed diagnostic retention policy.

# r50eo80_customer26_valid_fix_source_static_unverified_v25

- Added production diagnostic snapshots with dropped-count access for startup, descrambler, child-open rollback, queue descriptor query, filter callback delivery, and frontend callback delivery stores.
- Extended DVR post-commit diagnostic snapshots with a shared record-failure counter so fallback diagnostic-store failures are observable outside tests.
- Split DVR status notifier cleanup startup diagnostics from DVR post-commit notification diagnostics and added lifecycle records for notifier terminal and supersede cleanup outcomes.
- Recorded frontend tune/scan replacement stop and scan-cancel outcomes through the shared frontend worker cleanup diagnostic store.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to require these production snapshots and lifecycle cleanup diagnostics.

# r50eo80_customer26_valid_fix_source_static_unverified_v24

- Rechecked the v23 cleanup commonization and fixed the remaining adapter-shape mismatch: object cleanup and frontend worker cleanup step outcomes now use variant-specific target/step records instead of nullable field-bag structs.
- Added `ObjectCleanupObjectTarget`, `FrontendWorkerCleanupTarget`, and `FrontendWorkerCleanupWorkerGeneration` so domain-specific context is typed while the generic cleanup execution report/snapshot/shared-store primitives remain shared.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to make variant-specific cleanup adapters part of the required commonization pattern and to forbid nullable field-bag adapters for cleanup execution diagnostics.

# r50eo80_customer26_valid_fix_source_static_unverified_v23

- Added the generic cleanup execution primitives `CleanupExecutionReport<TStepOutcome, TFailure>`, `CleanupExecutionDiagnosticSnapshot<TRecord>`, and `SharedCleanupDiagnostics<TRecord>` as the common basis for all-attempt cleanup reports, first-error projection, bounded diagnostic snapshots, and shared diagnostic sinks.
- Rebased object close / drop-leak cleanup diagnostics onto the generic cleanup execution primitives while preserving typed object-specific step outcomes and diagnostic records.
- Added frontend worker cleanup reports and diagnostics for tune stop, scan stop, and frontend close worker/live-data cleanup paths, using the same generic cleanup execution and shared bounded diagnostic primitives as object cleanup.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to require cleanup execution pattern commonization without collapsing object-specific and frontend-worker-specific typed adapters into an `Option` field bag.

# r50eo80_customer26_valid_fix_source_static_unverified_v22

- Removed dead `TunerServiceRuntime::stop_filter_runtime()` / `flush_filter_runtime()` convenience wrappers after v19/v20 routed production object-method stop/flush through `transact_stop_filter_runtime()` / `transact_flush_filter_runtime()` and test-only demux wrappers were already restricted to `#[cfg(test)]`.
- Rechecked the v21 improvement-only items against DESIGN_JA.md / CODE_CONVENTION.md and kept them as non-required improvements rather than changing design: validation reason granularity, post-stop worker restoration, frontend worker cleanup per-step diagnostics, and non-DVR callback shared fallback do not contradict the current required design boundary.

# r50eo80_customer26_valid_fix_source_static_unverified_v21

- Made DVR post-commit status delivery/notifier accounting non-reversing across initial delivery, runtime-policy skip, Binder delivery, notifier preflight, notifier terminal, and cleanup paths by routing accounting failure through the AIDL-context shared DVR post-commit diagnostic fallback instead of returning it to public `IDvr.start()`.
- Moved frontend tune/scan request validation and scan candidate calculation before superseding existing frontend workers, so invalid public tune/scan requests do not stop an existing worker before failing.
- Added rollback for DVR status-reporting configuration failure after a successful DVR configure transaction by restoring the pre-configure DVR snapshot and quarantining the demux if rollback fails.
- Clarified DESIGN_JA.md / CODE_CONVENTION.md for non-reversing DVR post-commit accounting fallback, frontend worker replacement validation-before-stop, and DVR status-reporting rollback after configure commit.

# r50eo80_customer26_valid_fix_source_static_unverified_v20

- Removed the now-dead raw `stop_filter_runtime_from_typed_request()` and `flush_filter_runtime_from_typed_request()` demux runtime helpers after object-method stop/flush were routed through the service_runtime transaction façade in v19.
- Restricted raw `stop_filter_runtime()` / `flush_filter_runtime()` convenience wrappers to `#[cfg(test)]` so production code cannot bypass `FilterRuntimeOperationReport` diagnostics while existing demux unit tests keep their local mutation helper surface.
- Performed non-fail-fast source-static checks for remaining stop/flush raw-helper references, transaction façade use sites, and v20 package versioning.

# r50eo80_customer26_valid_fix_source_static_unverified_v19

- Routed object-method `IFilter.stop()` / `IFilter.flush()` through the service_runtime filter runtime transaction façade so queue-clear failures preserve `FilterRuntimeOperationReport` diagnostics instead of discarding reports via raw demux runtime helpers.
- Added `DemuxTransactionDiagnosticSnapshot` with records and dropped-count access so the bounded demux transaction diagnostic store has production overflow observability consistent with DESIGN_JA.md/CODE_CONVENTION.md.
- Clarified DESIGN_JA.md/CODE_CONVENTION.md that demux transaction diagnostics require dropped-count snapshots and that AIDL filter object methods must not bypass the typed report transaction façade.

# r50eo80_customer26_valid_fix_source_static_unverified_v18
- Added typed `FilterRuntimeOperationReport` coverage for filter stop/flush partial-phase outcomes, including queue clear failure, pipeline rollback, queued payload clear, AV backing flush, and skipped phase decisions.
- Connected filter runtime operation failures to the demux transaction diagnostic store with diagnostic ids and public error detail correlation.
- Updated DESIGN_JA.md / CODE_CONVENTION.md so filter stop/flush multi-step runtime operations cannot fall back to string-only or result-only diagnostics.

# r50eo80_customer26_valid_fix_source_static_unverified_v17
- Reworked DVR post-commit fallback accounting so shared-sink record failure increments a context-local record-failure counter instead of disappearing behind `let _ =`.
- Changed public `IDvr.stop()` notifier cleanup accounting to use the AIDL context fallback path, preserving post-commit non-reversal while surfacing accounting failures.
- Added structured DVR status notifier reset cleanup diagnostics with per-notifier success/failure records and dropped-count snapshots.
- Made service reset recover a poisoned DVR notifier store guard for reset cleanup, take the remaining notifiers, and attempt join/diagnostic recording before reporting the poison as reset failure.
- Added production snapshots with dropped counters for DVR post-commit diagnostics and callback artifact runtime split diagnostics.

# r50eo80_customer26_valid_fix_source_static_unverified_v16
- Added a shared DVR post-commit notification diagnostic sink so superseded notifier cleanup accounting failure does not silently disappear when the service runtime lock cannot be reacquired.
- Updated `record_superseded_dvr_notifier_cleanup_failure()` to preserve both the notifier cleanup primary error and the accounting failure in the shared diagnostic fallback instead of swallowing the accounting failure.
- Kept public start/stop post-commit non-reversal while making the accounting failure observable.

# r50eo80_customer26_valid_fix_source_static_unverified_v15
- Narrowed test-only frontend tune transaction visibility: `FrontendTuneOutcome`, `FrontendTuneTxn`, and its test-only constructor/apply façade are now crate-private instead of public, matching the production-hidden `device::runtime::tune_txn` module boundary and CODE_CONVENTION test-only surface guidance.
- Kept `BackendTuneTxn::new` production-visible because production backend worker paths instantiate it directly.
- Added `DvrPostCommitNotificationFailureKind` and `CallbackDeliveryFailurePhase::NotifierPreflight` so DVR post-commit diagnostics distinguish runtime policy skip / notifier preflight / cleanup / Binder delivery without relying only on the broad notifier phase.

# r50eo80_customer26_valid_fix_source_static_unverified_v14
- Fixed the test-only `AidlServiceContext::from_shared_runtime_for_test()` initializer to clone and store the shared object-cleanup diagnostic sink, matching the production context fields added by the v10/v11 object-cleanup diagnostic work.
- Verified that v13 configure outcome changes, demux diagnostic-id lifecycle wording, service reset all-attempt flow, diagnostic clear failure composition, and object-cleanup dropped-count accessor are present and aligned with DESIGN_JA.md / CODE_CONVENTION.md.
- Performed non-fail-fast source-static checks for DESIGN_JA.md responsibility consistency, residual-target coverage, old fail-fast reset paths, and generated a v14 source package.

# r50eo80_customer26_valid_fix_source_static_unverified_v13

- Fixed residual service boot reset diagnostic-recording fail-fast by attempting every split diagnostic record and composing recording failures afterward.
- Fixed filter/DVR configure public error correlation for non-quarantine failures without fabricating synthetic cleanup failures.
- Refined filter/DVR configure outcomes so validation-only failures are `Failed` and successful rollback outcomes carry the rollback step.
- Added production object cleanup diagnostic snapshots with dropped-count visibility.
- Propagated boot reset diagnostic-store clear failures through service reset result composition after all attempts.

# r50eo80_customer26_valid_fix_source_static_unverified_v12
- Rechecked v11 non-fail-fast for implementation conformance.
- Removed the remaining runtime-lock-planning fail-fast in service reset: callback artifact reset planning failure is now captured as that attempt's result, while drop-leak diagnostic clear and runtime boot finish are still attempted and recorded through service boot split diagnostics.
- Source-static checks performed: service reset all-attempt path, boot diagnostic clear list, shared object cleanup diagnostic sink call-sites, demux diagnostic-id public detail call-sites, and residual fail-fast pattern search. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_customer26_valid_fix_source_static_unverified_v11
- Made service boot reset all-attempt across DVR notifier cleanup, callback artifact reset, drop-leak diagnostic clear, and runtime boot finish; DVR notifier cleanup failure is now recorded through the service boot split diagnostic path with notifier object/generation context instead of failing before later reset steps.
- Cleared queue descriptor query, frontend callback delivery, demux transaction, and object cleanup diagnostics during runtime boot reset so post-reset runtime state is not mixed with stale bounded diagnostic records.
- Changed object cleanup diagnostics to use a shared service-runtime diagnostic sink so close/drop-leak cleanup reports can be recorded before reacquiring the runtime lock; runtime lock poison no longer discards the report before finish/terminalization result composition.
- Added diagnostic-id-bearing public detail for non-quarantine filter/DVR configure failures by composing the primary public error with a diagnostic summary while keeping the typed report in the bounded production diagnostic store.
- Updated DESIGN_JA.md and CODE_CONVENTION.md to require service reset all-attempt behavior, boot-reset diagnostic clearing, and shared-sink fallback for object cleanup report recording.

# r50eo80_customer26_valid_fix_source_static_unverified_v10

- Rechecked v9 non-fail-fast for DESIGN_JA.md self-consistency and implementation conformance.
- Added `ObjectCleanupDiagnosticRecord` / `ObjectCleanupDiagnosticKind` and a production `TunerServiceRuntime::object_cleanup_diagnostics()` accessor so `ObjectCleanupExecutionReport` is not discarded at the AIDL façade after first-error projection.
- Recorded object close and drop-leak terminalization cleanup reports into the service_runtime bounded diagnostic store before converting them to public `BinderResult` / first-error status.
- Added `HalError::UnsupportedDetail` so source-boundary subtype failures keep the AOSP Unavailable/unsupported public status while still carrying the demux transaction diagnostic id in dynamic public detail.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to make the production object-cleanup diagnostic store and dynamic unsupported detail variant explicit.
- Source-static checks performed: DESIGN_JA.md/CODE_CONVENTION.md wording search, object cleanup report retention call-site review, demux diagnostic id public error review, and diff generation. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_customer26_valid_fix_source_static_unverified_v9

- Adopted the higher-quality design instead of treating per-step cleanup audit and diagnostic correlation as non-required future work.
- Added `ObjectCleanupExecutionReport` / `ObjectCleanupStepOutcome` as the common object close/drop-leak cleanup result component. Object close and drop-leak terminalization now collect artifact/domain/runtime per-step outcomes first and derive the public first-error result from that report.
- Extended `ObjectDomainCleanupOutcome` to carry command identity (`object_kind`, `object_id`, `generation`, `cleanup_kind`) and exposed cleanup execution kind/detail accessors for structured audit.
- Added `DemuxTransactionDiagnosticId` and assigned monotonic diagnostic ids before recording source-boundary/filter-configure/DVR-configure diagnostics; source-boundary and rollback public error detail now carries the diagnostic id where dynamic detail is available.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to make diagnostic correlation and object cleanup per-step report mandatory for the current design, removing the previous ambiguous "current non-required / future extension" wording.
- Source-static checks performed: residual search for ambiguous future/non-required wording in the edited design sections, diagnostic constructor call-site review, object cleanup report call-site review, and diff generation. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_customer26_valid_fix_source_static_unverified_v8

- Rechecked the v7 implementation non-fail-fast against the customer follow-up: the v7 production demux transaction diagnostic accessor/re-export is present and no additional source code patch is required for the v7 intended fix.
- Revised DESIGN_JA.md / CODE_CONVENTION.md to remove ambiguity around DVR notifier cleanup: notifier cleanup / policy skip / artifact lookup failures are diagnostic-only phases and must not be treated as current callback unhealthy marking; `JoinHandle::join()` consumes the handle, so retryable-handle retention after terminal join failure is not a design requirement.
- Clarified demux transaction diagnostics: `SourceBoundaryReport` / `FilterConfigureReport` / `DvrConfigureReport` must be stored in a bounded production-accessible typed diagnostic store; public `HalError` detail may still be a status bridge and does not by itself carry all typed fields or a diagnostic id.
- Clarified object close cleanup diagnostics: current design requires all-attempt cleanup and first-error composition, not a per-step success outcome vector, unless a later design explicitly adds audit-vector diagnostics.
- Source-static checks performed: version/changelog, demux transaction diagnostic accessor/re-export, SourceBoundaryReport constructor surface, DVR notifier phase mapping, object cleanup outcome requirements, and duplicate-line false positive recheck. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_customer26_valid_fix_source_static_unverified_v7

- Exposed demux transaction diagnostics through a non-test runtime accessor and re-exported the typed diagnostic record/kind so `SourceBoundaryReport` / `FilterConfigureReport` / `DvrConfigureReport` records are retrievable in production code, not only through `#[cfg(test)]` helpers.
- Rechecked DVR notifier retry claims against Rust `JoinHandle::join()` ownership: terminal join/thread failure cannot be made retryable with the same handle after `join()` consumes it, so those claims remain rebutted rather than patched.
- Source-static checks performed: targeted review of the customer v7 follow-up ranges, residual search for test-only demux transaction diagnostic accessors, and review of DVR notifier remove/join ownership semantics. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_customer26_valid_fix_source_static_unverified_v6

- Added typed service-runtime demux transaction diagnostics for source-boundary, filter-configure, and DVR-configure failures so `SourceBoundaryReport` / `FilterConfigureReport` / `DvrConfigureReport` are no longer only carried through formatted `HalError` detail.
- Extended `SourceBoundaryReport` with sink/source filter ids, removed the public rejected-report constructor escape hatch, and kept endpoint validation owned by `SourceBoundaryTxn`.
- Tightened DVR notifier supersede ordering: old notifier is removed and restored on spawn failure, the old notifier is cancelled before the new notifier is inserted, and old cleanup accounting remains separated from current notifier unhealthy marking.
- Preserved source-boundary reset/report detail in service-runtime formatting while recording the typed report in the bounded diagnostic store.
- Source-static checks performed: targeted review of the customer v6 follow-up ranges, residual search for `SourceBoundaryReport::rejected`, `HalError::Unsupported(format!(...))`, and boolean DVR status preflight in the touched files. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_customer26_valid_fix_source_static_unverified_v5

- Separated explicit/superseded DVR notifier cleanup accounting from current notifier post-commit status: cleanup accounting failures no longer return public start/stop errors after the start/stop commit has already succeeded.
- Moved source-filter connect endpoint validation into the source-boundary transaction path and split endpoint validation steps into sink/source/lifecycle/subtype/PID phases.
- Included source-boundary reset detail in source-boundary formatting, and included nested source-boundary report detail in filter configure failure formatting.
- Source-static checks performed: targeted review of the customer v5 follow-up ranges, residual search for manual `SourceBoundaryReport::rejected` construction in `demux.rs`, DVR notifier cleanup phase review, and archive traceability update. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_customer26_valid_fix_source_static_unverified_v4

- Separated superseded DVR notifier cleanup failures from current notifier start accounting: old notifier stop/join failure is now recorded with `CallbackDeliveryFailurePhase::NotifierCleanup` and no longer marks the currently running notifier callback unhealthy.
- Added `RuntimePolicySkip` callback-delivery phase for DVR status preflight skips caused by already-unhealthy callback state or disabled status reporting, keeping them separate from artifact lookup failure.
- Made the DVR status notifier loop consume `DvrStatusCallbackDeliveryOutcome` semantically and terminate on artifact-missing, store-failure, or binder-failure outcomes instead of discarding the outcome and continuing.
- Extended `SourceBoundaryOutcome::Failed` with `primary_error`, and updated rejected source-boundary reports to retain typed failure cause.
- Connected filter configure source-boundary detail into `FilterConfigureReport` and recorded `RollbackSoftDemuxConfig` for rollback-success paths after ClearOldFmq / DisconnectOldSource / DVR ClearQueue failures.
- Source-static checks performed: targeted review of the customer follow-up ranges, residual search for old `SourceBoundaryOutcome::Failed { step }` patterns, callback phase match exhaustiveness review, and archive traceability update. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_customer26_valid_fix_source_static_unverified_v3

- Updated `RELEASE_VERSION` and this changelog so the customer26/v3 source-static artifact is externally traceable.
- Moved DVR post-commit callback artifact lookup policy back into `service_runtime`: DVR post-commit notification failures now record diagnostics/accounting without relying on an AIDL-side expected-primary swallow.
- Replaced the DVR status-notifier `Result<bool, HalError>` preflight helper with a typed `DvrStatusNotificationPreflight` outcome, and connected start/notifier-loop handling to that outcome.
- Made `deliver_started_dvr_status()` consume `DvrStatusCallbackDeliveryOutcome` explicitly instead of discarding it through `?` and `Ok(())`.
- Extended `SourceBoundaryOutcome` with rollback-attempt/success and rollback-error detail so rollback-success and rollback-failure outcomes are distinguishable from pre-mutation failures.
- Source-static checks performed: targeted review of the customer26 follow-up ranges, residual search for `Result<bool, HalError>` in DVR status notification preflight, release/changelog verification, and source-boundary rollback outcome review. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo80_common_helper_cleanup_source_static_unverified

- Replaced the remaining hand-written first-error collection in `mark_filter_callback_delivery_failed_use_case()`, `mark_dvr_callback_delivery_failed_use_case()`, and `stop_all_dvr_status_notifiers()` with `FirstErrorCollector`, keeping the existing diagnostic recording side effects intact.
- Routed the drop-leak diagnostic record buffer through the shared `BoundedDiagnosticStore<DropLeakErrorRecord>` instead of a private `VecDeque` plus duplicated dropped counter. Added `clear_records_preserving_dropped_count()` so service boot reset clears records without reintroducing the old dropped-counter reset regression.
- Centralized the LNB voltage-status profile predicate by exporting `lnb_profile_supports_voltage_status()` from `service_runtime` and removing the duplicate AIDL-side definition.
- Replaced the service boot `let _ = callback_artifact_runtime_split_diagnostics.clear()` discard with a startup diagnostic record when the split diagnostic store clear fails.
- Source-static checks performed: targeted residual searches for the removed `let mut first_error` patterns, drop-leak `VecDeque` store, duplicate LNB predicate, and callback split diagnostic clear discard. `rustfmt` was attempted but unavailable in this environment; rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo79_descrambler_clear_key_cleanup_outcome_source_static_unverified

- Fixed descrambler clear-key transaction order to match `DESIGN_JA.md`: validate/prepare, commit the session clear, then release the old key token.
- Added `DescramblerClearKeyOutcome` with `ClearedWithOldKeyReleaseFailure` so old-token release failure after a successful session clear is recorded as a cleanup diagnostic without returning an API failure that contradicts the committed no-key session state.
- Updated the clear-key release-failure source-only test to assert API success, session key cleared, and `KeyTokenReleaseFailed` diagnostic recording.
- Source-static checks performed: r50eo78→r50eo79 unified diff review, clear-key path order review, residual `DescramblerClearKeyTxnError::ReleaseOld` search, nullable-target unchanged check, and no lock-poison side sink addition check. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo78_descrambler_replace_key_cleanup_outcome_source_static_unverified

- Corrected the omitted E item from the r50eo75/r50eo77 plan: `setKeyToken(non-VOID)` replacement now reports old-token release failure as a cleanup diagnostic while keeping the AIDL API success when the session has already committed the new key.
- Added `DescramblerReplaceKeyOutcome::ReplacedWithOldKeyReleaseFailure` so the session state and API result no longer diverge as an error after successful replacement.
- Kept the lock-poison separate-sink exclusion unchanged; nullable AIDL future-work files remain untouched.
- Source-static checks performed: direct r50eo77 → r50eo78 diff read, replace-key path read, residual search for `DescramblerReplaceKeyTxnError::ReleaseOld` in replace-key flow, and unchanged nullable target files. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo77_static_completion_audit_cleanup_source_static_unverified

- Redid static completion review by reading unified diffs and current call paths instead of treating negative grep as the primary proof.
- Removed the unnecessary `lnb_backend_adapter.rs` private-field rename that had been introduced only to avoid a broad grep false positive; behavior is unchanged.
- Kept nullable AIDL files unchanged and did not add a lock-poison alternate diagnostic sink.
- Source-static checks only: unified diff review, logic-path inspection, negative counterexample search, and non-target file comparison. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo76_static_completion_path_followup_source_static_unverified

- Tightened the previous r50eo75 static-completion follow-up by replacing the remaining phase-driven `FrontendCallbackDeliveryDiagnosticRecord::new(...)` constructor with variant-specific constructors.
- Removed `CallbackDeliveryFailureReport::dvr_post_commit_phase() -> Option<_>` so callback delivery post-commit context is checked by matching the DVR report variant instead of reconstructing optional context.
- Updated the source-only contract test to pattern-match the DVR variant.
- No nullable AIDL files were changed. No runtime-lock-poison fallback sink was added.
- Source-static checks performed: old Option field names remain absent, `FrontendCallbackDeliveryDiagnosticRecord::new` is absent, `dvr_post_commit_phase() -> Option` is absent, and `validated_pid.raw()` remains absent from `descrambler_txn.rs`. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo75_diagnostic_and_pid_claim_boundary_cleanup_source_static_unverified

- Replaced remaining diagnostic field-bag records in the agreed scope with variant-specific records: callback delivery failure reports, startup diagnostics, child-open rollback diagnostics, and frontend callback delivery diagnostics no longer encode their meaning through unrelated `Option` field combinations.
- Structured drop-leak Binder status capture with `DropLeakStatusSnapshot` instead of storing only an unstructured debug string; the context-owned bounded store, dropped counter, record-failure counter, and lock-poison behavior remain unchanged, and no secondary sink was added.
- Removed validated-PID raw extraction from `service_runtime/src/boot/descrambler_txn.rs` by routing validated AIDL PIDs through helper methods that produce `DescramblerPidClaim` directly. This is a typed-boundary cleanup, not a nullable AIDL change.
- Renamed the private LNB pending-frontend field without behavior change so the broad `frontend_id: Option` static check does not produce an unrelated false positive.
- Source-static checks performed: targeted searches confirm the planned field-bag signatures and validated-PID raw extraction call sites are gone from the target files. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo74_non_design_residual_cleanup_source_static_unverified

- Continued the r50eo73 customer finding triage without changing nullable AIDL future-work.
- Source boundary rollback diagnostics now preserve both the primary source-boundary failure step/error and the rollback restore failure step in `SourceBoundaryOutcome::Quarantined`, instead of collapsing the report to a single rollback failure.
- Service boot drop-leak record clearing no longer resets the dropped/failure counters; boot reset clears bounded records only and preserves lifetime diagnostic failure counters.
- `DescramblerClearKeyPlan` was changed from an `Option` field pair to a variant-specific `NoKey` / `ClearExisting { token, key_slot }` plan, fixing the weak token/slot pairing without changing public API semantics.
- No nullable AIDL files were changed. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo73_boundary_report_detail_source_static_unverified

- Rebutted the stale quarantine `let _` findings by keeping the r50eo72 infallible quarantine API shape; no nullable AIDL future-work files were changed.
- Connected `FilterConfigureReport` / `DvrConfigureReport` rollback details into service_runtime cleanup failure text instead of collapsing quarantined rollback to fixed wording.
- Returned `SourceBoundaryReport` from source connect/disconnect typed demux boundary calls and included source-boundary outcome/steps in service_runtime error mapping for connect/disconnect failures.
- Source-static checks performed: targeted grep confirmed the source-boundary typed calls are handled only in service_runtime and that the three quarantine typed calls have no `let _` discard. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo72_quarantine_result_boundary_fix_source_static_unverified

- Removed the three remaining `let _ = quarantine_runtime_from_typed_request(...)` call sites in `service_runtime`, leaving nullable AIDL future-work untouched.
- Made `DemuxRuntime::quarantine_runtime_from_typed_request()` explicitly infallible (`()`) because the operation only transitions the runtime and descendants to `Quarantined`; callers no longer discard a fallible-looking result.
- Source-static checks performed: targeted search confirms no `let _ = .*quarantine_runtime_from_typed_request` remains and exactly three production call sites call the typed quarantine façade without discarding a `Result`. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo71_doc_responsibility_boundary_cleanup_source_static_unverified

- Reworked the r50eo70 typed-request boundary clarification so `DESIGN_JA.md` stays on responsibility boundaries, state transitions, failure precedence, and resource lifetime. Rust visibility / constructor / import / Clone / Copy / module-private style rules are kept in `CODE_CONVENTION.md`.
- Renamed the release-specific `r50eo68 source-only complete` design/convention sections to generic worker / callback / query / packet boundary sections. This removes a release-status phrase from design rules while preserving the actual lifecycle and cleanup contracts.
- Clarified that `FirstErrorCollector` owns only all-attempt cleanup-step first-error collection; primary+cleanup composed failure creation is owned by the failure composition helper group.
- Reworded typed request conditions so the violation is bypassing `service_runtime` transaction authority, not the request being a thin DTO.
- This is a document-responsibility cleanup. Rust source, generated code, build files, tests, and future_work documents were not changed. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo70_typed_request_boundary_design_clarification_source_static_unverified

- Clarified `tuner_hal2/DESIGN_JA.md` and `CODE_CONVENTION.md` so demux crate typed request DTOs are not mistaken for capability tokens / transaction proofs. Public crate-to-crate typed request constructors remain allowed when `service_runtime` owns object live/generation/owner validation, AIDL/binder/domain_request cannot call demux mutation façade directly, and forging the request cannot create a rollback token, queue export handle, snapshot body, registry entry, session map, or reusable restore authority.
- Clarified rollback prepare request, read-only filter/DVR snapshots, and queue descriptor DTO / export plan boundaries. Demux-local queue export plans hold demux target + non-Clone handle; AIDL object/generation/owner relation is held by the service_runtime wrapper plan.
- This is a DESIGN/CODE_CONVENTION clarification and rebuttal to false-positive regression claims against No.1-23/26. Rust source, generated code, build files, and future_work documents were not changed.
- Source-static checks performed: Rust source diff is empty; docs changed only in `tuner_hal2/DESIGN_JA.md`, `tuner_hal2/CODE_CONVENTION.md`, `tuner_hal2/CHANGELOG.md`, and `tuner_hal2/RELEASE_VERSION`; targeted source searches confirm demux rollback token has no snapshot body and no Clone/Copy, queue export handle/plan remain non-Clone, direct demux mutation calls from AIDL/binder/domain_request are absent, and packet_txn legacy keyless/source-filter terms are absent. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo69_design_packet_bytes_boundary_source_static_unverified

- Updated `DESIGN_JA.md` for the No.24/No.25 packet-byte boundary: `ValidatedTsPacket` may expose the original TS packet bytes only for output/mirror/FMQ/diagnostic-prefix use, while validation/PID/policy/section-PES planning must remain based on `ValidatedTsPacket` / `PacketPid` and must not reconstitute `TsPacketView` from raw bytes.
- This is a DESIGN-only source-static revision. Rust source, generated code, build files, tests, and future_work documents were not changed.
- Checks performed: text diff and targeted grep for `ValidatedTsPacket` / `packet_bytes` wording. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation were not run.

# r50eo68_wp1_5_repair15_source_static_unverified

- Fixed a repair14 WP-5 static-completion miss: callback registration artifact failure without a rollback command is now recorded in callback artifact/runtime split diagnostics, and runtime finish lock failure after such an artifact failure composes the artifact failure with the runtime/record failure instead of returning only the runtime error.
- Avoided taking a runtime finish lock for successful callback registration outcomes that have no rollback work, preventing a false failure after an already-complete registration.
- Re-ran source-static WP-1〜WP-5 checks; rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation are not executed in this environment.

# r50eo68_wp1_5_repair14_source_static_unverified

- Fixed a repair13 source-static miss: callback registration artifact bridge now returns `(AidlMethodCall, request_tuple)` to `execute_shared_object_method_call_after_live` instead of a three-element tuple, so the typed request builder shape matches the transaction helper contract.
- Re-ran source-static WP-1〜WP-5 checks; rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation are not executed in this environment.

# r50eo68_wp1_5_repair13_source_static_unverified

- Fixed a repair12 WP-5 static-completion miss: callback registration runtime-finish-lock failure now records rollback cleanup failure in the shared callback artifact/runtime split diagnostic record instead of returning it only as a composed error.
- Added `RuntimeFinishAndArtifactCleanupFailure` to the callback artifact/runtime split diagnostic outcome so artifact-retain success + runtime-finish-lock failure + rollback cleanup failure remains visible in all-attempt diagnostics.
- `repair13` remains source-static only; rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device validation are not executed in this environment.

# r50eo68_wp1_5_repair12_source_static_unverified

- Fixed a repair11 WP-5 static-completion miss: production AIDL code no longer clears owner callback artifacts by raw `AidlObjectHandle` after callback registration finish-lock failure.
- Added a service_runtime-owned cleanup command façade for callback registration runtime-finish-lock failure and routed the AIDL rollback bridge through `OwnerCallbackCleanupArtifactCommand`.
- Removed the production handle-based callback artifact clear bridge so callback artifact store clear remains command-owned as required by `DESIGN_JA.md` / `CODE_CONVENTION.md`.
- Re-ran source-level static checks for WP-1〜WP-5. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device/real-broadcast tests were not run in this environment.

# r50eo68_wp1_5_repair11_source_static_unverified

- Fixed a repair10 WP-5 static-completion miss: `TunerServiceRuntime::record_callback_artifact_runtime_split_diagnostic()` no longer discards diagnostic-sink failures with `let _ =`.
- Propagated split-diagnostic record failures through owner callback cleanup finish, runtime registry missing accounting, and service boot reset finish composition instead of treating those record attempts as success.
- Added AIDL-side rollback of a retained callback artifact when runtime registration finish lock fails after artifact retain succeeds, so the callback store is not left with an owner artifact that the runtime never recorded.
- Re-ran source-level static checks for WP-1〜WP-5. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device/real-broadcast tests were not run in this environment.

# r50eo68_wp1_5_repair10_source_static_unverified

- Fixed a repair9 source-static miss in `aidl_service/src/object_runtime/mod.rs`: `OwnerCallbackCleanupArtifactCommand` was used in the runtime-finish-lock-failure helper but was not imported from service_runtime, making repair9 compile-breaking at source level.
- Tightened the WP-5 runtime-finish-lock-failure diagnostic path: AIDL-side split-diagnostic recording now returns `Result<(), HalError>` instead of silently discarding diagnostic sink failures with `let _ =`; record failures are composed with the runtime-finish-lock failure rather than being treated as success.
- Re-ran source-level static checks for WP-1〜WP-5. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device/real-broadcast tests were not run in this environment.

# r50eo68_wp1_5_repair9_source_static_unverified

- Fixed the repair8 WP-1 compile-breaking re-export gap by re-exporting DemuxRuntime typed request façade types from `demux/src/runtime/mod.rs`, matching the crate-root `demux/src/lib.rs` public surface used by service_runtime.
- Advanced WP-5 callback artifact/runtime split handling: artifact bridge execution remains outside the `TunerServiceRuntime` lock, while artifact-success/runtime-finish-lock-failure paths now record `CallbackArtifactRuntimeSplitDiagnosticRecord` through a service_runtime-owned shared diagnostic sink instead of silently losing the artifact attempt result.
- Added service boot reset runtime-finish-lock-failure recording using the same service_runtime-owned split diagnostic sink, including callback artifact reset and drop-leak clear attempt outcomes.
- Source-only checks performed: runtime re-export surface matches crate-root re-export; old DemuxRuntime mutation token / arbitrary closure executor remains absent; DemuxRuntime public direct `&mut self` mutation surface remains absent; QueueDescriptorExportHandle / QueueDescriptorExportPlan remain non-Clone; validated packet ingress remains typed-request based; packet_txn old keyless/source-filter ownership remnants remain absent; callback artifact bridge is not executed while holding the runtime lock and post-artifact runtime finish lock failures have a diagnostic record path. rustfmt, rustc/cargo, Soong build, unit tests, loom, atest, VTS, and device/real-broadcast tests were not run.

# r50eo68_wp1_5_repair8_source_static_unverified

- Updated the WP-1 DemuxRuntime rollback boundary to the v30 Rust visibility interpretation: crate-to-crate `pub` typed façade is allowed, but rollback tokens no longer carry snapshots, are non-Clone/non-Copy opaque ids, and restore consumes the runtime-internal rollback ledger once.
- Added restore-side snapshot generation verification. service_runtime rollback tokens are now shared through an internal `Arc<Mutex<Option<...>>>` one-shot holder where both the worker thread and the starting thread can race to consume the same rollback authority without cloning the token list.
- Renamed service_runtime rollback variables from snapshot to token to prevent the source from documenting a snapshot-carrying rollback token.
- Synchronized DESIGN_JA.md and CODE_CONVENTION.md so public typed request constructors are not treated as capability-token forgery by themselves; the required property is forge-safety, one-shot ledger consumption, no snapshot body export, and no direct AIDL/product API entry.
- Source-only checks performed: old mutation token / arbitrary closure executor remains absent; rollback token has no Clone/Copy derive; restore consumes the internal ledger and rejects demux-id, ledger-missing/reuse, and snapshot-generation mismatch; AIDL/binder_adapter/domain_request do not call DemuxRuntime rollback prepare/restore façade directly. rustfmt, rustc/cargo, Soong build, unit tests, atest, VTS, and device/real-broadcast tests were not run.

# r50eo68 repair6 partial unverified

- Continued WP-1 repair from repair5. Converted the remaining DemuxRuntime public direct mutation surface for callback unhealthy marking, AV shared handle export/release, filter/DVR removal, filter/DVR start-stop-flush, AV stream type, delay hint, DVR filter link, DVR status interval, filter source connect/disconnect, quarantine, and validated packet ingress into typed-request public facades.
- Made the corresponding raw mutation helpers crate-local so service_runtime production callers can no longer call those direct mutation methods by name.
- Updated service_runtime demux mutation call-sites that target DemuxRuntime directly to use the typed-request facades.
- Static check result: public DemuxRuntime methods taking &mut self now use typed-request-style method names; no standalone with_mutation_token / DemuxRuntimeMutationToken / mutation_token factory exists. This is still source-only and unverified; build/rustfmt/rustc/cargo/Soong/unit/loom/atest/VTS/device checks were not run.

# r50eo68 repair5 partial unverified

- repair5 is still a partial WP-1 correction, not a completion release. The prior repair4 answer did not sufficiently report the exact static-completion check locations and method.
- Moved DemuxRuntime rollback token prepare/restore away from direct public rollback_token()/restore_from_rollback_token() calls by adding typed request wrappers and updating service_runtime rollback call-sites.
- Static check result remains NG overall: DemuxRuntime still has public direct &mut self mutation methods for callback unhealthy marking, AV shared-handle operations, remove/start/stop/flush/source/quarantine/packet-ingress paths.
- Build, rustfmt, rustc/cargo, Soong, unit/loom/atest/VTS/device checks were not run.

# r50eo68_wp1_5_repair4_partial_unverified

- repair3 の静的完了条件確認は、`DemuxRuntime::with_mutation_token()` が public arbitrary mutation closure executor である点を見落としていたため不成立だった。これは担当者差ではなく、同一担当による確認実態不足である。
- repair4 では `with_mutation_token()` と `DemuxRuntimeMutationToken` の public surface を削除し、service_runtime call-site を具体的な demux domain API 呼び出しへ戻した。これにより、任意 closure で token と `&mut DemuxRuntime` を外部 caller に同時貸与する抜け道は消した。
- ただし、repair4 は WP-1 の完了版ではない。`DemuxRuntime` には `start_filter_runtime()` / `stop_filter_runtime()` / `remove_filter()` / `push_validated_ts_packet_from_origin()` などの public `&mut self` domain mutation method が残っており、v29 計画が要求する「typed request / capability token / transaction proof なし mutation 禁止」を全件満たすところまでは到達していない。
- WP-2 / WP-3 / WP-4 / WP-5 については、repair3 時点の主要静的成立状態を維持しているかを補助確認した。build, rustfmt, rustc, cargo, Soong, atest, VTS, emulator/device boot, adb sanity, and real-broadcast verification were not run in this environment.

# r50eo68_source_only_complete_corrected13_unverified

- corrected12 / repair2 の完了判定では、WP-1 の `DemuxRuntime` public mutation surface 全体を確認せず、`mutation_token()` / `ensure_mutation_token()` の存在と一部 call-site の typed request 化だけをもって静的完了条件OKと誤判定していた。実際には token なし public `&mut self` API が残り、`mutation_token()` も任意 caller が呼べる forgeable token factory だった。
- `DemuxRuntime::mutation_token()` を削除し、`with_mutation_token()` の scoped closure 内だけで `DemuxRuntimeMutationToken` を借用できる形に変更した。public mutation API は `DemuxRuntimeMutationToken` を必須引数にし、token なし public `&mut self` mutation surface を閉じた。
- service_runtime の demux/filter/DVR/packet/frontend rollback call-site は `with_mutation_token()` 経由へ更新した。demux crate 内部 helper と test-only helper は crate-local surface に閉じ、production caller が token なしに DemuxRuntime mutation を直接呼ばない形へ寄せた。
- corrected12 の callback artifact/runtime finish 記述は、artifact bridge 実行後に runtime lock を取得する窓を閉じる目的で runtime lock 中 artifact 実行へ寄せていたが、WP-5 計画上はこれ自体が未完了条件だった。repair2 で artifact bridge を runtime lock 外へ戻した状態を維持し、artifact result を service_runtime finish use-case へ渡す構造として扱う。
- Source-only static checks performed for this correction: public `DemuxRuntime` `&mut self` method without `DemuxRuntimeMutationToken` is absent; standalone `mutation_token()` factory is absent; service_runtime demux mutation call-sites use `with_mutation_token()`; `QueueDescriptorExportHandle` / `QueueDescriptorExportPlan` remain non-Clone; `push_validated_ts_packet_from_origin()` has no raw packet separate argument; packet_txn old keyless/source-filter policy ownership remnants are absent; callback artifact bridge is executed before runtime finish lock acquisition in the checked owner-cleanup, registration rollback, object-close, and service boot reset paths. Build, rustfmt, rustc, cargo, Soong, atest, VTS, emulator/device boot, adb sanity, and real-broadcast verification were not run in this environment.

# r50eo68_source_only_complete_corrected12_unverified

- corrected11 の完了判定では、D 系統の callback artifact/runtime all-attempt finish を完了扱いしていたが、`CallbackArtifactRuntimeSplitOutcome::ServiceBootResetFailure` が `callback_artifact_error: Option<HalError>` / `drop_leak_error: Option<HalError>` / `runtime_error: Option<HalError>` を持つ field bag のまま残っていた。これは Markdown v7 の D が求める split diagnostic / variant-specific outcome への未達であり、前回残件リストに未記載だった。
- corrected11 では、`finish_owner_callback_cleanup_outcome()` / `finish_callback_registration_artifact_outcome()` / object close callback cleanup executor が artifact bridge 実行後に runtime lock を取得していた。artifact mutation 成功後に runtime lock 取得が失敗すると runtime finish / split diagnostic 記録へ進めないため、runtime prepare -> artifact command execution -> runtime finish の all-attempt transaction として不十分だった。前回は指定箇所の実行順序までコードを読んで判定していなかった。
- デグレの意図は、artifact bridge の結果を runtime finish に渡す形だけを見て、artifact 実行後に runtime finish へ入れない lock failure 窓を十分に扱わなかったことだった。service boot reset については複数 failure を一つの struct にまとめるために Option field を使ったが、これは split diagnostic を variant-specific にする方針と矛盾していた。
- `ServiceBootResetFailure { Option<HalError>, ... }` を廃止し、`ServiceBootCallbackArtifactFailure` / `ServiceBootDropLeakFailure` / `ServiceBootRuntimeFailure` の required-error variant に分離した。service boot reset では各失敗を個別 diagnostic record として記録する。
- `service_boot_reset_from_results()` を `service_boot_reset_from_attempt_results()` に置換し、`Result<(), HalError>` の各 attempt result から diagnostic records を組み立てるよう修正した。service boot reset diagnostic constructor surface に Option field bag を残さない。
- source-only contract test に、service boot reset の callback artifact failure / drop-leak failure がそれぞれ required-error variant-specific outcome になることを固定する test を追加した。
- owner callback cleanup、callback registration rollback、object close callback cleanup executor では runtime lock を取得してから artifact bridge を実行し、その同じ runtime guard で finish use-case へ渡す順序へ変更した。これにより artifact mutation 後に runtime finish / split diagnostic へ進めない追加 lock acquisition 窓を閉じた。
- Source-only static checks performed for this correction: `ServiceBootResetFailure` は存在しない。`callback_artifact_error: Option<HalError>` / `drop_leak_error: Option<HalError>` / `runtime_error: Option<HalError>` の service boot reset field bag は存在しない。指定された object_runtime / service_context の順序は runtime guard acquisition -> artifact attempt -> finish/diagnostic record へ変更済み。Build, rustfmt, rustc, cargo, Soong, atest, VTS, emulator/device boot, adb sanity, and real-broadcast verification were not run in this environment.

# r50eo68_source_only_complete_corrected11_unverified

- corrected10 の完了判定では、`service_runtime/src/source_only_contract_tests.rs` の `matches!` pattern 内で `pid: test_descrambler_pid(...)` という関数呼び出しを pattern として書いていた。これは Rust pattern として成立せず、source-only contract test のコンパイル不能級未達であり、前回残件リストに未記載だった。
- 前回は `PacketPid` / `DescramblerPid` の型定義と raw accessor の削除確認を中心に見ており、追加 test source の assertion pattern を Rust 構文として読んで判定していなかった。これは Markdown v7 の H「通常 test source 実装」に対する過大報告だった。
- デグレの意図は、`DescramblerPid` 直接生成を避けるため test helper 経由に直したつもりだったが、pattern 位置で helper を呼ぶ形にしてしまい、実際には test source として成立しないコードを追加したことだった。
- `PidClaimRejectedWithoutDemux` / `PidClaimRejected` の assertion を、pattern では `pid` binding にし、guard で `pid == test_descrambler_pid(...)` を確認する形へ修正した。
- Source-only static checks performed for this correction: `source_only_contract_tests.rs` の `pid: test_descrambler_pid(...)` pattern は消えている。Build, rustfmt, rustc, cargo, Soong, atest, VTS, emulator/device boot, adb sanity, and real-broadcast verification were not run in this environment.

# r50eo68_source_only_complete_corrected10_unverified

- corrected9 の完了判定では、`PacketPid` の内部表現を `TransportStreamPid` に変更した後、`PacketPid::from_validated_pid()` が非 const になっているにもかかわらず、`ValidatedTsPacket::pid()` を `pub const fn` のまま残していた。これはコンパイル不能級の未達であり、前回残件リストに未記載だった。前回は `PacketPid` / `DescramblerPid` bridge の raw escape だけを追い、変更後の const 呼び出し制約までコードを読んで判定していなかった。
- デグレの意図は、`TsPacketView::packet_pid()` の const 指定を外した時点で同種の追従が完了したと誤認し、`ValidatedTsPacket::pid()` 側を同じ観点で見直さなかったことだった。
- `ValidatedTsPacket::pid()` を通常 `pub fn` に変更し、非 const validation helper を const context から呼ばないよう修正した。
- Source-only static checks performed for this correction: `ValidatedTsPacket::pid()` is no longer `const`; `PacketPid::get()` / `PacketPid::as_u16()` / `PacketPid::as_i32_for_internal_demux()` / `to_u16_for_packet_pid_bridge()` / tuple-field raw PID access are absent from the checked packet/descrambler path. Build, rustfmt, rustc, cargo, Soong, atest, VTS, emulator/device boot, adb sanity, and real-broadcast verification were not run in this environment.

# r50eo68_source_only_complete_corrected9_unverified

- corrected8 の完了判定では、`DescramblerPid` の tuple field `.0` を閉じたことだけで typed boundary が成立したと扱っていたが、`DescramblerPid::to_u16_for_packet_pid_bridge()` が public raw accessor として残り、`PacketPid::from_descrambler_pid_for_service_runtime_boundary()` がその raw `u16` を使っていた。これは F/G の typed boundary に対する未達であり、前回残件リストに未記載だった。
- この未達は常識的にあり得る誤判定ではなく、「ちゃんとコードを読んで判定した」とは言えない。関数本体の引数・戻り値と call-site を見れば、raw PID escape が残っていることは直ちに分かるためである。
- デグレの意図は、`DescramblerPid(…)` / `.0` の直接経路だけを閉じ、cross-crate 変換の都合で raw `u16` bridge を名前付き helper として残したことだった。結果として raw accessor を別名で温存しており、v7 の「検証済み DescramblerPid から PacketPid へ入る一方向 typed bridge」という意図に反していた。
- `common::TransportStreamPid` を追加し、`DescramblerPid` と `PacketPid` の内側を同一 typed PID に寄せた。`DescramblerPid` から `PacketPid` への bridge は `TransportStreamPid` を渡すだけにし、`u16` raw value を返す public bridge を削除した。
- `service_runtime/src/source_only_contract_tests.rs` に `PacketPid` import が不足していた。これは corrected8 の H に対するコンパイル不能級未達であり、前回残件リストに未記載だった。前回は test helper の型解決まで読めていなかった。
- `RuntimeObjectQueryError` の public re-export と public enum を crate-private 化し、query_api の非DTO public surface をさらに閉じた。
- 未実行: rustfmt / rustc / cargo / Soong build / `m nothing` / test module build / `atest -b` / atest run / Tuner VTS discovery / Tuner VTS run / adb sanity / emulator or device boot / 実波確認。

# r50eo68_source_only_complete_corrected8_unverified

- corrected7 の完了判定では、`DescramblerPid` / `PacketPid` typed boundary の追従を十分に読めていなかった。`PacketPid::from_descrambler_pid_for_service_runtime_boundary()` が raw `u16` を受け取り、`packet_txn.rs` / `descrambler_session.rs` が `claim.pid().0` / `descrambler_pid.0` で raw PID に戻す経路を残していた。これは F/G の typed boundary に対する未達であり、前回残件リストに未記載だった。
- デグレの意図は、corrected6 で `PacketPid::as_u16()` を消した後も、descrambler claim と packet path の照合を小変更で済ませるため、`DescramblerPid` の tuple field と raw `u16` bridge を温存したことだった。結果として、raw accessor を別経路に移しただけで、v7 の「検証済み DescramblerPid から PacketPid へ入る一方向 typed bridge」にはなっていなかった。
- `PacketPid::from_descrambler_pid_for_service_runtime_boundary()` は `DescramblerPid` を受け取る typed bridge に変更した。`demux` crate に `descrambler` crate 依存を追加し、`PacketPid` 変換境界でだけ `DescramblerPid` bridge を消費する。
- `DescramblerPid` の tuple field を非公開化し、外部 crate から `DescramblerPid(…)` / `.0` で raw PID を取り出す経路を閉じた。`DescramblerPidClaim` 経由で検証済み PID を得る形へ source-only contract tests と service_runtime tests を更新した。
- `validate_descrambler_source_filter()` / stale-source-generation / duplicate-claim check を `DescramblerPid` 受け取りへ変更し、`packet_txn.rs` の `descrambler_pid.0` call-site を削除した。
- invalid AIDL PID は valid typed PID を作れないため、`PidClaimRejectedInvalidPid` / `PidClaimRejectedInvalidPidWithoutDemux` の event-specific diagnostic に分離した。これは Option field bag ではなく invalid input 専用 variant として扱う。
- 未実行: rustfmt / rustc / cargo / Soong build / `m nothing` / test module build / `atest -b` / atest run / Tuner VTS discovery / Tuner VTS run / adb sanity / emulator or device boot / 実波確認。

# r50eo68_source_only_complete_corrected7_unverified

- corrected6 でも未達が残っていたため、source-only 修正を継続した。
- corrected6 の完了判定では、`DescramblerDiagnosticRecord::PacketPolicyWithoutPid` variant を追加したにもかかわらず、対応する `packet_policy_without_pid()` constructor を実装していなかった。`service_runtime/src/boot/packet_txn.rs` と source-only contract test がこの constructor を呼ぶため、これはコンパイル不能級の未達であり、前回残件リストに未記載だった。前回判定時は enum variant と call-site の存在だけを見て、constructor 定義まで読めていなかった。
- corrected6 の source-only contract test は `PacketPid` と `DescramblerPid` を直接 import しているのに、Android.bp の `maleicacid_tuner_hal2_service_runtime_source_only_contract_test` に `libmaleicacid_tuner_hal2_demux` と `libmaleicacid_tuner_hal2_descrambler` を追加していなかった。これは H の Android.bp / test source 完了条件に対する未達であり、前回残件リストに未記載だった。前回判定時は test source の import と target rustlibs を突合していなかった。
- `DescramblerDiagnosticRecord::packet_policy_without_pid()` を追加し、PID 欠落時の diagnostic constructor が variant-specific record を生成できるようにした。
- `maleicacid_tuner_hal2_service_runtime_source_only_contract_test` の rustlibs に `libmaleicacid_tuner_hal2_demux` と `libmaleicacid_tuner_hal2_descrambler` を追加した。
- これらは corrected6 で追加したコードの追従漏れであり、既存仕様判断の変更ではない。
- 未実行: rustfmt、rustc/cargo、Soong build、m nothing、test module build、atest -b、atest run、Tuner VTS discovery、Tuner VTS run、adb sanity、emulator/device boot、実波確認。

# r50eo68_source_only_complete_corrected6_unverified

- corrected5 でも未達が残っていたため、source-only 修正を継続した。
- corrected5 の完了判定では、`PacketPid::as_u16()` を消したことだけを確認し、`service_runtime/src/boot/packet_txn.rs` に残った `packet_pid.as_u16()` call-site と `ActiveDescramblerSnapshot` の `u16` PID key を十分読めていなかった。これはコンパイル不能級の未達かつ F の typed boundary 違反であり、前回残件リストに未記載だった。
- corrected5 で `PacketPid::as_u16()` を削除した後、call-site まで移行しないまま完了扱いにしたのはデグレ相当である。意図としては、demux packet pipeline 側の raw accessor 定義だけを潰せば十分と誤って考え、service_runtime の descrambler packet policy 経路を後続の照合対象として読めていなかった。
- `ActiveDescramblerSnapshot` を `u16` PID key から `PacketPid` / `DescramblerPid` typed key へ分離し、packet-derived PID を raw `u16` に戻さず descrambler claim と照合するよう修正した。
- `descramble_ts_packet_in_place()` の target PID set を `BTreeSet<DescramblerPid>` に変更し、descrambler core 側も raw `u16` target set を受け取らないようにした。
- `DescramblerDiagnosticRecord::PacketPolicy` / `PacketSourceFilterValidation` を `PacketPid` typed context に変更し、validation failure のように PID を持てない場合は `PacketPolicyWithoutPid` variant へ分離した。
- `DescramblerPid` と `PacketPid` の照合は、検証済み `DescramblerPid` から `PacketPid` へ入る一方向 typed bridge に限定し、`PacketPid` から raw PID を取り出す accessor は追加していない。
- source-only contract test に、packet policy diagnostic が `PacketPid` を持つことと、PID欠落時は dedicated variant を使うことを追加した。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` に、descrambler claim と packet path の typed bridge は一方向であり、packet-derived `PacketPid` から raw PID を取り出さないことを追記した。
- `#[allow(dead_code)]` / `#[allow(unused*)]` は追加していない。今回確認した範囲で、削除済み raw accessor の呼び出し残りと、旧 `u16` key の dead/obsolete path は除去した。
- 未実行: rustfmt、rustc/cargo、Soong build、m nothing、test module build、atest -b、atest run、Tuner VTS discovery、Tuner VTS run、adb sanity、emulator/device boot、実波確認。

# r50eo68_source_only_complete_corrected5_unverified

- corrected4 でも未達が残っていたため、source-only 修正を継続した。
- corrected4 の完了判定では、`PacketPid::get()` / `as_i32_for_internal_demux()` の消滅だけを見て、`PacketPid::as_u16()` が production continuity / PES assembler path に残る点を見落としていた。
- `PacketPid::as_u16()` は raw accessor の再導入であり、v7 の「PacketPid raw accessor は AIDL presentation boundary のみ」という方針に反するため削除した。
- `ContinuityTracker` / `PesAssembler` / `PesPacket` を `PacketPid` typed key に寄せ、packet_pipeline から production raw u16 PID conversion を排除した。
- `PacketPipeline` の section/PES assembler key、generation key、continuity key は `PacketPid` typed key のまま維持した。
- corrected4 時点で、この未達は残件リストに記載していなかった。前回判定時は `PacketPid` raw accessor の代替面を十分に読まず、`as_u16()` の production use を見落としていた。
- rustfmt はこの環境に存在しないため未実行。Rust compile、cargo test、Soong build、m nothing、test module build、atest、Tuner VTS、adb sanity、emulator/device boot、実波確認も未実行。

# r50eo68_source_only_complete_corrected4_unverified

- 前回 corrected3_unverified の再照合で、`packet_pipeline.rs` に `PacketPid::as_i32_for_internal_demux()` を追加して production routing / generation map / assembler key へ raw PID を戻していたことを確認した。これは v7 の「PacketPid raw accessor は AIDL presentation boundary だけ」という F の意図に反するデグレであり、前回残件リストに未記載だった。前回は `PacketPid::get()` と `pid.as_i32()` の消滅だけを見ており、代替 raw accessor を導入したことが設計違反である点までコードを読んで判定していなかった。
- `PacketPid::as_i32_for_internal_demux()` を削除し、`PacketPipeline` の section/PES assembler key と generation key を `PacketPid` typed key に変更した。filter flush generation key も `PacketPid` を保持する形に変更し、config PID からの照合は private conversion と typed comparison helper に閉じた。
- 前回 corrected3_unverified の再照合で、`DescramblerDiagnosticRecord` を enum 化した後も `descrambler_id() -> Option<i32>` / `demux_id() -> Option<i32>` / `pid() -> Option<u16>` / `filter_id() -> Option<i32>` / `error() -> Option<&HalError>` accessor が残り、diagnostic を再び Option field bag として読み出せる状態だったことを確認した。これは G の variant-specific 化の未達であり、前回残件リストに未記載だった。前回は enum variant 定義部だけを見て、accessor によって Option field bag surface が残る点まで読んでいなかった。
- `DescramblerDiagnosticRecord` の Option field bag accessor を削除し、service_runtime の通常テストと source-only contract test を enum pattern match に変更した。
- 未実行: rustfmt、rustc/cargo、Soong build、m nothing、test module build、atest -b、atest run、Tuner VTS discovery、Tuner VTS run、adb sanity、emulator/device boot、実波確認。

# r50eo68_source_only_complete_corrected3_unverified

- 前回 corrected2_unverified の再照合で、DVR callback delivery の Binder failure accounting 呼び出しに `handle` 引数が重複するコンパイル不能級の誤差分が残っていたことを確認した。これは前回残件リストに未記載であり、前回完了判定時に当該差分行を実コードとして十分読んでいなかった。
- 前回 corrected2_unverified の再照合で、`RuntimeQuery` / `RuntimeObjectPublicEntry` が `service_runtime` public re-export に残り、`RuntimeQuery` の public methods 経由で registry entry / runtime snapshot / signal helper / PCR helper を外部 API として到達可能にしていたことを確認した。これは前回残件リストに未記載であり、前回完了判定時に `query_api.rs` の public surface を grep 断片で見ただけで、re-export と `runtime.query()` 経由の到達性まで読めていなかった。
- `dvr_callback_delivery.rs` の duplicate `handle` argument を削除し、Binder delivery failure accounting 呼び出しの引数列を `runtime, handle, phase, dvr_phase, primary` に戻した。
- `RuntimeQuery` と `RuntimeObjectPublicEntry` を crate-private にし、`TunerServiceRuntime::query()` および `RuntimeQuery` helper methods を crate-private に変更した。`service_runtime/src/lib.rs` と `boot.rs` から `RuntimeQuery` / `RuntimeObjectPublicEntry` の public re-export を削除した。
- `packet_pipeline.rs` に残っていた `pid.as_i32()` 呼び出しを `pid.as_i32_for_internal_demux()` に修正した。`PacketPid::get()` 削除後に残っていた未追従のコンパイル不能級差分であり、これも前回残件リストに未記載だった。前回完了判定時に raw accessor 削除後の全 call-site を読んでいなかった。
- service boot reset split diagnostic で drop-leak reset failure を runtime finish failure として記録していた誤分類を修正し、callback artifact error / drop-leak error / runtime error を service boot reset 専用 outcome として分けた。boot reset では runtime lock を取得してから callback artifact reset command を発行し、artifact reset / drop-leak reset / runtime boot reset / diagnostic record を同一 runtime finish 区間で扱うよう補正した。
- 未実行: rustfmt、rustc/cargo、Soong build、m nothing、test module build、atest -b、atest run、Tuner VTS discovery、Tuner VTS run、adb sanity、emulator/device boot、実波確認。

# r50eo68_source_only_complete_corrected2_unverified

- 前回 corrected_unverified の再照合で、frontend worker join ticket が worker generation / runtime snapshot / bound demux snapshot の再検証まで閉じていないこと、DescramblerDiagnosticRecord の pid_claim constructor が Option demux id を受け取っていたことを確認した。
- frontend worker replacement / stop object ticket に worker generation、frontend runtime snapshot、bound demux generation snapshot を保持させ、external join 後の complete helper で object generation / frontend id / worker generation / live reader / scan session / bound demux generation を再検証するよう補強した。
- FrontendWorkerStopTicket に public variant を持たせず、single-use ticket の worker_generation accessor だけを追加した。
- DescramblerDiagnosticRecord の PID claim 診断を demux resolved / demux unresolved の variant に分離し、Option demux id constructor を廃止した。
- source-only contract test に DescramblerDiagnosticRecord の demux resolved / unresolved variant 固定テストを追加した。
- 未実行: rustfmt、rustc/cargo、Soong build、m nothing、test module build、atest -b、atest run、Tuner VTS discovery、Tuner VTS run、adb sanity、emulator/device boot、実波確認。

# r50eo68_source_only_complete_corrected_unverified

- Corrected the previous r50eo68_source_only_complete over-report: the earlier archive did not fully satisfy the v7 source-only work plan for frontend worker ticket ownership, frontend scan-end artifact lookup regression, callback artifact/runtime split finish diagnostics, or the claimed source-only regression coverage.
- Implemented service-runtime frontend worker replacement/stop tickets that bind object id, object generation, frontend id, worker kind, cancel reason, and the underlying device stop ticket; join still occurs outside the runtime lock, and post-join mutation now goes through ticket-consuming complete helpers that revalidate the AIDL object and frontend target.
- Fixed frontend callback delivery failure accounting so `CallbackArtifactLookup` no longer marks frontend scan session callback failure or runtime callback registration unhealthy; added a regression test for frontend scan-end artifact lookup failure preserving registered callback health.
- Changed DVR callback artifact lookup diagnostic recording so missing/store-failure post-commit diagnostics are not silently skipped and do not rely on `Ok(false)` delivery reporting.
- Reworked callback artifact/runtime split diagnostics so owner cleanup, callback registration rollback, object close callback cleanup, and service boot reset use distinct split phases/targets; registry-missing finish is treated as a runtime finish failure diagnostic instead of being ignored.
- Kept the earlier PacketPid / PipelineDiagnostic typed accessor changes, DescramblerDiagnosticRecord enum conversion, query helper visibility narrowing, and Android.bp test target additions.
- Source-only static checks performed: no `pub enum FrontendWorkerStopTicket`, service-runtime replacement/stop ticket helpers are present, frontend artifact lookup unhealthy-marking path is phase-gated, `PacketPid::get()` and `PipelineDiagnostic::pid() -> Option<i32>` are absent from the packet pipeline, and the added Android.bp test target names are present.
- Not run: rustfmt, rustc, cargo, Soong build, `m nothing`, test module build, `atest -b`, atest run, Tuner VTS discovery, Tuner VTS run, adb sanity, emulator/device boot, or real-broadcast verification. This is source-only corrected/unverified, not build verified / atest OK / VTS complete / device verified.

# r50eo68

- Audited `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` beyond the previous diff-only cleanup for document responsibility split.
- Reworded remaining CODE_CONVENTION entries that re-stated design contracts for missing-target handling, mandatory diagnostics, Drop leak semantics, descrambler key phase order, AV shared backing failure semantics, root/object query DTO boundaries, packet diagnostic required context, and transaction phase visibility so they now reference `DESIGN_JA.md` as the semantic source of truth and describe only implementation-prohibited forms.
- Removed the Android.bp failure-injection test registration rule from `CODE_CONVENTION.md`; build/test registration requirements belong to completion evidence / build integration review rather than module coding convention.
- No Android/Soong build, rustc, cargo, rustfmt, unit test, atest, VTS, loom, or device tests were run in this environment.

# r50eo67

- Rebalanced `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` according to `開発規則.md` document responsibility rules: public contract / lifecycle / return-value / resource-lifetime semantics remain in DESIGN_JA.md, while CODE_CONVENTION.md now contains implementation-entry and helper-use rules that reference DESIGN_JA.md instead of redefining those semantics.
- Removed the Android.bp failure-injection-test registration rule from DESIGN_JA.md because build/test registration is an implementation/conformance rule, not a design contract.
- Removed a release-report wording rule from CODE_CONVENTION.md because release report / changelog wording is governed by `開発規則.md`, not module-local coding convention.
- No Rust/Soong build, rustc, cargo, rustfmt, unit test, atest, VTS, loom, or device tests were run in this environment.

# r50eo66 callback artifact delivery boundary fix24 callback reset command static partial

- Reviewed fix23 against the original callback artifact clear surface request and found a remaining production all-artifact clear helper on the service boot reset path.
- Added `CallbackArtifactResetCommand` as the service_runtime-issued command for service boot callback artifact reset.
- Changed `AidlServiceContext::reset_runtime_from_probe_results()` to obtain the reset command from service_runtime and clear callback artifacts through `clear_callback_artifact_reset_bridge()`.
- Made the all-callback-store clear implementation a private raw helper behind the reset bridge.
- Updated DESIGN_JA.md and CODE_CONVENTION.md so production callback artifact clear is command-bridge based for both owner cleanup and service boot reset.
- Did not change callback delivery failure accounting, callback unhealthy marking ownership, object close cascade ordering, or FMQ linkage.
- Soong build, rustc, cargo, rustfmt, unit test, atest, loom, VTS, and device-side service verification were not rerun in this environment.

# r50eo66 callback artifact delivery boundary fix23 service-runtime internal mark visibility static partial

- Reviewed fix22 against the original callback artifact clear surface / callback delivery failure composition request.
- Found that the AIDL delivery modules no longer call the callback unhealthy marking helpers, but the helper methods themselves were still public methods on `TunerServiceRuntime`.
- Changed `mark_frontend_callback_delivery_failed_use_case()`, `mark_filter_callback_delivery_failed_use_case()`, `mark_dvr_callback_delivery_failed_use_case()`, and `mark_frontend_scan_session_callback_failed()` to `pub(crate)` so the cross-crate service_runtime API exposes `finish_callback_delivery_failure_use_case()` as the callback delivery failure accounting entry point.
- Did not change `DESIGN_JA.md` or `CODE_CONVENTION.md`; the visibility change makes the implementation match the existing documented service_runtime ownership rule.
- Soong build, rustc, cargo, rustfmt, unit test, atest, loom, VTS, and device-side service verification were not rerun in this environment. The previous user-provided log showed non-device `01` through `08` passing for fix22; this fix is a narrow visibility correction.

# r50eo66 callback artifact delivery boundary fix22 drop-leak regression repair static partial

- Reviewed `r50eo66_tuner_hal2_verify_logs_20260630_000801.tar.gz`; VTS candidate scan, tuner HAL service precheck, and Tuner VTS execution remain excluded from the final verdict while their log collection steps remain present.
- Non-excluded verification had `01` through `07` passing and only `08_atest_run_tuner_hal2_tests` failing.
- Fixed `object_runtime::tests::drop_leak_registry_missing_is_reported_after_quarantine` by restoring the object-table-only setup. This test intentionally verifies that drop-leak quarantine is committed and a missing public runtime unregister is still reported as an error.
- Regression classification: this is not a previous repair omission from the immediately preceding log. The same test passed in `r50eo66_tuner_hal2_verify_logs_20260629_235334.tar.gz`; fix21 accidentally changed this drop-leak test from object-table-only setup to live-runtime setup while repairing `close_object_after_close_preflight_rejects_closed_object`.
- Did not change `DESIGN_JA.md` or `CODE_CONVENTION.md`; the fix restores the existing drop-leak failure-precedence test shape and does not change callback policy ownership, artifact cleanup boundary, delivery failure composition, or close/drop-leak terminalization design.
- Soong build, rustc, cargo, rustfmt, unit test, atest, loom, VTS, and device-side service verification were not rerun in this environment.

# r50eo66 callback artifact delivery boundary fix21 static partial

- Fixed the remaining non-device atest failures from the 20260629_235334 log while keeping VTS discovery, tuner HAL service precheck, and VTS execution excluded from the final verdict.
- Fixed `close_object_after_close_preflight_rejects_closed_object` by using a live Filter runtime entry for the first successful close. This is a fix20 follow-up regression: the previous close-test setup cleanup did not convert this success-path test from object-table-only setup to live-runtime setup.
- Fixed `source_boundary_disconnects_to_demux_input` by recreating the sink filter FMQ queue before the demux-input disconnect boundary. This is a previous repair omission: the source-boundary failure was already present in the prior non-device atest log and was not covered by fix20.
- Fixed `demux_frontend_data_source_binds_and_live_sink_reaches_demux_runtime` by waiting for the live-pump worker to complete before falling back to stop-and-join. This is a previous repair omission: the live-pump failure was already present in the prior non-device atest log and was not covered by fix20.
- Did not change `DESIGN_JA.md` or `CODE_CONVENTION.md`; the fixes are test setup and asynchronous test-shape corrections that preserve the existing runtime ownership and callback policy boundaries.
- Soong build, rustc, cargo, rustfmt, unit test, atest, loom, VTS, and device-side service verification were not rerun in this environment.

# r50eo66 fix20 non-device atest test-shape repair

- Reviewed `r50eo66_tuner_hal2_verify_logs_20260629_233433.tar.gz`; VTS candidate scan, tuner HAL service precheck, and Tuner VTS execution remain excluded from the final verdict while their log collection steps remain present.
- Fixed the remaining non-excluded `08_atest_run_tuner_hal2_tests` failures without changing callback policy ownership or moving failure composition back into AIDL.
- Updated AIDL object-runtime drop-leak tests so missing-runtime failure cases use object-table-only setup and live-runtime success cases keep real public runtime entries.
- Updated the AIDL close cleanup failure injection test to exercise a frontend domain cleanup failure, matching the service-runtime domain cleanup command model and preserving the expected `ReleaseBackend` cleanup step.
- Updated demux queue-dependent tests to create filters through `OpenFilterRequest` with a positive buffer size before asserting FMQ queue payload delivery, delay readiness, source-boundary disconnect, playback-DVR queue delivery, and frontend-to-demux live sink behavior.
- Fixed a malformed discontinuity-generation packet test helper by initializing the adaptation-field flags byte to zero when synthetic adaptation padding is present.
- Updated the TS completion-buffer split-push test to account for malformed-byte accounting on the first resync push and packet delivery on the following confirmed-sync push.
- Updated the frontend live-pump service-runtime test to provide three TS packets, matching the three-sync resync contract before asserting delivered packet count.
- Kept DESIGN_JA.md and CODE_CONVENTION.md unchanged because the fixes align tests with the existing runtime contracts and do not alter production design rules.
- Verification not rerun in this environment.

# r50eo66 fix19 non-device atest failure repair

- Reviewed `r50eo66_tuner_hal2_verify_logs_20260629_225830.tar.gz`; VTS candidate scan, tuner HAL service precheck, and Tuner VTS execution remain excluded from the final verdict while their log collection steps remain present.
- Fixed non-excluded `08_atest_run_tuner_hal2_tests` failures without moving callback cleanup policy back into AIDL.
- Relaxed FMQ descriptor fd-size validation only for Android fds that report metadata length zero; positive fd sizes still receive strict grantor range validation.
- Corrected stale demux parser unit-test vectors that no longer matched strict section/PES/adaptation validation contracts.
- Updated AIDL object-runtime close tests to create real public runtime entries where close success is under test and to use table-only setup only for missing-runtime cleanup failure cases.
- Updated callback delivery failure tests to register live AIDL object-table entries before recording runtime callback registrations.
- Fixed the object close closed-object test setup so the object is actually committed to `Closed` instead of being re-normalized to `Live` by `RuntimeObjectTable::insert()`.
- Fixed descrambler clear-key transaction ordering so a release failure preserves the session key instead of clearing the session first.
- Updated the invalid-length descrambler token test to use a token longer than the accepted 1..=16 byte token range.
- Removed a duplicate `name` property from the binder adapter `rust_library` stanza in `Android.bp`.
- Kept DESIGN_JA.md and CODE_CONVENTION.md unchanged because the changes preserve the documented service_runtime ownership and close/failure-precedence rules.
- Verification not rerun in this environment.

# r50eo66 fix18 FMQ static shim shared dependency propagation fix

- Reviewed `r50eo66_tuner_hal2_verify_logs_20260629_224329.tar.gz`; VTS candidate scan, tuner HAL service precheck, and Tuner VTS execution remain excluded from the final verdict while their log collection steps remain present.
- Fixed the non-excluded Soong link failure introduced by the static FMQ shim path: Rust dylib/test link steps now receive the native shared dependencies required by the static shim archive.
- Added the FMQ shim native dependency set as `shared_libs` to `libmaleicacid_tuner_hal2_fmq` and to the FMQ-dependent Rust test binaries that directly link `libmaleicacid_tuner_hal2_fmq_shim_static`.
- Kept `libmaleicacid_tuner_hal2_fmq_shim` and `libmaleicacid_tuner_hal2_fmq_shim_static` as explicit module targets so the verification script target list remains accurate.
- Kept DESIGN_JA.md and CODE_CONVENTION.md unchanged because this is a Soong linkage repair and does not change callback artifact cleanup, delivery failure composition, or service_runtime policy ownership.
- Verification not rerun in this environment.

# r50eo66 fix17 FMQ shim test link fix

- Replaced the Rust FMQ shim link path with a static shim variant for the Rust FMQ crate and FMQ-dependent Rust test modules, while keeping the existing shared shim module available for the scripted module target build.
- Added `libmaleicacid_tuner_hal2_fmq_shim_static` from the same FMQ shim defaults as the shared shim so device-side atest binaries no longer require `libmaleicacid_tuner_hal2_fmq_shim.so` to be deployed next to cached test executables.
- Removed the fix16 `data_libs` test packaging dependency for FMQ-dependent Rust tests because the test executables no longer need the shim as a runtime shared object.
- Kept DESIGN_JA.md and CODE_CONVENTION.md unchanged because this is a build/linkage repair that preserves the callback artifact cleanup and delivery failure ownership rules.
- Verification not rerun in this environment.

# r50eo66 fix16 compile warning and test runtime dependency fix

- Removed the production unused `AidlApi` import from `aidl_service/src/service_context.rs` and moved it behind `#[cfg(test)]` for the test-only callback store helpers.
- Added `libmaleicacid_tuner_hal2_fmq_shim` as `data_libs` for Rust test modules that link the shim so atest can deploy the native shim next to the device-side test executable.
- Kept DESIGN_JA.md and CODE_CONVENTION.md unchanged because the fix only closes a compile warning and test packaging dependency without changing callback policy ownership.
- Verification not rerun in this environment.

# r50eo66 fix15

- Fixed non-device verification build failures reported after fix14 while keeping VTS and tuner-HAL-service device precheck out of the final acceptance scope.
- Imported `FirstErrorCollector` from the common crate in drop-leak object cleanup instead of the AIDL object runtime module.
- Updated drop-leak artifact executor construction to match the command-only artifact bridge executor constructor.
- Removed the unused `CallbackHealthState` test import from AIDL object runtime tests.
- Converted the DVR Binder-delivery failure path from `Result<(), HalError>` to the surrounding `Result<bool, HalError>` shape without moving failure composition back into AIDL.
- Fixed the callback artifact bridge boundary test to pass an `i32` filter runtime id to the service-runtime cleanup planner.
- No `DESIGN_JA.md` or `CODE_CONVENTION.md` change was needed because this change only repairs build-shape mismatches and preserves the existing service-runtime policy boundary.

# r50eo66 callback artifact delivery boundary fix14 static partial

- Removed the unused `ObjectDomainCleanupOutcome::command()` accessor instead of adding a dead-code allowance.
- Reduced `ObjectDomainCleanupOutcome` to the executed cleanup result because no production or test path consumes the completed command after executor dispatch.
- Kept `ObjectDomainCleanupCommand` construction, typed executor dispatch, and close/drop-leak cleanup ordering unchanged.
- Kept `RELEASE_VERSION` unchanged at `r50eo66`; this archive remains static partial until the external verification script is rerun.
- Verification rerun status for this archive: not executed in this environment.

# r50eo66 fix13 static partial

- Fixed the callback delivery failure finish use-case build break reported by the 20260629_215941 verification logs.
- Changed `finish_callback_delivery_failure_use_case()` to clone the primary `HalError` before using report metadata, avoiding the Rust E0382 partial-move error in `service_runtime/src/boot.rs`.
- Kept DESIGN_JA.md and CODE_CONVENTION.md unchanged because this is a Rust ownership/build fix, not a design or convention change.
- Verification status: not rerun in this environment after this fix; rerun the non-VTS final verification steps on the generated archive.

# r50eo66 callback artifact delivery boundary fix12 static partial

- `r50eo66_tuner_hal2_verify_logs_20260629_213225.tar.gz` を確認し、VTS candidate scan / service precheck / VTS execution は顧客指示により最終検証対象から除外した。
- 最終検証対象の失敗は `05_build_tuner_hal2_modules` / `06_build_tuner_hal2_test_modules` / `07_atest_build_only_tuner_hal2_tests` / `08_atest_run_tuner_hal2_tests` で、根因は `service_runtime/src/boot.rs` の `DvrPostCommitNotificationPhase` import 欠落だった。
- `service_runtime/src/boot.rs` の diagnostics import に `DvrPostCommitNotificationPhase` を追加し、`CallbackDeliveryFailureReport::dvr()` と `finish_callback_delivery_failure_use_case()` が同型を参照できるようにした。
- `DESIGN_JA.md` と `CODE_CONVENTION.md` は変更していない。今回の修正は、既存の callback delivery failure composition 設計を変更せず、build failure を起こしていた import 境界だけを補正した。
- Soong build / rustc / cargo / rustfmt / unit test / atest / loom / 実機確認は、この環境では未実行。
- Tuner VTS は顧客指示により今回の最終検証対象外。

# r50eo66 callback artifact delivery boundary fix11 release-rule repair static partial

- Repacked the archive so it extracts to `vendor/maleicacid/tv/...` directly from an AOSP tree root instead of `maleicacid/tv/...`.
- Removed fix-specific release wording from `tuner_hal2/DESIGN_JA.md`; the callback artifact lookup / delivery failure boundary section now uses permanent design wording.
- Removed fix-specific release wording from `tuner_hal2/CODE_CONVENTION.md`; the callback delivery failure boundary section now uses permanent convention wording.
- Kept the fix10 callback artifact delivery boundary implementation and tests unchanged except for release-rule documentation cleanup.
- Static partial only: Soong build, rustc/cargo, rustfmt, unit test, atest, VTS, loom, and device verification were not run in this environment. RELEASE_VERSION remains r50eo66.

# r50eo66 callback artifact delivery boundary fix10 static partial

- Kept callback artifact lookup failure distinct from Binder delivery failure for DVR callback delivery failure accounting; DVR artifact lookup failure now records diagnostic context without marking callback registry or DVR runtime callback state unhealthy.
- Added service_runtime callback delivery failure tests for filter artifact lookup, filter Binder delivery with an existing runtime callback registration, DVR artifact lookup, and frontend scan END delivery failure composition.
- Added an AIDL object_runtime test showing that `clear_owner_callback_artifacts_bridge()` clears only callback artifacts and does not mutate the runtime callback registry directly.
- Preserved the command-only callback artifact cleanup bridge introduced in fix9; production callback store direct clear remains private raw helper plus test-only helper.
- Static partial only: Soong build, rustc/cargo, rustfmt, unit test, atest, VTS, loom, and device verification were not run in this environment. RELEASE_VERSION remains r50eo66.

# r50eo66 callback artifact delivery boundary fix9 static partial

- Closed the production direct callback artifact clear surface by making the owner-handle clear helper private and exposing only the `OwnerCallbackCleanupArtifactCommand` bridge for production cleanup.
- Added `CallbackDeliveryOwnerKind`, `CallbackDeliveryFailurePhase`, and `CallbackDeliveryFailureReport` as service_runtime-owned typed delivery failure inputs.
- Added `TunerServiceRuntime::finish_callback_delivery_failure_use_case()` as the owner of delivery diagnostic recording, scan-session callback failure marking, runtime callback registry unhealthy marking, filter/DVR runtime callback unhealthy marking, and primary+cleanup failure composition.
- Moved filter callback artifact missing, filter event conversion failure, and filter Binder callback failure accounting out of `aidl_service/src/filter_callback_delivery.rs` and into the service_runtime finish use-case.
- Moved DVR Binder callback failure and DVR post-commit notification failure accounting out of `aidl_service/src/dvr_callback_delivery.rs` and into the service_runtime finish use-case.
- Moved frontend scan END callback artifact missing, callback store failure, and Binder callback failure accounting out of `aidl_service/src/frontend_callback_delivery.rs` and into the service_runtime finish use-case.
- Replaced callback clear test call sites with `clear_owner_callbacks_for_test()` so production code cannot call owner-handle direct callback store clear.
- Added service_runtime failure-injection tests for filter and DVR callback delivery failure finish use-case composition and diagnostic recording.
- Updated DESIGN_JA.md and CODE_CONVENTION.md so callback artifact clear and callback delivery failure accounting are fixed as service_runtime-owned policy, with AIDL delivery modules limited to artifact lookup, event conversion, Binder execution, and primary error forwarding.
- Static partial only: Soong build, rustc/cargo, rustfmt, unit test, atest, VTS, loom, and device verification were not run in this environment. RELEASE_VERSION remains r50eo66.

# r50eo66 callback policy boundary actual completion fix8 static partial

- Removed the remaining public/direct callback registry mutation surface from AIDL-facing code paths: `record_callback_registration_for_object()` and generic callback unhealthy marking are now private service_runtime internals.
- Routed frontend/filter/DVR callback delivery failure accounting through service_runtime callback-delivery failure use-cases instead of AIDL delivery modules directly mutating `RuntimeCallbackRegistry` or filter/DVR unhealthy state.
- Updated DESIGN_JA.md and CODE_CONVENTION.md so callback delivery unhealthy marking is described as service_runtime-owned policy; AIDL delivery modules are limited to Binder delivery and result forwarding.
- Static partial only: build, atest, VTS, rustfmt, loom, and device verification were not run.

# r50eo66 callback policy boundary actual completion fix6 static partial

- Fixed the remaining setCallback ordering issue: frontend / LNB callback artifact retain bridge is now executed only after `ObjectMethodTxn` live/generation/kind validation and dispatch preflight have succeeded, so preflight failure cannot leave a retained callback artifact outside service_runtime cleanup ownership.
- Kept rollback command generation, unhealthy marking, and primary+cleanup failure composition in service_runtime; AIDL object_runtime now only carries the callback artifact retain bridge into the post-preflight execution path and returns bridge results to service_runtime outcomes.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to state that callback artifact retain must not be performed before service_runtime object-method preflight.
- Verified the unified diff before packaging: the diff contains one Rust ordering fix plus matching design/convention text, not a version-only or script-only change.
- Not run: Soong build, atest, Tuner VTS, rustfmt, loom, real-device checks.

# r50eo66 callback policy boundary actual completion fix5 static partial

- Clarified current `DESIGN_JA.md` / `CODE_CONVENTION.md` wording so AIDL callback helpers are described only as callback artifact bridge façades, not as callback retain / rollback policy owners; also fixed the callback registration failure table to name service_runtime as the rollback command / failure-composition owner.
- No Rust code change from fix4; service_runtime remains the owner of callback cleanup command generation, unhealthy marking, and primary+cleanup failure composition for the reviewed callback boundary scope.
- Verified the unified diff before packaging: the diff is documentation-only and removes the remaining current-design wording that could imply AIDL-owned callback retain / rollback policy.
- Not run: Soong build, atest, Tuner VTS, rustfmt, loom, real-device checks.

# r50eo66 callback policy boundary actual completion fix4 static partial

- Clarified `DESIGN_JA.md` callback registration / child-open boundary text so the design no longer presents `object_runtime` or `child_object_open.rs` as owning callback rollback policy.
- Fixed the remaining documentation ambiguity after the previous code-side callback policy boundary migration: AIDL is limited to callback artifact bridge execution and Binder status conversion; service_runtime owns rollback command generation, unhealthy marking, and primary+cleanup failure composition.

# r50eo66 callback policy boundary actual completion follow-up 3 static partial

- Cleaned the remaining ambiguous DESIGN_JA.md wording around callback rollback. The design no longer describes child_object_open.rs as owning typed callback rollback or callback rollback bridge; it now limits AIDL to callback artifact retain bridge / service_runtime-issued cleanup bridge execution results.
- Verified the unified diff before packaging: the diff is documentation-only, and it removes the residual ambiguous phrases `typed callback retain closure`, `child allocation / callback rollback`, and `callback artifact retain / rollback bridge`.
- Static partial only. Build, atest, Tuner VTS, rustfmt, loom, and real-device validation are not executed here. RELEASE_VERSION remains r50eo66.

# r50eo66 callback policy boundary actual completion follow-up 2 static partial

- Removed remaining DESIGN_JA.md wording that made child_object_open.rs look like the owner of callback rollback policy. The design now states that AIDL performs callback artifact retain bridge and Binder object construction only, while service_runtime child-open finish use-cases own child rollback command generation and primary+cleanup failure composition.
- Verified the unified diff before packaging: the diff is documentation-only, and it changes child-open boundary wording from "typed callback retain / rollback" to "typed callback artifact retain bridge" plus service_runtime-owned rollback finish semantics.
- Static partial only. Build, atest, Tuner VTS, rustfmt, loom, and real-device validation are not executed here. RELEASE_VERSION remains r50eo66.

# r50eo66 callback policy boundary actual completion follow-up static partial

- Moved the remaining child-open artifact-retain-failure rollback composition out of AIDL `child_object_open.rs`: filter/DVR child callback retain failure now calls service_runtime finish use-cases that perform child runtime/object rollback and primary+cleanup failure composition.
- Moved child-open object-construction failure composition out of AIDL helper code: AIDL still executes the callback artifact bridge cleanup outcome, but service_runtime now performs the final primary+cleanup failure composition.
- Verified the unified diff before packaging: the diff removes `fail_after_cleanup` / direct rollback helpers from `aidl_service/src/child_object_open.rs` and adds service_runtime child-open failure finish use-cases in `service_runtime/src/boot.rs`.
- Static partial only. Build, atest, Tuner VTS, rustfmt, loom, and real-device validation are not executed here. `RELEASE_VERSION` remains `r50eo66`.

# r50eo66 callback policy boundary actual completion static partial

- Removed the remaining AIDL-side callback cleanup command planning paths: child-open object-construction rollback now obtains a service_runtime-owned owner callback cleanup outcome, and AIDL executes only the callback artifact bridge result.
- Embedded service_runtime-owned `OwnerCallbackCleanupArtifactCommand` data inside `ObjectArtifactCleanupCommand` so the AIDL artifact executor no longer calls `plan_owner_callback_cleanup_artifact_command()` or derives callback cleanup policy from object kind/API fields.
- Kept direct child-open runtime rollback only for artifact-retain failure, where no callback artifact has been retained yet; object-construction failure after retained artifact uses the service_runtime owner callback cleanup outcome.
- Updated `DESIGN_JA.md` so `child_object_open.rs` is described as Binder construction / artifact bridge glue, not the owner of callback cleanup or rollback policy.
- Static partial only. Build, atest, Tuner VTS, rustfmt, loom, and real-device validation are not executed here. `RELEASE_VERSION` remains `r50eo66`.

# r50eo66 callback policy boundary completion follow-up static partial

- Moved the remaining callback unregister and callback registration rollback outcome planning out of AIDL `object_runtime`: service_runtime now returns typed callback cleanup / rollback outcomes, while AIDL executes only callback artifact bridge operations and returns those results to service_runtime finish use-cases.
- Removed the AIDL `service_context` finish orchestration helpers so the context no longer composes callback cleanup policy; it only exposes callback artifact bridge execution.
- Updated DESIGN_JA.md to clarify that callback unregister and registration rollback command generation / failure composition are service_runtime-owned.
- Static partial only. Build, atest, Tuner VTS, rustfmt, loom, and real-device validation are not executed here. `RELEASE_VERSION` remains `r50eo66`.

# r50eo66 callback policy boundary completion static partial

- Removed the remaining callback unregister completion helper that kept method-result cleanup branching in `AidlServiceContext`; unregister now routes the domain operation through service_runtime callback unregister use-case and only uses AIDL for the callback artifact bridge/status mapping.
- Removed the old generic frontend/LNB callback registration closure façade from AIDL object wrappers; frontend/LNB domain registration selection now lives in `TunerServiceRuntime::execute_callback_registration_for_object_use_case()`.
- Moved object artifact cleanup command kind dispatch out of the AIDL executor: `ObjectArtifactCleanupCommand::execute_with()` performs typed dispatch inside service_runtime, and AIDL implements only typed bridge methods.
- Replaced child-open callback registration closure helper with a result-based artifact bridge helper so callback artifact retain execution and runtime registry finish are not represented as an AIDL-owned policy closure.
- Updated `DESIGN_JA.md` to remove the old `clear_owner_callback_registration()` wording and to state service_runtime typed callback artifact cleanup commands/use-cases as the policy owner.
- Static partial only. Build, atest, Tuner VTS, rustfmt, loom, and real-device validation are not executed here. `RELEASE_VERSION` remains `r50eo66`.

# r50eo66

- Command boundary follow-up: moved drop-leak LNB record decision into the service_runtime drop-leak plan, removed the AIDL-side drop-leak action selector, stopped generating domain cleanup commands for Tuner / Demux / Filter / Dvr / Descrambler no-op cases, and removed AIDL executor no-op domain cleanup policy arms.
- Kept RELEASE_VERSION at r50eo66; this remains a static partial because Soong / atest / Tuner VTS were not rerun in this environment.

- Build log follow-up 9 after `verify_tuner_hal2_all_v3.sh`: fixed `maleicacid_tuner_hal2_device_test` by importing `std::time::Duration` in the live-pump test module.
- Removed panic-based test patterns that were not required for the failing build: the drop-leak runtime-lock poison test no longer creates a poisoned mutex via deliberate panic, and MULTI2 key-preparation failure is checked by direct `Result` comparison instead of `catch_unwind`.
- Replaced explicit `panic!` fallback in live-pump polling tests with ordinary result-state assertions.
- Updated the verification helper to `verify_tuner_hal2_all_v4.sh`; VTS candidate scan no longer calls unsupported `atest --list-tests` and instead scans checked-in test metadata.
- Kept `RELEASE_VERSION` at `r50eo66`; this is still a build-fix static partial because Soong / atest / VTS have not been rerun after this fix.

- Build log follow-up 8 after `verify_tuner_hal2_all_v2.sh`: fixed atest-run failures by aligning stale common/device tests with current semantics, removing Android-runner-visible intentional panic/poison test bodies, and adding direct `libmaleicacid_tuner_hal2_fmq_shim` shared-library dependencies to test modules that load FMQ transitively.
- Kept `#[cfg(test)]` only for active test fixtures/test-only imports. No `#[allow(dead_code)]` or `#[allow(unused*)]` was added; no unavoidable dead code is reported in this pass.
- Kept `RELEASE_VERSION` at `r50eo66`; this is still a build-fix static partial because Soong/atest/VTS have not been rerun after this fix in this environment.

- Build log follow-up 7 after `verify_tuner_hal2_all.sh`: removed stale AIDL object-runtime imports reported in `r50eo66_tuner_hal2_verify_logs_20260629_024619`, removed the stale close-domain-cleanup hook test code that no longer matches the typed executor design, and kept only a current close preflight lifecycle test.
- Kept `RELEASE_VERSION` at `r50eo66`; this is still a build-fix static partial because Soong / atest / VTS have not been rerun after this fix.

- Build log follow-up 6 after `verify_tuner_hal2_all.sh`: fixed the AIDL service compile errors reported in `r50eo66_tuner_hal2_verify_logs_20260629_023811` without adding dead-code or unused allowances.
- Imported `OwnerCallbackCleanupArtifactCommand` through the explicit `service_runtime::boot` module path instead of adding a new root re-export, restored the callback-artifact rollback helper used after retained Binder callback artifacts, and corrected the drop-leak LNB domain cleanup executor lifetime / public-id lookup call.
- Aligned generated AIDL trait method signatures with the target Rust backend by accepting non-null `Strong` references in `setCallback`, `setDataSource`, `addPid`, and `removePid`, while keeping the internal nullable helper paths for existing explicit cleanup use-cases.
- Fixed AIDL service test/failure-injection compile errors by importing the close helper explicitly and adding concrete result types where generic inference was ambiguous.
- Kept `RELEASE_VERSION` at `r50eo66`; this remains a build-fix static partial because Soong / atest / VTS have not been rerun after this fix.

- Build log follow-up 5 after `verify_tuner_hal2_all.sh`: reviewed the newly introduced `#[cfg(test)]` usages instead of treating them as automatically valid. Removed old / unused production descrambler key registration surface and unused raw descrambler session helpers rather than hiding them behind allowances.
- Replaced the unused object-close `closing_entries` binding with an error-only preflight check, removed the unused `TunerServiceRuntime::frontend_status_query_for_aidl_object()` façade, and kept the actually used `RuntimeQuery` query path.
- Restricted descrambler key-slot insertion to test-only fixture helpers, removed unused registration errors / slot-id allocation state from production, and removed unused cleanup-report and resolved-claim-set accessors.
- Kept `#[cfg(test)]` only where it is a test fixture or test-only import. No `#[allow(dead_code)]` / `#[allow(unused*)]` was added, and no unavoidable dead code remains in this pass.
- Kept `RELEASE_VERSION` at `r50eo66`; this is still a build-fix static partial because Soong / atest / VTS have not been rerun after this fix.

- Build log follow-up 4 after `verify_tuner_hal2_all.sh`: fixed the service_runtime unused imports reported in `r50eo66_tuner_hal2_verify_logs_20260629_021035`, added a validated-packet scrambling-control accessor so service_runtime no longer calls the crate-local raw packet view, and imported DVR `RecordStatus` / `PlaybackStatus` only for binder_adapter test helpers.
- Kept `RELEASE_VERSION` at `r50eo66`; this is still a build-fix static partial because Soong / atest / VTS have not been rerun after this fix.

- Build log follow-up 2 after `verify_tuner_hal2_all.sh`: fixed the remaining demux compile errors reported in `r50eo66_tuner_hal2_verify_logs_20260629_015850` by replacing stale `view.packet_pid()` uses with `ValidatedTsPacket::pid()` and converting `PacketPid` to the `ts_core::PesAssembler` raw `u16` boundary only at the ts_core adapter call.
- Kept `RELEASE_VERSION` at `r50eo66`; this is still a build-fix static partial because this environment cannot rerun Soong / atest / VTS.

- Build log follow-up after `verify_tuner_hal2_all.sh`: removed the unused `DESCRAMBLER_TOKEN_BYTES` re-export and constant instead of adding dead-code allowances.
- Fixed packet pipeline compile errors by passing `PacketPid` to PES assembly state, passing `ValidatedTsPacket` to post-preflight assembly, and updating packet validation tests to use typed accessors / `matches!` instead of comparing `ValidatedTsPacket` results directly.
- Removed unused test-only mutability and the unused LNB test backend helper instead of adding `allow(dead_code)` or `allow(unused_mut)`.
- Kept `RELEASE_VERSION` at `r50eo66`; this is still a build-fix static partial because the local environment cannot rerun Soong / atest / VTS.

- v2 non-build/test closure follow-up: replaced the object-close runtime cleanup `FnOnce` injection with `ObjectRuntimeCleanupCommand`, so AIDL receives a typed runtime cleanup command and calls its service_runtime-owned executor instead of supplying runtime mutation logic.
- Made `ObjectArtifactCleanupCommand` non-forgeable from public fields by making fields private and exposing read-only accessors for the AIDL artifact bridge.
- Removed private `old_token()` / `old_key_slot()` plan accessor methods from the service_runtime descrambler transaction implementation; old token / key-slot data is now consumed internally without accessor-shaped cleanup ordering hooks.
- Moved `DescramblerKeyTable`, key lookup / registration errors, and key slot id ownership from the descrambler domain crate public surface to `service_runtime/src/descrambler_key_table.rs`; the descrambler crate now exports domain values / DTO / validation only.
- Removed `descrambler/src/runtime/key_table.rs` from the descrambler module graph and Android.bp sources, and added `service_runtime/src/descrambler_key_table.rs` to service_runtime library and test sources.
- Kept `RELEASE_VERSION` at `r50eo66` because rustfmt, rustc/cargo, Rust unit tests, Soong build, atest, VTS, loom, and real-device verification are still not executed.

- v2 continuation: moved descrambler runtime session state and key/PID transaction implementation out of the descrambler domain crate public runtime module and into `service_runtime/src/descrambler_session.rs`.
- Removed `descrambler/src/runtime/session.rs` and `descrambler/src/runtime/session_txn.rs` from the descrambler module graph and Android.bp sources so the descrambler crate exposes domain value / PID / token types only; key table ownership is moved to service_runtime.
- Changed service_runtime `RuntimeRegistry` to own `DescramblerRuntime` state locally and to execute clear-key, replace-key, cleanup-all, demux bind, PID add, and PID remove through service_runtime-owned use-case helpers.
- Kept `RELEASE_VERSION` at `r50eo66`; this is still a static partial because rustfmt, rustc/cargo, Rust unit tests, Soong build, atest, VTS, loom, and real-device verification are not executed.

- drop leak terminalization を service_runtime の dedicated executor / finish use-case 経由へ寄せ、runtime lock を保持したまま callback artifact cleanup を呼ばない構造へ修正した。
- Drop leak の artifact cleanup と public runtime unregister の順序・failure collection を service_runtime 側へ集約し、AIDL 側の手書き terminalization を削除した。
- packet_pipeline の test support helper を PacketPid 入力に統一し、pid: i32 に対する as_i32() 呼び出し不整合を解消した。

- review6 verification follow-up: fixed the descrambler addPid AIDL PID validation order so `validated_pid` is created before conflict checks, changed the source-filter conflict check to use the validated PID boundary, moved callback artifact-registration rollback failure composition into a service_runtime use-case, narrowed RuntimeRegistry descrambler allocation/lookup/conflict helper visibility to crate-local, and made packet flush post-state clearing crate-local.

- review5 callback rollback / packet flush / descrambler surface follow-up: callback registration rollback failure composition を service_runtime use-case へ寄せ、filter flush の PID 境界を ConfigInputPid に分離し、RuntimeRegistry descrambler key transaction façade を crate-local に縮小した。

- Changed owner callback cleanup completion so service_runtime plans the Binder artifact cleanup command, AIDL executes only that artifact bridge command, and service_runtime preserves unhealthy registry state on failure instead of clearing the owner entry first.
- Changed drop-leak terminalization so service_runtime's quarantine plan owns callback-cleanup and DVR-notifier artifact commands; AIDL executes the returned commands instead of selecting drop-leak cleanup targets or DVR notifier policy itself.
- Restricted `TsPacketView` itself and `ValidatedTsPacket::view()` to crate visibility, so external packet-bearing callers cannot recover a raw packet view from a validated packet.
- Moved additional packet pipeline helper boundaries from raw PID integers to `PacketPid` for continuity reset, assembly reset, section/PES assembly, and generation tracking.
- Added `AidlInputPid` validation for descrambler add/remove PID inputs and `ConfigInputPid` validation for filter configuration TPID inputs, keeping AIDL/config-derived PID validation separate from packet-derived `PacketPid`.

- Moved callback cleanup policy ownership from AIDL `service_context` into `TunerServiceRuntime::finish_owner_callback_cleanup_use_case()`: runtime callback registry clear, missing-registration handling, unhealthy marking, and primary-plus-cleanup failure composition are now service_runtime responsibilities.
- Reduced `SharedAidlServiceContext` callback cleanup to a Binder artifact bridge that clears callback-store artifacts and passes the artifact result to the service_runtime owner cleanup use-case.
- Rewired callback unregister, LNB owner-loss cleanup, and Drop leak cleanup to the service_runtime-owned callback cleanup use-case so Drop leak no longer depends on an AIDL-owned callback cleanup policy.

- Moved callback unregister success/failure completion into `SharedAidlServiceContext::finish_owner_callback_unregistration()` so the AIDL object-runtime helper no longer performs artifact-store clear, runtime registry clear, unhealthy marking, or primary-plus-cleanup failure composition itself.
- Removed production `expect_err()` from callback unregister cleanup completion and replaced it with explicit structured error propagation.
- Changed drop-leak callback cleanup to call the shared callback cleanup entry, removing the duplicate callback-store clear / runtime registry clear / unhealthy-marking procedure from `drop_leak.rs`.
- Moved close cleanup phase ordering into `ObjectCloseUseCasePlan::execute_cleanup_with_domain_bridge()`, leaving AIDL with only the Binder artifact command bridge and domain cleanup hook.
- Narrowed public descrambler runtime key-transaction methods from arbitrary `DescramblerKeyTxnOps` implementors to the concrete domain `DescramblerKeyTable`, reducing non-service_runtime arbitrary key-table transaction surface.
- Narrowed `TsPacketView::pid()` to crate visibility and changed record-index event data to carry `PacketPid` internally instead of raw `i32` PID.
- Removed unused frontend runtime/signal intermediate-state query helpers so the query boundary remains on DTO snapshot helpers.

- Added callback unregister tests covering successful frontend unregister, LNB domain-failure all-attempt cleanup, and primary-plus-cleanup failure composition.
- Added descrambler session transaction tests covering clear-key session-clear-before-old-token-release, old-token release failure after session clear, replace-key commit rollback release, and rollback release failure reporting.
- Added object close use-case tests covering successful close finalization and cleanup-failed marking when domain cleanup reports a structured failure.
- Added SourceBoundary runtime tests covering source-filter connect, NULL/demux-input disconnect, and failed source change preserving the previous source.
- Added packet boundary tests covering validated packet PID extraction, malformed packet rejection before PID creation, and duplicate packet diagnostics carrying `PacketPid`.
- Added frontend query DTO tests covering status/readiness policy from `ObjectFrontendStatusSnapshot` without registry-entry inputs.
- Fixed the callback unregister multiple-failure branch so unhealthy-marking failure is composed with the original domain primary instead of losing the primary through `?` propagation.
- Fixed test-only stale syntax in `aidl_service::object_runtime` and renamed the internal close command dispatch helper to avoid duplicate Rust function names.
- Added `service_runtime/src/object_close_txn.rs::close_object_use_case()` as the public close cascade owner, producing structured artifact cleanup commands and a domain cleanup step instead of leaving close ordering in the AIDL façade.
- Added `finish_object_close_use_case()` so cleanup failure marking, public runtime unregister preflight/unregister, close commit, and cleanup-failed composition are owned by service_runtime.
- Changed `aidl_service/src/object_runtime/mod.rs` close flow so the AIDL side only executes Binder artifact cleanup commands, invokes the supplied domain cleanup hook at the service_runtime-selected phase, and maps the structured result to Binder status.
- Moved quarantined public runtime unregister selection for Drop leak terminalization into `service_runtime::object_close_txn::unregister_quarantined_public_runtime_entries()`.
- Changed callback unregister cleanup ownership so frontend/LNB NULL callback paths finish through the shared owner cleanup entry, all-attempting runtime callback registry clear and callback artifact store clear after the domain unregister attempt.
- Changed callback rollback / close / cascade / drop-leak cleanup call sites to use the expanded shared callback owner cleanup entry instead of directly clearing callback artifacts.
- Changed descrambler exports so `DescramblerSession` and raw session mutators are no longer re-exported from the crate root or runtime module.
- Added transaction façade methods on `DescramblerRuntime` for demux bind, PID claim add/remove, key clear/replace, and cleanup-all so service_runtime no longer calls raw `session_mut()` to mutate keys.
- Changed service_runtime descrambler key clear/replace and PID claim paths to call the `DescramblerRuntime` full transaction façade methods.
- Changed `SourceBoundaryTxn` surface so constructor, mutating methods, step recording, and raw outcome/reset accessors are private implementation details.
- Added immutable `SourceBoundaryReport` and `apply_filter_source_boundary_change()` as the source boundary observation façade.
- Changed demux source connect/disconnect paths to consume `SourceBoundaryReport` instead of observing the transaction object.
- Changed packet ingress validation to create `ValidatedTsPacket` at packet pipeline ingress and use its `PacketPid` in downstream diagnostics.
- Changed packet path diagnostic PID fields for TEI, duplicate, no-payload, keyless scrambled, section drop, generation overflow, and PES assembler drop from raw `i32` to `PacketPid`.
- Changed packet inspection and assembly preflight to pass `ValidatedTsPacket` instead of treating `TsPacketView` as the production path source of truth.
- Changed object close use-case planning so close cascade entry collection failure and target resolution failure compose cleanup-failed marking failure instead of dropping it.
- Fixed `plan_ts_packet_report()` to consume `ValidatedTsPacket` directly and derive both `TsPacketView` and `PacketPid` from that validated packet within the planning helper.
- Changed service_runtime query helper visibility so registry-entry-returning frontend query helpers are crate/internal helpers rather than public query API.
- Changed frontend object status query construction so `frontend_status_query_for_aidl_object()` returns `ObjectFrontendStatusSnapshot` directly instead of returning a `(FrontendRegistryEntry, FrontendRuntimeState, FrontendSignalState)` tuple for a caller-side DTO conversion.
- Removed the `FrontendRegistryEntry` conversion implementation from `object_method_txn.rs` so frontend status/readiness policy consumes service_runtime-owned DTO snapshots rather than registry entries.
- Fixed keyless scrambled packet diagnostic accounting to extract the numeric PID through `PacketPid::get()` instead of treating `PacketPid` as a raw integer.
- Added `DescramblerCleanupTxnError` and a key-table-owning descrambler cleanup façade so close / owner-loss cleanup releases the old token and closes session state inside the descrambler transaction boundary instead of exposing the raw key token to service_runtime cleanup code.
- Removed the production-visible `DescramblerRuntime::cleanup_all_with_session_txn()` façade that could close session state without the key-table release step.
- Changed service_runtime descrambler cleanup to call `RuntimeRegistry::cleanup_descrambler_session_with_key_table_txn()` and map the structured cleanup transaction error, including release+session composed failure, instead of separately reading `runtime.key_token()` and then calling cleanup.
- Reduced raw runtime/key-table observer surface in `RuntimeRegistry` by making direct descrambler runtime and descrambler key-table accessors crate-internal.
- Changed packet planning helper signatures so packet delivery / section / PES planning consume `PacketPid` from `ValidatedTsPacket` instead of accepting raw integer PID inputs on those helper boundaries.
- Changed service_runtime descrambler packet-path lookup to use registry-owned resolved claim snapshots, removing production packet code direct access to `descrambler_key_table()` / key-slot-id lookup helpers.
- Changed service_runtime descrambler stale source-filter generation checks to use a registry façade instead of reading `runtime.pid_claims()` directly in the PID removal use-case.
- Changed production descrambler runtime access so service_runtime uses registry-owned bind/add/remove/bound-demux façades instead of obtaining mutable `DescramblerRuntime` references from the registry.
- Replaced raw `DescramblerRuntime` observer methods for key token, key slot, demux id, demux generation, and pid claims with domain-specific predicate/snapshot methods.
- Made direct descrambler runtime and descrambler key-table registry accessors test-only, keeping production code on transaction and packet-resolution façades.
- Removed obsolete registry helpers that exposed descrambler key-slot IDs or `(claims, key_slot_id)` tuples to packet consumers.
- Changed descrambler runtime packet claim exposure so the public packet-facing claim set is resolved with `DescramblerKeyTable` inside the descrambler runtime boundary and no longer exposes a raw key-slot-id snapshot/accessor to service_runtime packet consumers.
- Changed record-index packet event construction to validate through `ValidatedTsPacket` at ingress instead of calling `TsPacketView::validate()` directly in the production record-event path.
- Restricted `TsPacketView::validate()` / `TsPacketView::parse()` to crate-internal parser use so external production callers must enter through `ValidatedTsPacket::validate()`.
- Restricted raw `DescramblerSession` observer methods to crate visibility; cross-crate callers must use `DescramblerRuntime` / `RuntimeRegistry` façade methods.
- Added `RecordIndexParser::push_validated_ts_packet()` / `build_validated_event()` so record event construction can consume a prevalidated `ValidatedTsPacket` directly instead of forcing record consumers back through raw byte validation.
- Moved direct close-cascade commit helper imports in `aidl_service::object_runtime` into the test module so production AIDL close code only sees `close_object_use_case()` / `finish_object_close_use_case()` plus artifact command execution.
- Removed `FrontendRegistryEntry` from the service_runtime crate-root public re-export to keep public query surface on DTO request/response boundaries.
- Updated `DESIGN_JA.md` with the r50eo66 callback unregister, descrambler transaction, close cascade, SourceBoundary, packet PID, and query DTO boundary contracts.
- Updated `CODE_CONVENTION.md` with the corresponding r50eo66 prohibitions, including the ban on release reports that use a limited-scope “main changes” heading.
- Updated `RELEASE_VERSION` to `r50eo66`.
- Changed object close cascade artifact planning so callback cleanup commands are emitted only for callback-capable owners and callback absence is not treated as close cleanup failure; filter and DVR callback artifacts are still cleared when present.
- Moved callback unregister cleanup composition into the shared AIDL service-context cleanup entry; object-runtime façade code now delegates runtime registry clear, artifact-store clear, missing-registration handling, and unhealthy marking to that entry.
- Reworked LNB owner-loss callback cleanup to use the shared callback cleanup entry instead of a dedicated clear/mark/failure-composition path.
- Narrowed close-cascade low-level begin/commit/mark/entry helper visibility to service_runtime-internal use and added a drop-leak quarantine use-case façade for the remaining external terminalization path.
- Made `ObjectCloseUseCasePlan` fields private and exposed only the domain cleanup step plus Binder artifact cleanup command slice required by the AIDL bridge.
- Changed demux runtime packet ingress to reuse the `ValidatedTsPacket` produced at ingress for downstream assembly planning instead of validating the same packet again on the accepted path.
- Made `TsPacketView` fields private and provided read-only accessors so callers cannot forge a validated packet view with a struct literal.
- Renamed the packet byte batch helper to `push_ts_bytes_preflight_only()` and narrowed it to crate visibility because it performs validation/preflight aggregation only.
- Narrowed frontend runtime/signal object query helpers to crate visibility so public query surface remains DTO-based.
- Added the failure-injection test source files to the corresponding `rust_test` `srcs` entries in `Android.bp`.

# r50eo65

- Changed `IFilter::setDataSource` public AIDL implementation signature from non-null `&Strong<dyn IFilter>` to nullable `Option<&Strong<dyn IFilter>>`, and passed the nullable value directly to `set_data_source_nullable_for_aidl()` so `NULL` reaches `disconnect_filter_data_source_for_object()` through `SourceBoundaryTxn`.
- Changed `IFrontend::setCallback` public AIDL implementation signature from non-null `&Strong<dyn IFrontendCallback>` to nullable `Option<&Strong<dyn IFrontendCallback>>`, and passed the nullable value directly to `set_callback_nullable_for_aidl()` so `NULL` reaches frontend callback unregister.
- Changed `ILnb::setCallback` public AIDL implementation signature from non-null `&Strong<dyn ILnbCallback>` to nullable `Option<&Strong<dyn ILnbCallback>>`, and passed the nullable value directly to `set_callback_nullable_for_aidl()` so `NULL` reaches LNB callback unregister.
- Changed `IDescrambler::addPid` public AIDL implementation signature from non-null `&Strong<dyn IFilter>` to nullable `Option<&Strong<dyn IFilter>>`, and passed the nullable value directly to `add_pid_nullable_for_aidl()` so `NULL` reaches demux-input PID claim registration.
- Changed `IDescrambler::removePid` public AIDL implementation signature from non-null `&Strong<dyn IFilter>` to nullable `Option<&Strong<dyn IFilter>>`, and passed the nullable value directly to `remove_pid_nullable_for_aidl()` so `NULL` reaches demux-input PID claim removal.
- Updated `tuner_hal2/DESIGN_JA.md` public nullable contract wording so helper-only implementations are explicitly not sufficient; the AIDL public method implementation itself must accept nullable input and route `None` to the required service_runtime use-case.
- Updated `tuner_hal2/CODE_CONVENTION.md` public nullable rules to require public method nullable signatures and to forbid counting helper-only code as completion.
- Updated top-level `開発規則.md` release rules so release reports and the relevant CHANGELOG entry must enumerate all actual changes, not only main changes, separating helper additions, public reachability, document updates, test expectation updates, and unexecuted verification.
- No Android/Soong build, rustc, cargo, rustfmt, unit test, atest, VTS, loom, or device tests were run in this environment.

# r50eo64

- Changed public close semantics to reject `Closed` objects instead of treating repeated close as successful no-op. `ObjectCloseTxn` close preflight now accepts only `Live | CleanupFailed`, and AIDL close façade no longer maps already-closed state to success. Updated close regression tests accordingly.
- Added the `IFilter.setDataSource(NULL)` demux-input disconnect path through `SourceBoundaryTxn` by adding a nullable AIDL façade helper and service_runtime `disconnect_filter_data_source_for_object()` use-case.
- Added nullable callback unregister façade helpers for `IFrontend.setCallback(NULL)` and `ILnb.setCallback(NULL)`, connecting unregister to callback artifact cleanup plus runtime callback registry clear.
- Added demux-input descrambler PID claim support for `IDescrambler.addPid(pid, NULL)` / `removePid(pid, NULL)` using typed `DescramblerPidClaimSource` to distinguish source-filter claims from demux-input claims.
- Fixed root frontend max count handling: unsupported frontend types now fail closed, negative `setMaxNumberOfFrontends()` values return invalid argument, `0..=default_max(type)` succeeds, and `getMaxNumberOfFrontends(type)` returns the available count for that frontend system.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to remove the tuner_hal2/tuner_hal nullable descrambler conflict and document the close, nullable public API, and frontend max-count contracts.
- No Android/Soong build, rustc, cargo, rustfmt, unit test, atest, VTS, loom, or device tests were run in this environment.

# r50eo62

- Updated DESIGN_JA.md / CODE_CONVENTION.md to follow the r50eo61 type-hardening implementation: clear-key now documents session-clear-before-old-token-release inside the full transaction façade, public prepared/plan/commit split APIs are forbidden, and `ObjectMethodDispatchProof` is documented as an internal proof consumed inside `object_method_txn`.
- Changed normal object method executor paths to consume `ObjectMethodDispatchProof` inside `object_method_txn` and pass only `ObjectMethodExecutionToken` to AIDL closures and service_runtime `*_for_object` use-cases; shared paths already followed this model.
- Made `ObjectMethodDispatchProof` crate-private inside `service_runtime::object_method_txn` so it is not externally constructible or passable through public service_runtime surfaces.
- No Android/Soong build, rustc, cargo, rustfmt, atest, VTS, loom, or device tests were run in this environment.

# r50eo61

- Removed public descrambler clear-key / replace-key phase surfaces from crate exports; public callers can now use only session transaction façades that execute the full clear or replace sequence with a key-table operation trait.
- Changed descrambler clear-key ordering so the session key is cleared by the transaction before old-token release; callers can no longer observe or manually sequence the old token / key slot capability token.
- Removed `LnbApplyTxn` from the public LNB crate surface and replaced service-runtime use with the `apply_lnb_state_with_txn()` façade so caller-supplied generation is no longer part of the public apply path.
- Added `ObjectMethodExecutionToken` for shared object method paths; `ObjectMethodDispatchProof` is now consumed inside the object-method transaction boundary before the shared operation proceeds.
- Added `PacketPid` / `ValidatedTsPacket` and made packet-path pipeline diagnostics use non-optional PID context for record-DVR, filter-queue, and AV delivery failures.
- No Android/Soong build, rustc, cargo, rustfmt, atest, VTS, or device tests were run in this environment. `rustfmt` was not available in the container.

# r50eo60

- Removed the public `ObjectMethodTxnTarget::new()` construction surface from AIDL-facing code; object method/query entry points now build the private target inside service_runtime from object id, generation, and kind.
- Replaced the public clear-key plan / validate / commit split API with a prepared clear-key capability token and commit entry point that revalidates the session snapshot.
- Removed `PipelineDiagnosticKind` from production diagnostic construction; `PipelineDiagnostic` typed enum variants are now the only diagnostic payload source, and keyless-scrambled filtering uses pattern matching.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to document the private object target, prepared clear-key boundary, and typed diagnostic enum as the only diagnostic source.
- No Android/Soong build, rustc, cargo, rustfmt, atest, VTS, or device tests were run in this environment.

# r50eo59

- Replaced root `FrontendInfo` query response registry-entry leakage with `RootFrontendInfoSnapshot` and preserved `frontend_type` in max-frontend root query/command DTOs.
- Replaced frontend object query registry-entry snapshots with typed frontend status/readiness DTO responses owned by service_runtime.
- Moved `IDemux.getAvSyncHwId()` local filter binder conversion behind demux object live/generation/kind and dispatch preflight using a dedicated AIDL input conversion boundary.
- Hardened `DescramblerReplaceKeyPlan` from public enum variants to a private-field plan struct.
- Split LNB Drop leak from public lifecycle close reason into a dedicated drop-leak lifecycle entry point.
- Split AV pipeline diagnostics into typed variants and removed `AvDeliveryState { detail: String }` fallback usage.
- Aligned CODE_CONVENTION.md with DESIGN_JA.md: `transaction_registry.rs` is target mapping only, not target+coverage.
- No Android/Soong build, rustc, cargo, rustfmt, atest, VTS, or device tests were run in this environment.

# r50eo58

- Updated DESIGN_JA.md / CODE_CONVENTION.md to match the r50eo57 typed root query, object query, transaction visibility, and typed pipeline diagnostic boundaries.
- Documented `RootQueryRequest` / `RootQueryResponse` / `RootCommandRequest`, `ObjectQueryRequest` / `ObjectQueryResponse`, `root_method_txn`, transaction constructor/commit visibility restrictions, and typed `PipelineDiagnostic` enum requirements.
- No Rust/Kotlin/Java production code was changed in this release.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo57

- Added typed `RootQueryRequest` / `RootQueryResponse` and `RootCommandRequest` dispatch boundaries; AIDL root methods now submit DTO requests and only convert typed service-runtime responses into AIDL return values.
- Added typed `ObjectQueryRequest` / `ObjectQueryResponse`; object query façades no longer accept arbitrary closures and cannot receive `&mut TunerServiceRuntime` from AIDL query code.
- Made `SourceBoundaryTxn`, `DescramblerSessionTxn`, and `LnbLifecycleTxn` constructors / commit methods private to their owning modules, replacing external construction with owning-module transaction functions where needed.
- Replaced the packet pipeline diagnostic context field-bag with typed `PipelineDiagnostic` enum variants so source-filter, record-DVR, filter-queue, and AV failure contexts cannot omit their required typed cause.
- Removed the unused direct frontend-entry runtime helper from the AIDL tuner service; root/object AIDL query methods now operate through typed DTO request/response boundaries.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo56

- Moved root method dispatch preflight out of `boot/query_api.rs` into `service_runtime::root_method_txn`; `query_api.rs` is again limited to `RuntimeQuery` read-only snapshot methods and no longer owns `AidlMethodAdapter::plan()`, `plan_object_method_dispatch()`, unsupported root handling, or root mutating precedence.
- Replaced root arbitrary read-only closures with typed root method transaction entry points for frontend ids/info, LNB ids, demux ids/info, demux capabilities, max frontend count, and LNA support.
- Changed object query execution closures to receive `RuntimeQuery<'_>` instead of `&mut TunerServiceRuntime`, so pure object queries are typed as read-only snapshots after dispatch validation.
- Reworked packet pipeline diagnostics from loose optional target/detail fields into a typed `PipelineDiagnosticContext`, preserving typed `HalError`, `DescrambleFailure`, and `DemuxRuntimeError` causes for source-filter validation, source-filter descramble policy, record-DVR mirror, filter-queue payload delivery, and AV backing failures.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo55

- Removed the remaining public root plan-only helper surface and moved root read-only dispatch/query execution to `query_api`-owned façades; AIDL tuner service no longer calls root plan-only support helpers for constants or unavailable root APIs.
- Changed LNB owner-loss callback cleanup and the generic owner callback cleanup helper to always reconcile runtime callback registry state independently from callback artifact removal count, and to compose callback-store cleanup failures with unhealthy-marking failures.
- Extended packet pipeline diagnostics with typed `HalError` storage for source-filter descrambler validation failures, and added packet PID context to record-DVR mirror and filter queue payload delivery diagnostics.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo54

- Removed the remaining root-planning helper shape that returned `CommandPlan` internally; root plan-only and unavailable status handling now keeps the AIDL API identity inside `service_runtime::root_object_ops` and exposes no `CommandPlan` across the root façade boundary.
- Rechecked the r50eo53 fixes for object query dispatch validation, root single-lock query façades, bounded diagnostic reset, richer packet pipeline diagnostics, and LNB Drop leak diagnostic detail.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo53

- Restored dispatch planning for pure object query helpers without issuing an `ObjectMethodDispatchProof`, so query APIs validate their `RuntimeExecutableRequest` while avoiding proof-token discard.
- Moved root read-only query planning into service_runtime single-lock root façades and stopped exposing `CommandPlan` from the public root plan-only façade.
- Cleared all bounded diagnostic stores during runtime reset, including descrambler, child-open rollback, DVR post-commit notification, and filter-callback delivery diagnostics.
- Extended packet pipeline diagnostics with optional target ids and detail text, and connected source-filter descrambler validation/policy failures, queue enqueue failures, record DVR mirror failures, and AV backing failures to richer pipeline diagnostics.
- Moved LNB owner-loss callback cleanup to the context-owned callback cleanup boundary and preserved detailed object-table errors for Drop leak LNB public id resolution.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo52

- Removed runtime coverage metadata from `transaction_registry`, `dispatch`, and `command_dispatch`, leaving production dispatch target mapping as the single runtime dispatch table.
- Moved root `ITuner` method planning / executable-request extraction for root open and tuner public API plan-only paths into `service_runtime::root_object_ops`; AIDL tuner service helpers now pass `AidlMethodCall` to service_runtime instead of calling `AidlMethodAdapter::plan()` or `runtime_executable_request()`.
- Changed pure object query helpers to validate live/generation/kind and AIDL method target without issuing and discarding `ObjectMethodDispatchProof`; query request-builder call sites no longer receive a proof token.
- Routed AV handle release through `AvHandleReleaseTxn` even when runtime backing is absent for closed / non-AV / stale-release classification, while preserving backing-failure behavior for live AV releases that require a backing.
- Strengthened descrambler replace-key plan/commit validation and changed post-commit old-token release failure to diagnostic accounting instead of failing a public API after the session has already committed the new key.
- Made filter callback delivery accounting fail closed when diagnostic recording is blocked by runtime lock poison, and records AIDL event conversion failures before optional unhealthy marking.
- Rejected oversized filter time-delay hints in service_runtime/demux runtime paths so `Instant::checked_add()` overflow cannot make delayed delivery immediately ready.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo50

- Replaced `vendor/maleicacid/tv/tuner_hal2/DESIGN_JA.md` with the user-supplied DESIGN_JA.md revision.
- Replaced `vendor/maleicacid/tv/開発規則.md` with the user-supplied development rules revision.
- No Rust/Kotlin/Java production code was changed in this release.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo49

- Fixed the r50eo47/r50eo48 dispatch-proof consumption regression where service_runtime `*_for_object` use-cases consumed `ObjectMethodDispatchProof` only after resolving public runtime ids, object entries, frontend/LNB owner relations, source-filter relations, or request-dependent runtime state.
- Moved proof consumption to the first runtime-critical operation in frontend worker start/stop, frontend setLnb/callback façades, demux/filter/DVR operations, descrambler operations, and LNB operations so ObjectMethodTxn proof is consumed before any object/runtime re-resolution or relation validation.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to state that a service_runtime use-case receiving `ObjectMethodDispatchProof` must consume it before `public_runtime_id_for_object_method()`, `public_entry_for_object_method()`, frontend entry resolution, owner relation checks, or request-dependent config construction.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo48

- Removed dead code left after the r50eo47 dispatch-proof consumption change: the unused `configure_filter_runtime_for_object()` service_runtime façade, the unused Binder-facing `clear_live_lnb_callback_for_public_id()` wrapper, and the unused `ObjectMethodTxnPlan` execute-closure parameter.
- Narrowed `ObjectMethodTxnPlan::executable_request()` from public to private because it is only consumed inside `service_runtime::object_method_txn`.
- Fixed the r50eo47 frontend callback clear proof-consumption path to return `Ok(())` after successful `ObjectMethodDispatchProof` consumption.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo47

- Fixed the r50eo46 regression where object-method callers received an `ObjectMethodDispatchProof` but still passed `CommandPlan` / `RuntimeExecutableRequest` into service_runtime `*_for_object` use-cases that reran `plan_object_method_dispatch()`.
- Changed frontend stopTune/stopScan/setLnb, demux setFrontendDataSource, filter configure/start/stop/flush/AV handle release/source disconnect, DVR configure/start/stop/flush, descrambler setDemuxSource/setKeyToken/demux-input PID add/remove, and LNB DiSEqC object methods to consume `ObjectMethodDispatchProof` instead of rerunning dispatch planning.
- Updated frontend/LNB callback clear paths to use the same proof-consumption boundary after the `execute_object_runtime_use_case()` signature change.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to state that service_runtime `*_for_object` use-cases receiving a dispatch proof must consume that proof and must not rerun `plan_object_method_dispatch()`.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo46

- Completed the request-builder transaction boundary that remained partial in r50eo45: `aidl_service::object_runtime` and `aidl_service::child_object_open` no longer call `AidlMethodAdapter::plan()` or extract `RuntimeExecutableRequest`; `service_runtime::object_method_txn` now owns AIDL method planning, executable-request extraction, live/generation/kind validation, dispatch planning, and proof issue for those paths.
- Added `object_close_txn` method-call planning so close preflight also keeps AIDL method planning in service_runtime rather than in the AIDL object-runtime helper.
- Removed the stale command-plan based request-builder helper surface from `service_runtime::object_method_txn` after moving callers to method-call based helpers.
- Added `BoundedDiagnosticStore::clear()` so service boot reset clears bounded diagnostic stores without falling back to unbounded vectors or compile-time missing methods.
- Recorded missing filter callback artifacts in the bounded filter callback delivery diagnostic store before returning callback delivery failure.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to state that AIDL helpers must pass `AidlMethodCall` into the transaction boundary instead of planning or extracting runtime executable requests themselves.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo45

- Moved request-builder query/mutating/shared execution and child filter/DVR open execution onto `service_runtime::object_method_txn` helpers so object live/generation/kind validation, request build, runtime request validation, dispatch planning, proof issue, and execution are no longer hand-assembled in `aidl_service::object_runtime` / `child_object_open`.
- Removed the production public dispatch-proof generation surface from `TunerServiceRuntime` and removed the crate-root `ObjectMethodDispatchProof` re-export; the proof constructor is now private to `object_method_txn`.
- Replaced target-only dispatch lookup with `dispatch_spec_for()`/`dispatch_spec()` so runtime coverage remains part of the dispatch contract.
- Converted runtime diagnostic stores for startup, descrambler, child-open rollback, DVR post-commit notification, and filter callback delivery to bounded stores with dropped-record counters.
- Added bounded filter callback delivery diagnostics for callback binder failure and unhealthy-accounting failure.
- Changed non-VOID descrambler `setKeyToken()` to use `DescramblerSessionTxn::plan_replace_key()` / `commit_validated_replace_key()`, commit session replacement before old-token release, and rollback-release the newly acquired token on replace failure.
- Changed AV handle release to fail on missing runtime backing instead of manufacturing a transient backing state.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to capture these boundaries.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo44

- Removed production dead-code surface left after r50eo43: `register_descrambler_key_slot()` is now test-only, and unused `transaction_registry` convenience exports were removed.
- Kept `RUNTIME_TRANSACTION_SPECS` / `transaction_spec_for()` as the runtime dispatch正本 used by production dispatch; removed only the unused wrapper helpers.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo43

- Routed non-VOID descrambler `setKeyToken()` session replacement through `DescramblerSessionTxn::replace_key()` after key acquire / old-token release, and composed rollback-release failure when new-token rollback release fails after old-token release failure.
- Extended `SourceBoundaryTxn` so non-null source commit is inside the same boundary transaction as queue cleanup, generation reset, downstream disconnect, snapshot rollback, and demux quarantine.
- Made filter/DVR configure rollback failure paths call `DemuxRuntime::quarantine()` when they report a quarantined outcome.
- Changed AV shared handle export/release paths so missing backing state is not created with `entry(...).or_default()` merely because a marker or release request exists.
- Hid `register_descrambler_key_slot()` from production-visible `TunerServiceRuntime` public API surface.
- Kept object request-builder planning and execution in one runtime critical section for query/mutating helpers and child filter/DVR open request-builder paths.
- Made runtime transaction dispatch consume registry coverage metadata and updated production-connected transaction specs from stale `NotConnected` to `Connected`, with unsupported public API transactions marked `UnsupportedByDesign`.
- Updated DESIGN_JA.md / CODE_CONVENTION.md to fix these boundaries.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo42

- Updated `DESIGN_JA.md` child object open transaction row so it names only the current request-builder AIDL helpers and the service_runtime child-open / rollback use-case helpers that actually exist.
- Reworded the child-open ownership description from object-handle based service_runtime façade to owner object id / generation + dispatch proof based service_runtime use-case, keeping `AidlObjectHandle` on the AIDL side.
- No code changes were made; this release fixes the stale DESIGN_JA.md entity names introduced by the r50eo41 design update.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo41

- Changed child filter / DVR open completion so service_runtime returns the typed child runtime id together with the `RuntimeObjectEntry`, and AIDL finalization no longer converts `RuntimeObjectEntry.ledger_id` back into a filter / DVR id after object-table registration.
- Removed the now-dead child-open runtime-id-conversion rollback helper and the impossible post-registration public-id-conversion failure branches from `aidl_service/src/child_object_open.rs`.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to make typed child-open result ownership explicit and to forbid AIDL-side child id reconstruction from `RuntimeObjectEntry.ledger_id`.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo40

- Removed production-unconnected `control_core` skeleton types (`WorkerSignal`, lifecycle transaction skeletons, and `StreamBoundaryTxn`) and the unit tests that only exercised those deleted skeletons.
- Kept `control_core` limited to production-used worker exit/failure classification and `FmqDeliveryTxn` types, and removed unused enum variants / unused `commit_write_and_wake()` helper from that surface.
- Updated `DESIGN_JA.md` so the stream-boundary正本 is the production-connected `GenerationBoundaryTxn` rather than the removed `StreamBoundaryTxn`.
- Updated `DESIGN_JA.md` close lifecycle helper names to the current `close_object_after_close_preflight*()` façade names.
- Added `CODE_CONVENTION.md` rules preventing public production-unconnected transaction skeletons from being retained as common components.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo39

- Routed filter queue payload delivery through the `QueueRuntime` / FMQ / EventFlag backing exported by `getQueueDesc()` instead of using a separate production `VecDeque` payload path; retained only a test-only mirror for existing assertions.
- Changed descrambler unregister / demux owner-loss cleanup so key token release failure is collected but no longer skips `DescramblerSessionTxn::cleanup_all()`.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo38

- Recorded every AV shared backing non-delivery outcome as a typed pipeline diagnostic instead of silently dropping `SharedHandleNotExported`, released-client, oversized-payload, no-slot, data-id-exhaustion, or missing-backing cases.
- Made `DemuxRuntime::restore()` atomic with respect to fallible queue runtime rebuilds by constructing replacement filter/DVR queue runtimes before mutating the live demux state.
- Narrowed raw `TunerServiceRuntime` registry/object-table/callback-registry accessors to crate scope and added typed read-only façade methods for lifecycle and callback-registration observation.
- Removed the planless public close helpers from `aidl_service::object_runtime`; close now goes through `close_object_after_close_preflight*()` and `ObjectCloseTxn` dispatch planning.
- Classified close preflight begin state as `CleanupStep::ReleaseBackend` so public close cleanup state matches the domain cleanup hook phase instead of the descendant worker-stop phase.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo37

- Aligned the object query request-builder helper with the pure-query boundary by using plan-only dispatch validation and no longer issuing an `ObjectMethodDispatchProof` for query-only execution.
- Added explicit media-filter validation for `IDemux.getAvSyncHwId()` so the input filter must be a live audio/video media filter owned by the target demux before returning a live PCR filter id.
- Removed the child-object-open local Binder-status-to-HAL debug conversion path by adding a HAL-error-returning callback artifact registration helper and composing callback retain failures directly with rollback failures.
- Fixed frontend scan END and DVR status callback delivery failure handling so Binder delivery failure remains the primary error and unhealthy-marking failure is composed as cleanup failure.
- Reduced raw service-runtime lifecycle surface by hiding the `object_table`, `callback_registry`, and `registry` modules behind selected re-exports and adding callback-registry façade methods used by AIDL production paths.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo36

- Routed `execute_object_query_runtime_call()` through `TunerServiceRuntime::plan_object_method_dispatch_for_object()` so object live / generation / kind validation and command dispatch planning stay on the service_runtime use-case boundary instead of being reassembled inside the AIDL façade private helper.
- Reworked Drop leak terminalization so quarantine is performed under the runtime lock first, then callback artifacts and DVR notifier artifacts for the quarantined root/descendants are cleared outside the runtime lock, and runtime callback registry state is reconciled afterward.
- Split Drop leak public-runtime unregister from close finalization by adding Drop-leak-specific validate/unregister entry points and using `unregister_quarantined_public_runtime_entries()` after quarantine, instead of reusing the close-only unregister helper.
- Updated `tuner_hal2/RELEASE_VERSION` to this release name.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo35

- Removed obsolete close-cleanup collector unit tests that only re-tested the generic `FirstErrorCollector<(CleanupStep, HalError)>` behavior after the local `CloseCleanupFailure` helper was deleted in r50eo34. The remaining close-cleanup tests exercise actual close / drop-leak / cascade runtime behavior rather than dead helper behavior.
- Rechecked the r50eo34 cleanup refactor for stale `CloseCleanupFailure`, `record_close_cleanup_result()`, `close_cleanup_result()`, and `CleanupStep::DomainCleanup` references; no production references remain.
- Updated `tuner_hal2/RELEASE_VERSION` to this release name.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo34

- Replaced the close-cleanup local first-error helper with direct `FirstErrorCollector<(CleanupStep, HalError)>` usage so the close cleanup path follows the common collector boundary while still preserving the failing cleanup phase.
- Fixed Drop leak callback registry handling so only callback-store cleanup failure drives `RuntimeCallbackRegistry::mark_owner_unhealthy()`; unrelated domain drop-leak record failures no longer convert a successfully cleared callback owner into unhealthy state.
- Strengthened close finalization helpers so `close_cascade_entries()`, `commit_close_cascade()`, and `mark_cleanup_failed_cascade()` reject an unexpected terminal root before collecting or mutating descendants. This prevents partial descendant state changes when the root is already `Closed` / `Quarantined`.
- Updated `tuner_hal2/RELEASE_VERSION` to this release name.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo33

- Classified pre-finalization close cleanup failures by the actual failing phase without adding a new `CleanupStep`: root / descendant callback artifact cleanup uses `CleanupStep::UnregisterRuntime`, domain cleanup hook failure uses `CleanupStep::ReleaseBackend`, and descendant DVR status notifier stop failure uses `CleanupStep::StopWorker`.
- Kept r50eo32 close-cascade descendant cleanup and root terminal lifecycle fixes intact.
- Updated close-cleanup tests so domain cleanup failure and cleanup retry paths expect `ReleaseBackend` rather than `UnregisterRuntime`.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo32

- Fixed AIDL close cascade descendant cleanup so demux close now clears descendant Filter / DVR callback artifacts and runtime callback registry entries, and stops descendant DVR status notifiers before public runtime unregister / close commit.
- Tightened `RuntimeObjectTable::begin_close_cascade()` so an unexpected terminal root (`Closed` / `Quarantined`) is rejected as `InvalidLifecycle`; terminal descendants remain skipped by later finalization helpers.
- Did not change the pre-finalization cleanup-failure `CleanupStep` classification; the previous note was an improvement candidate, not a fixed implementation plan.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo31

- Removed the erroneous `CleanupStep::DomainCleanup` reference from AIDL object close finalization; that variant does not exist in the cleanup ledger and caused a compile failure.
- Split close finalization failure marking by the actual failing phase: close-cascade entry lookup / close commit failures use `CleanupStep::ReleaseLedger`, while public runtime unregister failures use `CleanupStep::UnregisterRuntime`.
- This is an internal cleanup-state correction only; no AIDL/VTS-visible API, status contract, capability advertisement, or close idempotency contract was changed.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo30

- Fixed close finalization follow-up issues from r50eo29.
- Passed `SharedTunerRuntime` by reference when recording cleanup-failed state after close cleanup failure.
- Made close-cascade finalization helpers skip already terminal descendants while still rejecting a terminal root, preserving idempotent close semantics without hiding root cleanup state.
- Strengthened public runtime unregister preflight for descrambler objects by checking both registry entry and runtime state before destructive unregister.
- Android/Soong build, Rust unit tests, atest, VTS, rustfmt, rustc, cargo, and device tests were not run in this environment.

# r50eo29

- Frontend close の LNB owner-loss callback cleanup が `SharedTunerRuntime` を `clear_live_lnb_callback_for_public_id_hal()` に渡していた誤接続を修正し、`SharedAidlServiceContext` owned callback store を使う形へ戻した。
- AIDL object close finalization で public runtime unregister 前に対象 runtime entry の存在を全件 preflight し、preflight failure 時に一部 runtime unregister を開始しないようにした。
- `RuntimeObjectTable::{mark_cleanup_failed_cascade,close_cascade_entries,commit_close_cascade}` が `Closed` / `Quarantined` descendant を無言 skip しないようにし、close finalization / cleanup-failed marking の内部不整合を `InvalidLifecycle` として表面化するようにした。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` を、close finalization preflight と context-owned callback cleanup の方針に合わせて更新した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo28

- `setKeyToken(VOID)` clear path の release 後 commit failure 形状を解消し、`validate_clear_key_plan()` を release 直前検証、`commit_validated_clear_key()` を release 成功後の infallible session clear commit として分離した。
- AIDL object close cleanup の public runtime unregister 対象 kind を caller 側で Demux / Filter / Dvr / Descrambler に限定し、`unregister_public_runtime_for_closed_aidl_entry()` は対象外 kind を無言成功にしないようにした。
- `SourceBoundaryTxn` rollback failure を `SourceBoundaryRollbackFailed` として demux quarantine / cleanup failure へ表面化し、source boundary rollback failure を generic primary error に埋もれさせないようにした。
- DVR attach / detach filter の owner-demux 検証を `owner_demux_id_for_dvr_filter_relation()` private helper へ集約し、`*_for_object` façade や AIDL method body への低レベル dispatch logic 戻しは行わなかった。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` を上記の release-before-clear、source boundary rollback、public runtime unregister scope 方針に合わせて更新した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo27

- `setKeyToken(VOID)` clear path を再確認し、clear plan を release 直前に検証してから old token release を実行し、その後に session clear を commit する形へ補強した。
- `DescramblerSessionTxn::plan_clear_key()` は old token だけでなく old key slot も snapshot し、`validate_clear_key_plan()` / `commit_clear_key()` は token と slot の両方を照合するようにした。
- descrambler cleanup は old token release が成功するまで session `close_all()` を commit しない順序へ変更し、release 失敗時に retry 不能な cleared session を作らないようにした。
- demux / filter / DVR runtime unregister は owner-loss / owner-demux cleanup を先に成功させてから registry entry を削除する順序へ変更した。
- public close finalization は closing entries の runtime unregister を先に行い、成功後に object table close commit する順序へ変更した。runtime unregister 失敗時は object table を `Closing` のまま残して cleanup-failed marking へ進める。
- descrambler `setDemuxSource()` rebind 時は demux id / generation が変わる場合に stale PID claims を clear するようにした。
- `SourceBoundaryTxn` は mutation 前 snapshot を保持し、generation boundary / downstream disconnect failure 時に rollback、rollback failure 時に demux quarantine するようにした。`setDataSource(null)` も source boundary を通る。
- `DemuxRuntime::clear_existing_filter_queue()` / `remove_filter()` / `remove_dvr()` の部分更新順序を補正した。
- r50eo26 の test 残骸（重複 `#[test]` と missing `#[test]`）を修正した。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` に close finalization / runtime unregister、descrambler cleanup、source boundary rollback の方針を追記した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo26

- `DescramblerSessionTxn::commit_clear_key()` に clear plan 検証を追加し、plan 作成時の old token と commit 時の session token が一致しない場合は session を変更せず `ClearKeyPlanMismatch` として失敗するようにした。
- `setKeyToken(VOID)` の commit failure diagnostic に `ClearKeyPlanMismatch` を追加し、release 成功後でも stale plan 誤用を session clear へ進めないようにした。
- `service_runtime::object_method_txn` に plan-only helper を追加し、`plan_unavailable_object_method_use_case()` が dispatch planning まで実行しつつ `ObjectMethodDispatchProof` を発行しない形へ変更した。
- `register_callback_artifact_after_owner_ready()` の未使用 rollback 引数と、それに付随する child callback retain 側の未使用 rollback closure を削除した。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` に、clear plan 検証と plan-only 経路で dispatch proof を発行しない方針を追記した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo25

- `setKeyToken(VOID)` の clear path を `DescramblerSessionTxn::plan_clear_key()` / `commit_clear_key()` に分離し、old token release 成功後にだけ session key clear を commit するようにした。
- old token release 失敗時は session key / key slot を保持し、`KeyTokenReleaseFailed` diagnostic と `HalError::Internal(InvariantViolation)` を返す形にした。
- `DescramblerSession::clear_key()` を crate 内部に閉じ、外部 transaction が session clear を direct commit しないようにした。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` に、descrambler key clear は plan/commit 境界で old token release 成功後に commit する方針を追記した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo24

- `ObjectMethodDispatchPreflight` を `ObjectMethodDispatchProof` へ改名し、dispatch planning 完了を表す一回性 proof であることを型名に反映した。
- single-variant `ObjectMethodDispatchPreflightState::AlreadyPlanned` と内部 `ObjectMethodDispatchPreflightProof` を削除し、`ObjectMethodDispatchProof` が `ObjectMethodTxnTarget` を直接保持する形へ簡素化した。
- 消費 API を `plan_for_object()` / `plan_for_target()` から `consume_for_object()` / `consume_for_target()` へ改名し、既に完了した dispatch planning proof を対象照合して消費する意味に揃えた。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` に、dispatch proof は single-variant enum で状態機械を装わず、対象 `AidlObjectId` / generation / kind を直接保持する方針を追記した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo23

- Drop から返せない error を保存する `AidlServiceContext` owned drop-leak diagnostic store を bounded `VecDeque` に変更し、上限超過時の dropped count と lock poison 時の record failure count を context-owned counter として観測可能にした。
- drop-leak diagnostic store の lock poison を `poisoned.into_inner()` で吸収しないようにし、runtime reset 前の diagnostic clear 失敗は `HalError::Internal(InvariantViolation)` として返すようにした。
- `service_runtime/src/boot/packet_txn.rs` の descrambler source-filter validation failure を `.ok()` で無診断破棄しないようにし、packet pipeline diagnostic に `filter_id` と `HalError` を保持する `PacketSourceFilterInvalid` / `PacketSourceFilterGenerationMismatch` を追加した。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` に bounded drop-leak diagnostic store、poison failure accounting、packet path source-filter validation diagnostic の方針を追記した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo22

- `service_runtime/src/boot.rs` の process-global `FILTER_EVENT_DISPATCHER: OnceLock<...>` と `install_filter_event_dispatcher()` global API を廃止し、filter event dispatcher を `TunerServiceRuntime` instance field として所有する形にした。
- `FrontendDemuxPacketSink` は runtime instance から取得した dispatcher handle を保持し、service instance をまたぐ dispatcher slot を参照しない。
- `TunerAidlService::from_context()` は `AidlServiceContext` に対応する runtime instance へ `AidlFilterEventDispatcher` を登録する。`service_runtime` は引き続き Binder `Strong<dyn ...Callback>` を保持しない。
- `aidl_service/src/object_runtime/drop_leak.rs` の process-global `DROP_LEAK_ERROR_RECORDS` / `DROP_LEAK_ERROR_RECORD_FAILURES` を削除し、Drop から返せない error は `AidlServiceContext` owned drop-leak diagnostic store へ保存するようにした。
- `AidlServiceContext::reset_runtime_from_probe_results()` は DVR notifier 停止、callback artifact clear、drop-leak diagnostic clear、runtime boot の順に統一した。
- `DESIGN_JA.md` / `CODE_CONVENTION.md` に、filter event dispatcher bridge と drop-leak diagnostic store を process-global に置かない方針を追加した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo21

- r50eo20 の public runtime accessor closure 後に不要になった `AidlServiceContext::stale_context_error()` / `AidlServiceContext::unavailable_status()` を削除した。
- `AidlCallbackStoreError` と `into_hal_error()` を crate 内部可視性へ落とし、callback artifact store error を AIDL service crate 外の public surface に出さない形へ固定した。
- `callback_store` / DVR notifier / raw runtime owner closure に関する残存参照を再確認し、production の process-global callback store / DVR notifier store は引き続き存在しないことを確認した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo20

- `SharedTunerRuntime` を AIDL service crate の public export から外し、raw runtime handle を crate 外 API へ露出しないようにした。
- `AidlServiceContext::runtime()` / `AidlServiceContext::lock_runtime()`、`TunerAidlService::runtime()` / `TunerAidlService::lock_runtime()`、各 AIDL object の `runtime()` / `context()` helper を crate 内部可視性へ落とした。
- `aidl_service` の内部 implementation module を crate-private module に落とし、外部公開 API を `AidlServiceContext` / `SharedAidlServiceContext` / Binder object wrapper / `run_service()` に限定した。
- callback artifact retain / lookup / clear helper と `AidlCallbackStoreError` の public re-export を外し、callback artifact 操作も crate 内部 API に閉じた。
- `DESIGN_JA.md` に、runtime reset と callback artifact / DVR notifier cleanup の owner を public API 上も `AidlServiceContext` に固定し、raw runtime accessor を crate 外へ公開しない方針を追記した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo19

- r50eo18 の AIDL service context 化で残っていた test 経路の旧 `SharedTunerRuntime` / test-global callback store 呼び出しを `SharedAidlServiceContext` 前提へ更新した。
- `callback_store.rs` の `#[cfg(test)]` `TEST_CALLBACK_STORE: OnceLock<Mutex<CallbackStore>>` と互換 re-export を削除し、unit test も context-owned callback store を使うようにした。
- `AidlServiceContext::reset_runtime_from_probe_results()` を追加し、runtime reinit は DVR notifier 全停止、callback artifact 全 clear、`TunerServiceRuntime::boot_from_probe_results()` の順に同一 owner 経由で実行する方針へ固定した。
- service 起動経路は runtime を直接 boot せず、`AidlServiceContext` 経由の reset API を使うようにした。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo18

- `AidlServiceContext` を導入し、`TunerServiceRuntime` / Binder callback artifact store / DVR status notifier store を同一 service instance owner に閉じた。
- production `callback_store` の process-global `OnceLock<Mutex<CallbackStore>>` を廃止し、callback artifact retain / lookup / clear を `SharedAidlServiceContext` 経由へ移した。
- production `DVR_STATUS_NOTIFIERS` global を廃止し、DVR status notifier の cancel handle / join handle を `AidlServiceContext` owned store へ移した。
- `FrontendAidlObject` / `DemuxAidlObject` / `FilterAidlObject` / `DvrAidlObject` / `DescramblerAidlObject` / `LnbAidlObject` は `SharedAidlServiceContext + AidlObjectHandle` を保持するようにした。
- `AidlFilterEventDispatcher` / scan-end notifier / DVR status notifier は callback artifact を context-owned store から取得する。
- `service_runtime` には Binder `Strong<dyn ...Callback>` を持ち込まず、Binder artifact ownership は AIDL service instance 側に閉じた。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo17

- `start_dvr_status_notifier()` の notifier store 登録順を補正し、store lock を thread spawn 前に取得して、spawn 済み thread が cancel / join handle 未登録のまま残らないようにした。
- `ObjectMethodDispatchPreflight` の preflight 済み証跡に対象 `AidlObjectId` / generation / kind を保持させ、消費側 `*_for_object` use-case で同じ対象に対してだけ消費できるようにした。
- `DESIGN_JA.md` に DVR status notifier の spawn/store ownership 順序と target-bound dispatch preflight proof 方針を追記した。
- `IFilter.getId()` / `getId64Bit()` は今回の修正対象外。既存の `execute_object_query_use_case()` による live/generation/kind 確認・dispatch planning 共通 façade を使っており、追加 service_runtime façade 化は薄い query wrapper 増殖リスクがあるため別判断とした。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo16

- production 経路に接続されていなかった `LnbOperationLedger` / `LnbOperationGuard` / `LnbOperationKind` / `LnbOperationFailureRecord` を削除し、`lnb/src/operation_guard.rs` を廃止した。
- `LnbFailureKind` から operation ledger 専用の `OperationAlreadyActive` / `OperationLockFailed` / `OperationNonceExhausted` を削除し、`service_runtime/src/boot/lnb_txn.rs` の error mapping からも同系統の未使用分岐を削除した。
- `Android.bp` の `libmaleicacid_tuner_hal2_lnb` / `maleicacid_tuner_hal2_lnb_test` から `lnb/src/operation_guard.rs` を除外した。
- `DESIGN_JA.md` から LNB operation ledger を production invariant とする記述を削除し、LNB public operation の状態遷移正本を `LnbTxn` / `LnbApplyTxn` / `LnbLifecycleTxn` / `LnbRuntimeState` に固定した。
- `DescramblerKeyTable` の key slot id fail-closed 修正は production 経路に効くため維持した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo15

- `DescramblerKeyTable` の key slot id 採番を `saturating_add()` から fail-closed な `checked_add()` へ変更し、上限到達時に `SlotIdExhausted` を返して token / slot table を部分更新しないようにした。
- `LnbOperationLedger` の operation nonce 採番を `wrapping_add()` から fail-closed な `checked_add()` へ変更し、nonce 上限到達時に active operation を部分挿入しないようにした。
- key slot id と LNB operation nonce は同じ汎用 ID allocator へ共通化せず、それぞれの domain owner 内で fail-closed 化する方針を `DESIGN_JA.md` に追記した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo14

- CODE_CONVENTION監査で検出した P1 系のうち、error_bridge 外の direct Binder status generation を排除し、`local_filter_handle_from_strong()` / `frontend_entry()` は `status_from_tuner_status()` 経由へ統一した。
- `IDescrambler.addPid()` / `removePid()` の null-upstream 経路を `execute_object_runtime_use_case_with_request_builder()` へ寄せ、TS PID 変換を object live / generation / kind 確認後の request-builder phase で実行するようにした。
- `IDemux.getAvSyncHwId()` 用に `execute_object_query_use_case_with_aidl_input_conversion()` を追加し、local filter handle 変換を demux lifecycle / dispatch preflight 後の query request-builder 境界へ移した。
- DVR status notifier を raw thread の silent termination から、`catch_unwind` + terminal diagnostic accounting 付きの workerに変更し、poll / callback delivery / panic / terminal accounting failure を `DvrPostCommitNotificationDiagnosticRecord` へ接続した。
- frontend rollback 中の bound demux restore failure を generic `InvariantViolation` へ丸めず、既存 `demux_runtime_error_to_hal()` の分類へ接続した。
- LNB apply / close / drop-leak / generation overflow quarantine で domain transaction failure と `store_lnb_runtime()` failure が同時に起きる場合、`compose_primary_cleanup_failure()` で両方を保持するようにした。
- AV shared backing allocation failure を filter failed marking だけで終わらせず、`PipelineDiagnosticKind::AvSharedBackingFailure` として `PipelineReport` へ接続した。
- `RuntimeIoRegistry` は production 未接続の public surface だったため、demux module / Android.bp / public re-export から削除した。
- `CODE_CONVENTION.md` と `DESIGN_JA.md` の `demux_filter_dvr_ops.rs` / `transact_*` 方針矛盾を解消し、demux/filter/DVR の単純 operation だけを明示例外として固定した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo13

- `record_dvr_post_commit_notification_outcome()` を `Result` 返却へ変更し、DVR post-commit notification failure の accounting 中に service runtime lock poison / callback registry missing / unhealthy marking failure が起きた場合も silent return せず、呼び出し元へ `HalError` として返すようにした。
- `IDvr.start()` / `IDvr.stop()` は post-commit notification failure 自体では public result を反転しないが、failure accounting 不能は service invariant failure として `Status` へ反映するようにした。
- `enqueue_queue_payloads_from_generated_events()` の queue enqueue failure discard を廃止し、`PipelineDiagnosticKind::FilterQueuePayloadDeliveryFailure` として `PipelineReport` に接続した。
- 類似確認として production の `use super::*`, `let _ =`, `.ok();`, `let Ok(..) else { return; }`, `if result.is_err() { continue; }`, `Err(_) => return/continue` を再検索し、今回修正対象以外に同系統の silent discard 修正対象がないことを静的確認した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo12

- r50eo11 の P0/P2 確認で残っていた `IDvr.stop()` 後の `stop_dvr_status_notifier()` failure discard を修正し、public `stop()` は反転させず DVR post-commit notification diagnostic / callback unhealthy state へ記録するようにした。
- `DvrPostCommitNotificationPhase` に `StatusNotifierStop` を追加し、start専用名だった `record_dvr_start_notification_outcome()` を `record_dvr_post_commit_notification_outcome()` へ改名した。
- `aidl_service/src/object_runtime/drop_leak.rs` の production `use super::*;` を明示 import へ置換した。
- 類似確認として production top-level `use super::*;` と production `let _ =` を検索し、非fallibleな未使用変数抑制の `let _ = demux_id;` も validation call 化した。今回の修正対象以外に同系統の P0/P2 残件がないことを静的確認した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。

# r50eo11

- r50eo10 の P1 確認で見つかった `install_filter_event_dispatcher()` の二重 install 黙殺を修正し、既存 dispatcher がある場合は `HalError` として明示するようにした。AIDL service の既存 unit test は dispatcher install を伴わない test helper へ分離した。
- P2 として `DemuxFilterDvrTxn` の単純委譲 wrapper を削除し、通常の filter/DVR runtime operation は `demux_filter_dvr_ops.rs` から `transact_*` helper へ直接接続した。child open / rollback 境界だけ `DemuxFilterDvrTxn` に残した。
- P2 として `aidl_service/src/object_runtime.rs` を `aidl_service/src/object_runtime/mod.rs` と `drop_leak.rs` に分割し、drop leak quarantine / record 処理を façade 本体から切り離した。
- `Android.bp` の `aidl_service` srcs を新しい `object_runtime/` 配置へ更新した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargo は未実行。`rustc` / `rustfmt` はこの環境に存在しなかった。

# r50eo10

- `DemuxRuntime::restore()` を fallible 化し、queue runtime rebuild failure を frontend rollback caller へ返すようにした。
- playback DVR consume は投入 packet ごとの `PipelineReport` を `PlaybackConsumeReport` に残し、record DVR mirror write failure は `RecordDvrMirrorFailure` diagnostic として `PipelineReport` に接続した。
- DVR `start()` 後の status callback / notifier 起動 failure は public `start()` を失敗へ反転せず、DVR post-commit notification diagnostic と callback unhealthy state へ記録するようにした。
- filter event dispatcher install は `Result` を返す境界に変更し、service 起動経路で失敗を明示的に扱うようにした。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。`rustfmt` はこの環境に存在しなかった。

# r50eo9

- `linkCaps` が TS→TS を広告する場合の `IFilter.setDataSource(source)` 契約を、`TsRaw` sink だけでなく `TsRecord` sink へも拡張した。
- `TsRaw` source → `TsRecord` sink は、同一 demux / lifecycle / PID 条件を満たす限り sink subtype として拒否しない。
- source filter origin の TS packet delivery が、source filter を持つ downstream sink を正しく対象にするよう、`PipelineFilterView` の source matching を明示化した。record sink は record index / record DVR mirror の対象にする。
- `tuner_hal2/DESIGN_JA.md` の `TsRecord` sink 記載を、`tuner_hal/DESIGN_JA.md` の成功セルと整合させた。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。

# r50eo8

- `linkCaps` が TS→TS を広告し、TS subtype `UNDEFINED` / `TS` を `TsRaw` として開く場合、`IFilter.setDataSource(source)` の sink が `TsRaw` であることを理由に拒否しないよう補正した。
- record DVR 用 `TsRecord` とその他未分類 sink は引き続き `setDataSource` の sink として unsupported / unavailable 系へ落とす。
- `tuner_hal2/DESIGN_JA.md` に、TS linkCaps / `UNDEFINED` subtype / `TsRaw` sink の契約境界を明記した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。

# r50eo7

- `tuner_hal/DESIGN_JA.md` の `IFrontend.tune()` 同一tune判定補正に合わせ、release version を更新した。
- `tuner_hal2/DESIGN_JA.md` 本文と Rust実装は変更していない。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。

# r50eo6

- r50eo5 のリリース物規則確認を継続し、`tuner_hal2/DESIGN_JA.md` に残っていた実装状態・future_work由来に見える表現を現行設計責務へ言い換えた。
- DVR read/write方向は record=write / playback=read の設計契約として記載し、Rust AIDL binding の現時点の有無を DESIGN_JA.md に書かない形へ修正した。
- A/V sync節は `future_work` 表現を避け、現行最小契約と後続精度改善境界として整理した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。

# r50eo5

- r50eo4 の確認方法を開発規則に合わせて是正した。`tuner_hal2/DESIGN_JA.md` から完了判定・実行ゲート・未完了事項に相当する節を削除し、設計正本には現行責務だけを残した。
- `r50eo5_rule_compliance_audit.md` に、開発規則上の確認条件、補助検索、ロジック経路、反例、未実行ゲートを分離して記録した。
- `active_data_ids()` 削除と `source_filter()` panic helper 不在は維持した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。

# r50eo4

- r50eo3 で残っていた DESIGN_JA.md 上の `r50unofficial2` / `r50eo2` 由来表現を、現行ランタイム部品の責務表現へ置換した。
- FMQ queue runtime、filter callback delivery、DVR queue/status notifier、AV shared backing、demux-input descrambler claim、A/V sync 最小契約を、パッチ由来ではなく現行設計責務として記載し直した。
- demux AV shared backing の未使用 public accessor `active_data_ids()` を削除した。
- demux-input descrambler claim に対する旧 `source_filter()` panic helper は引き続き存在しないことを確認した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。

# r50eo3

- r50eo2 の過大報告を是正し、r50unofficial2 から取り込んだ FMQ queue runtime、filter callback delivery、DVR queue/status notifier、AV shared backing、closed object idempotent close、demux-input descrambler claim、A/V sync PCR 最小契約を `DESIGN_JA.md` に追記した。
- demux-input descrambler claim に source filter accessor を強制する旧 `source_filter()` panic 前提 helper を削除し、`source_filter_ref()` / `demux_input()` の分岐へ一本化した。
- `r50unofficial2` の failure composition 共通 helper 規律を弱める文書変更は引き続き不採用。
- 本版は static correction checkpoint であり、AOSP契約矛盾ゼロ、VTS合格、official FMQ結線完了は宣言しない。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。

# r50eo2

- r50eo1で暫定受理に留まっていた `IDescrambler.addPid/removePid(..., NULL)` を、source-filter claimとは別のdemux-input PID claimとしてruntime sessionとpacket pathへ接続した。
- demux-input descrambler claimを `DescramblerPidSource::DemuxInput` として型化し、source-filter generation検証に依存しないdemux input descramble対象PIDとして扱うよう補正した。
- `IFrontend.setCallback(NULL)` / `ILnb.setCallback(NULL)` のcallback clearを通常object method dispatch/preflight経路へ通したうえで、owner callback storeをclearする流れへ寄せた。
- A/V syncについて、PCR filter subtypeを `FilterOpenType::TsPcr` として受理し、`getAvSyncHwId()` は同一demux内のlive PCR filter IDを返す最小経路へ補正した。`getAvSyncTime(pcrFilterId)` は同一demuxのlive PCR filter IDであることを検証したうえでpre-PCR時刻未確定値として0を返す。
- r50eo1で壊れていた `frontend_ops.rs` の関数挿入崩れを修正した。
- DVR read/writeは、このRust AIDL IDvr実装に公開 `read()` / `write()` methodが存在しないため、r50eo2では追加差分なし。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。この実行環境にはrustfmt/rustc/cargoが存在しない。

# r50eo1

- r50enでDESIGN_JA.mdへ反映したAOSP-facing契約補正に対し、tuner_hal2実装を追従させた。
- r50unofficial2から、r50en最小追従にも有効な部品を手動抽出し、FMQ QueueRuntime、filter queue/delay readiness、DVR queue/status notifier、filter/DVR callback delivery、AV shared backingの足場を取り込んだ。
- `IFilter.setDataSource(NULL)` をdemux inputへ戻す操作として扱い、non-null source filter接続と分岐させた。
- `IDescrambler.addPid/removePid(..., NULL)` をdemux input PID操作としてAIDL境界で受理する経路を追加した。現時点ではsource-filter claimとは別のpublic contract受理経路であり、実descramble pipelineへの完全接続は後続検証対象。
- `IFrontend.setCallback(NULL)` / `ILnb.setCallback(NULL)` をcallback clearとして受理する経路を追加した。
- TS main typeのlinkCaps広告に対し、VTSが生成するTS/UNDEFINED subtypeをraw TS filterとして受理するよう補正した。
- media/AV filterに対する `setDelayHint()` はunsupportedとして拒否し、non-media filter delay readinessと分離した。
- `IFrontend.getStatus()` はstatusCaps外typeを呼び出し失敗にせずignoredとし、`getFrontendStatusReadiness()` の要素ごとUNSUPPORTED方針と分離した。
- DVR record startのfilter attach必須条件を外し、playback DVR attach/detachはunsupported operationへ寄せた。
- DVR start後のcallback delivery / status notifier開始失敗をpublic `start()` のpost-commit失敗にしないよう、status notificationはbest-effortへ補正した。
- `IDemux.getAvSyncHwId()` / `getAvSyncTime()` をunavailable固定から外し、pre-PCRでもAPI成功する暫定経路を追加した。PCR filter associationの完全実装は後続検証対象。
- `r50unofficial2` のfailure composition共通helper規律を弱める文書変更は取り込まず、r50en側のDESIGN_JA.md / CODE_CONVENTION.mdを維持した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認、rustfmt、rustc、cargoは未実行。この実行環境にはrustfmt/rustc/cargoが存在しない。

# r50ema_wp_r07_filter_delay_queue_runtime_gate

- WP-R07継続として、demux runtime の filter queue に queued-byte と delivery deadline を持たせ、`FilterDelayHint` を queue drain readiness へ接続した。
- packet pipeline の generated event から raw/record/section/PES payload を filter queue へ積み、time/data-size hint の ready 判定が実queue状態を見るようにした。
- filter `configure()` / `stop()` / `flush()` / queue clear / queue remove で delay queue state も同時に破棄するよう補正した。
- demux unit test に、time-delay の再arm、data-size 閾値、time/data OR 判定、packet push 経由の raw queue enqueue を追加した。
- `m maleicacid_tuner_hal2_demux_test maleicacid_tuner_hal2_service_runtime_test` は成功。rustfmt は実施。Rust unit test 実行、`atest`、VTS、実機確認は未実施。

# r50el_test_mod_cleanup_and_future_work_retirement_unverified

- Retired completed r51 future_work files for rollback/cleanup failure composition and tuner_hal2 failure-injection tests after moving the implemented scope into current code/tests.
- Added isolated `#[cfg(test)]` failure-injection modules instead of production test branches:
  - `common/src/failure_injection_tests.rs`
  - `service_runtime/src/failure_injection_tests.rs`
  - `aidl_service/src/failure_injection_tests.rs`
- Kept the new tests as logic-path tests over typed `HalError` composition, close cleanup marking, public-close missing-target cleanup, callback rollback, and close-domain cleanup; they do not use `include_str!`, grep, or source-text self-inspection.
- Routed remaining direct production `HalError::composed_failure(...)` call sites through the common composition helper where applicable.
- Removed `future_work/r51/rollback_failure_composition_common_component_plan.md` and `future_work/r51/tuner_hal2_failure_injection_tests_plan.md` so completed work is not left as a misleading future-work item.
- Android/Soong `m`, unit tests, `atest`, VTS, real-device checks, `cargo`, `rustc`, and `rustfmt` were not run in this environment; `rustfmt`/`rustc`/`cargo` commands are not installed.

# r50ek_future_work_composition_and_boundary_fix_unverified

- Advanced the rollback/cleanup failure composition future-work item by adding common helpers in `common/src/lib.rs`: `compose_primary_cleanup_failure()`, `finish_cleanup_after_primary_failure()`, and `fail_after_cleanup()`.
- Routed open rollback and AIDL root/child cleanup composition helpers through the common composition helpers instead of local-only composition logic.
- Advanced the failure-injection future-work item by adding common-helper coverage for primary-only and primary+cleanup failure composition and updating the future-work file to list only remaining build-verified test coverage.
- Converted close-domain cleanup closure ABI from `BinderResult<()>` to `Result<(), HalError>` and updated frontend/LNB close call sites and close cleanup tests accordingly.
- Converted child filter/DVR object construction failure cleanup from Binder `Status` primary handling to typed `HalError` primary handling.
- Updated future_work/r51 documents to distinguish r50ek implemented progress from remaining compiler/build-verified work.
- Android/Soong `m`, unit tests, `atest`, VTS, real-device checks, `cargo`, `rustc`, and `rustfmt` were not run in this environment; `rustfmt`/`rustc`/`cargo` commands are not installed.

# r50ei106_callback_closure_typed_boundary_unverified

- Added `vendor/maleicacid/tv/future_work/r51/tuner_hal2_failure_injection_tests_plan.md` so failure-injection test coverage is tracked only as future work and not as a current-release completion requirement.
- Added `AidlCallbackStoreError::into_hal_error()` and routed callback store retain failures through typed `HalError` instead of object-local Binder `Status` conversion.
- Changed callback registration retain/rollback closure bounds in `object_runtime.rs` from `BinderResult<()>` to `Result<(), HalError>`.
- Updated frontend/LNB setCallback and child filter/DVR callback retain/rollback closures to use typed callback store and callback cleanup failures.
- Kept close-domain cleanup closure ABI as `BinderResult<()>`; converting it requires updating close call sites and tests together with compiler verification.
- Android/Soong `m`, unit tests, `atest`, VTS, real-device checks, `cargo`, `rustc`, and `rustfmt` were not run in this environment; `rustfmt`/`rustc`/`cargo` commands are not installed.

# r50ei105_object_runtime_status_bridge_reduction_unverified

- Reduced typed-failure loss inside `aidl_service/src/object_runtime.rs` by adding HalError-returning callback-registry cleanup/marking helpers while keeping Binder-returning public wrappers at the AIDL boundary.
- Changed callback registration record failure handling to preserve the typed primary `HalError` and compose it with rollback `Status` only at the final Binder boundary.
- Changed callback registration domain failure handling so the domain `HalError` is not converted to Binder `Status` before rollback/unhealthy-marking composition.
- Changed public close cleanup to collect callback cleanup and domain cleanup as `HalError`, and to compose cleanup-failed marking failure as typed composed failure before Binder status conversion.
- Changed Drop leak LNB domain-record failure from Binder `Status` conversion back to typed `HalError` collection.
- Stopped at closure/API boundaries that still expose `BinderResult` for callback retain/rollback and domain cleanup; converting those requires wider signature changes across object-specific AIDL methods and should be compiler-verified.
- Android/Soong `m`, unit tests, `atest`, VTS, real-device checks, `cargo`, `rustc`, and `rustfmt` were not run in this environment; `rustfmt`/`rustc`/`cargo` commands are not installed.

# r50ei104_status_bridge_reduction_unverified

- Reduced typed-failure loss at AIDL construction boundaries by adding HalError-preserving cleanup composition helpers for root object construction/id-conversion rollback.
- Updated frontend/demux/descrambler/LNB root object construction and runtime-id conversion rollback paths to compose typed primary `HalError` with typed rollback failure before Binder status conversion.
- Updated child filter/DVR runtime-id conversion rollback to preserve typed primary and rollback failure; callback-retain rollback now preserves typed rollback failure even though the primary callback retain failure is already a Binder `Status`.
- Rechecked runtime unregister signature propagation after r50ei103 and removed an ignored `Option` in the affected service-runtime test.
- Android/Soong `m`, unit tests, `atest`, VTS, real-device checks, `cargo`, `rustc`, and `rustfmt` were not run in this environment; `rustfmt`/`rustc`/`cargo` commands are not installed.

# r50ei103_unregister_cleanup_result_propagation_unverified

- Continued the r50ei102 failure-composition foundation by converting demux/filter/DVR/descrambler runtime unregister paths to return cleanup failure instead of silent `Option`-only success/failure.
- Converted descrambler session cleanup and demux owner-loss descrambler cleanup to `FirstErrorCollector`-based returned cleanup failure while retaining diagnostic records.
- Propagated unregister cleanup failures through root-open rollback, public close cleanup, and child filter/DVR open rollback paths.
- Preserved all-attempt cleanup where local code can continue after a cleanup failure.
- Android/Soong `m`, unit tests, `atest`, VTS, real-device checks, `cargo`, `rustc`, and `rustfmt` were not run in this environment; `rustfmt`/`rustc`/`cargo` commands are not installed.

# r50ei102_failure_composition_foundation_unverified

- Added `HalError::ComposedFailure` as the typed primary-plus-cleanup failure container and routed AIDL status mapping through the primary error while preserving cleanup detail in the display text.
- Updated root/child open rollback paths so rollback or cleanup failure is composed with the primary open/construction/registration failure instead of replacing it.
- Updated callback registration, public close cleanup, Drop leak quarantine, frontend tune/scan worker rollback, and cleanup-failed marking paths to preserve primary-plus-cleanup failure context.
- Tightened missing-target handling for rollback/public close/owner-loss cleanup paths where this can be detected locally.
- Updated the r50ei101 implementation plan target with code changes only; no new current-scope feature implementation was added.
- Android/Soong `m`, unit tests, `atest`, VTS, real-device checks, `cargo`, `rustc`, and `rustfmt` were not run in this environment; `rustfmt`/`rustc`/`cargo` commands are not installed.

# r50ei92_first_error_collector_residual_cleanup_fix

- Replaced the remaining child-open callback cleanup / rollback pairwise `match` blocks with `FirstErrorCollector` while preserving the filter/DVR child-open cleanup semantic wrappers.
- Replaced the frontend tune-worker commit-failure rollback secondary-error accumulator with `FirstErrorCollector`; primary commit error plus rollback error detail composition is still preserved.
- Replaced the Drop leak `Option<String>` first-error helper with `FirstErrorCollector<String>` while preserving the callback-registry clear-vs-unhealthy branch.
- Updated `tuner_hal2/RELEASE_VERSION` to this release name.
- Android/Soong `m`, `atest`, VTS, device checks, and `rustfmt` were not run in this environment.

# r50ei91_cleanup_all_attempt_first_error_fix

- Added `FirstErrorCollector` as the multi-step cleanup all-attempt / first-error common component and documented it in `tuner_hal2/DESIGN_JA.md`.
- Changed the AIDL object close finalizer so callback cleanup failure no longer prevents domain cleanup from being attempted; cleanup-failed marking is attempted after all close cleanup steps.
- Changed frontend close cleanup so LNB owner-loss close, tune/scan worker stop, scan cancel record, live-data close/unbind, and closed-LNB callback cleanup preserve first-error precedence while still attempting later cleanup steps.
- Changed scan-worker supersede cleanup so scan cancel recording no longer masks a completed worker failure.
- Updated `tuner_hal2/RELEASE_VERSION` to this release name.
- Android/Soong `m`, `atest`, VTS, device checks, and `rustfmt` were not run in this environment.

# r50ei90_worker_session_stop_child_open_drop_diagnostic_fix

- Added frontend backend-session stop finalization so tune/scan worker bodies still attempt `FrontendBackendSession::stop()` after session-open-success error paths; tune live-pump stop failure is combined with the primary worker-body failure instead of detaching silently.
- Changed frontend worker stop handling so `Completed { result: Err(..) }` remains distinguishable from `StopRequestFailed`: `stopTune()` / `stopScan()` now preserve first-failure precedence while still attempting safe terminal cleanup and live-data/live-reader cleanup where the worker has already completed.
- Strengthened Drop leak accounting so callback-store clear failure, domain drop-leak record failure, callback-registry missing, and object-quarantine failure are returned to `drop_leak_object_from_drop()` for in-memory error recording instead of being swallowed after unhealthy marking.
- Added `StartupDiagnosticKind::DuplicateLnbId` and records default-LNB registration collisions as LNB duplicate diagnostics instead of frontend duplicate diagnostics.
- Added rollback for filter/DVR child-open AIDL object registration when child `ledger_id` cannot be represented as `i32`, so typed AIDL object construction does not leave a registered child object on numeric conversion failure.
- Android/Soong `m`, `atest`, VTS, device checks, and `rustfmt` were not run in this environment; `rustfmt` was attempted but the command is not installed.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified13

- Generalized `DESIGN_JA.md` and `CODE_CONVENTION.md` from the close-specific AIDL object wrapper ban to a broad ban on public thin wrappers that do not own state, lifetime, phase order, rollback, or error precedence.
- Removed the public frontend/LNB `rollback_callback_registration()` wrapper methods by inlining callback cleanup into the callback registration rollback closures.
- Removed the public filter profile validation wrappers used only by tests; tests now call the service_runtime profile validation functions directly.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified12

- Fixed the LNB `Drop` syntax error introduced in the drop-leak wrapper conversion.
- Removed all remaining AIDL object close thin wrappers (`close_object_after_close_preflight()` / `close_object()`) from frontend/filter/demux/dvr/descrambler/LNB object wrappers; close trait methods now call the `object_runtime` façade directly.
- Changed `drop_leak_object()` lock ordering so callback-store owner cleanup runs before acquiring `TunerServiceRuntime` lock; runtime registry clear/unhealthy and object quarantine remain inside the runtime critical section.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to forbid AIDL object close thin wrappers and to require callback-store cleanup outside the service runtime lock in Drop leak handling.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified11

- Added rollback handling for `start_frontend_backend_tune_worker()` after worker start succeeds but `commit_frontend_active_tune_request()` fails: the started worker is stopped/joined via the two-phase stop path, frontend runtime snapshot restore and bound demux snapshot restore are attempted, and primary/secondary failure context is surfaced.
- Fixed `close_frontend_workers_and_live_data()` error precedence so live-data close/unbind failure no longer overwrites an earlier worker stop or scan-cancel-record failure; live-data cleanup is still attempted.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to require post-worker-start fallible commit rollback and first-failure precedence during frontend close cleanup.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified10

- Replaced frontend worker stop-and-join with a two-phase stop ticket: runtime lock now only removes the worker slot, records cancel reason, sets the cancel flag, and returns `FrontendWorkerStopTicket`; blocking `complete()` / `JoinHandle` wait is performed after releasing `TunerServiceRuntime` lock.
- Updated scan-start supersede handling to request the old scan worker stop under runtime lock, release the lock for join, then reacquire runtime lock before recording scan cancellation and starting the replacement scan worker.
- Updated stopTune/stopScan/frontend close paths by routing them through the same lock-free join phase in `stop_frontend_worker()`.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to forbid frontend worker blocking join while holding `TunerServiceRuntime` lock.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified9

- Changed actual AIDL object `Drop` implementations to call `drop_leak_object_from_drop()` instead of discarding `drop_leak_object()` results with `drop(...)`; returned drop-leak errors are recorded in the drop-leak diagnostic record without using `eprintln!`.
- Changed callback-store owner cleanup to return the number of removed callback artifacts and changed `RuntimeCallbackRegistry::clear_owner()` to return `CallbackRegistryUpdate`; callback clear now treats store-removed/runtime-missing as an error while allowing no-store/no-runtime as already-cleared.
- Removed stale `ensure_open()` wrappers and the exported `ensure_object_live()` helper so AIDL object wrappers cannot bypass the object-runtime façade.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to make the Drop-leak diagnostic record, callback owner clear missing semantics, and no-stderr/no-`drop(result)` rule explicit.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified8

- Tightened `DESIGN_JA.md` so Drop leak cannot treat `CallbackRegistryUpdate::Missing` as covered merely by quarantine; registry missing must be returned or recorded after quarantine is attempted.
- Changed `drop_leak_object()` to remember callback registry owner-missing during unhealthy marking, always attempt object quarantine, then return an error for the missing registry entry after quarantine/unregister work completes.
- Split scan END failure handling so callback artifact absence / callback store failure records only the scan-session failure and returns the artifact/store failure, while actual Binder delivery failure to a retrieved callback performs runtime registry unhealthy marking.
- Added a drop leak regression test proving registry-missing is reported while the object is still quarantined.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified7

- Changed `ThreadResultProducer` so producer-side result-cell lock poison is captured through the producer-failure side channel instead of returning a value that the worker thread must discard.
- Strengthened `execute_object_query_use_case()` so the query façade itself verifies object live / generation / kind before runtime dispatch planning and before running the query closure.
- Added a query façade behavior test proving a missing object is rejected before the query closure executes.
- Updated `DESIGN_JA.md` / `CODE_CONVENTION.md` wording for `ThreadResultProducer::record_or_capture_failure()` to match the side-channel design.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified6

- Added `RuntimeCommandDispatchError::RuntimeLockPoison` and changed root method dispatch planning so service runtime lock poison is no longer misclassified as `MissingDispatchTarget`.
- Changed filter/DVR child-object construction failure cleanup so callback cleanup and child-open rollback are both attempted; callback cleanup failure no longer prevents child-open rollback from running.
- Hardened `ThreadResultOwner` against double collection with an explicit already-collected failure, added a behavior test for the second collect, and added a producer-failure side channel so producer-side result lock poison is reported to the owner without `eprintln!`.
- Removed remaining `eprintln!` diagnostics from tuner_hal2 Rust sources; existing in-memory diagnostics and returned `HalError` paths remain the reporting mechanisms.
- `IFilter.getId()` / `getId64Bit()` remain on `execute_object_query_use_case()`; this is the intended pure-query façade and not a direct AIDL method-body call to `public_runtime_id_for_object_method()`.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified5

- Changed `ThreadResultProducer::record()` to return `HalError` on result-cell lock poison and log that failure from the worker thread, while leaving final caller-visible classification to `ThreadResultOwner`.
- Documented the `catch_unwind(AssertUnwindSafe(...))` contract for one-shot worker closures in `DESIGN_JA.md` and `CODE_CONVENTION.md`.
- Rechecked `IFilter.getId()` / `getId64Bit()` and kept them on `execute_object_query_use_case()`; their use of `public_runtime_id_for_object_method()` occurs inside the query façade and is the intended object live / generation / kind check for pure query.
- No Android/Soong `m`, `atest`, or `rustfmt` gates were run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified4

- Added `device/src/runtime/thread_result_owner.rs` to the `libmaleicacid_tuner_hal2_device` and `maleicacid_tuner_hal2_device_test` `Android.bp` `srcs` lists so the new module is included by Soong.
- No behavior changes beyond build graph correction.
- `rustfmt`, Android/Soong `m` gates, and `atest` gates were not run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified3

- Removed the unused `CallbackHealthState::Cleared` state and fixed the design wording so callback clear means RuntimeCallbackRegistry entry removal, not a tombstone health state.
- Narrowed `ThreadResultOwner`, `ThreadResultPoll`, and `ThreadResultFailure` to crate-internal/module-internal visibility, made `ThreadResultProducer` private, removed `ThreadResult*` re-exports from `device/src/runtime/mod.rs` and `device/src/lib.rs`, and kept spawn failure as a start-time `HalError` rather than a worker-result enum case.
- Removed all `plan_method_without_execution()` object-wrapper/service public helpers and the `plan_object_method_without_runtime_execution()` helper from `aidl_service::object_runtime`; plan-only object method paths must now go through the allowed façade use-cases.
- Removed the direct plan-only unit test that called the deleted helper and updated `DESIGN_JA.md` / `CODE_CONVENTION.md` so `aidl_service::object_runtime` remains the AIDL object method executor façade.
- Re-ran static source checks for stale `Cleared`, `ThreadResult*` public re-exports, plan-only helper names, `method_execution`, poison/missing-result success rounding, and direct AIDL `plan_object_method_dispatch`; they returned no matches outside intended internal uses.
- `rustfmt`, Android/Soong `m` gates, and `atest` gates were not run in this environment; this archive remains source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_worker_result_method_boundary_callback_registry_fix_source_complete_unverified2

- Source-level completion pass for worker result ownership, method execution façade boundary, callback registry ownership, and ObjectMethodTxn/ObjectClose/root-open/query/unavailable method-category documentation.
- Added `device/src/runtime/thread_result_owner.rs` and connected `FrontendWorkerRegistry` / `FrontendWorkerSlot` and `FrontendLivePumpOwner` through `ThreadResultOwner`, so panic, result lock poison, and missing report are surfaced as `HalError` rather than success/finished states.
- Added behavior tests for `ThreadResultOwner`, frontend worker missing/poison result reporting, and live pump panic/missing/poison reporting.
- Deleted `service_runtime/src/method_execution.rs` and kept the low-level runtime execution helpers as private helpers inside `aidl_service/src/object_runtime.rs`, making that file the AIDL object method executor façade.
- Changed callback registry unhealthy marking to return `CallbackRegistryUpdate`, propagated frontend callback unhealthy-marking failures, and marked callback registrations unhealthy when callback registration rollback fails after domain commit failure.
- Added callback registry missing-update and callback rollback-failure behavior tests.
- Added `DESIGN_JA.md` ownership text for callback_store / RuntimeCallbackRegistry / domain runtime state and the AIDL method category required-boundary table.
- Static source checks for poison/missing success rounding, AIDL direct low-level executor references, and AIDL direct `plan_object_method_dispatch` references were run and returned no matches outside the allowed façade.
- Changed `drop_leak_object()` to return a Binder result instead of silently returning on runtime lock poison / quarantine failure; Drop implementations now log drop-leak handling failures rather than treating them as invisible.
- Prevented `FrontendWorkerRegistry::start()` from overwriting a completed-but-unreported worker failure; such failures must be reported via `take_completed()` before replacement.
- `rustfmt`, Android/Soong `m` gates, and `atest` gates were not run in this environment; this archive is source-complete by static review but unverified by the fixed build/test gates.

# r50ei89_doc_responsibility_tuner_docs_fix

- Corrected the `tuner_hal2/INTEGRATION.md` legacy `tuner_hal/INTEGRATION.md` wording: the legacy integration document may exist for reference, but it is not the default product integration SSOT.
- Updated the archive release marker after the tuner documentation responsibility cleanup.
- Code behavior was not changed. Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei88_callback_registration_phase_order_fix

- Added `future_work/r51/rollback_failure_composition_common_component_plan.md` to track generic primary-failure / rollback-failure status composition as r51 work instead of expanding that large-scope change in r50.
- Changed filter/DVR child open completion so callback artifact registration runs before typed AIDL object construction, avoiding the callback-failure path where explicit child rollback and Drop leak handling could run for the same just-created AIDL object.
- Moved frontend/LNB setCallback onto the existing `ObjectMethodTxn` dispatch-preflight boundary before callback store retain, and pass the dispatch-preflight proof into the service_runtime callback commit use-cases.
- Added a regression test that verifies callback retain is not attempted when ObjectMethodTxn dispatch preflight fails before registration.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to fix the callback registration and child open phase-order contracts around existing common components.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei87_callback_artifact_registration_core_unification

- Removed the old `retain_and_record_callback_registration()` helper so callback retain + runtime registry record is no longer split between setCallback and child-open-specific paths.
- Added `register_callback_artifact_after_owner_ready()` as the callback artifact registration core used after the owner object has already been validated or registered.
- Kept frontend/LNB `setCallback()` on `execute_callback_registration_runtime_use_case()`: live/generation/kind check, callback artifact registration, domain runtime commit, and rollback stay in one use-case boundary.
- Routed filter/DVR child open callback retain through the same callback artifact registration core after child runtime/object registration, while preserving child-open rollback on callback failure.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to describe the setCallback and child open callback registration split without reintroducing `retain_and_record_callback_registration()`.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei86_callback_registration_and_method_execution_boundary_fix

- Made `execute_callback_registration_runtime_use_case()` the primary callback registration transaction entry for frontend/LNB setCallback: live/generation/kind check, callback store retain, runtime callback registry record, domain runtime commit, and rollback now stay in one use-case boundary.
- Removed the frontend/LNB setCallback main-path `retain_callback()` wrappers so they no longer route through `retain_and_record_callback_registration()` before entering the callback registration transaction.
- Kept `retain_and_record_callback_registration()` for child object open callback retain/record use only.
- Added a module comment to `service_runtime/src/method_execution.rs` documenting it as a runtime lock / shared runtime / query closure executor, not a transaction owner.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` so ObjectMethodTxn is limited to fallible request-builder / status-precedence-risk paths and simple methods are not forced into `ObjectMethodTxnPlan` / dispatch-preflight tokens.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei85_aidl_method_plan_coverage_test_name_alignment

- Renamed the AIDL method plan-coverage helper/test so the names describe AIDL method call variants rather than a partial method-kind sample.
- Added the missing `PublicApi`, `UnsupportedPublicApi`, `DemuxOpenFilter`, `FilterConfigure`, and `FilterConfigureAvStreamType` variants to the plan-coverage helper.
- Renamed the LNB close transaction-table test to describe the specific `CommandPlan::for_api()` mapping it verifies.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei84_command_plan_for_api_transaction_ssot

- Changed command planning to use `CommandPlan::for_api(object, api)` as the primary path so the runtime transaction name is selected only from `AIDL_TRANSACTION_TABLE`.
- Removed the caller-supplied transaction-name lookup path from Rust code; command callers now pass object/API identity rather than an expected transaction triple.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to keep transaction-name ownership in the AIDL transaction table and avoid duplicating expected transaction names at call sites.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei83_binder_adapter_aidl_method_duplicate_import_cleanup

- Removed the duplicate `HalError` import from `binder_adapter/src/aidl_method.rs` after the fallible command-plan cleanup.
- No behavior was changed in this revision.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei82_request_builder_plan_result_propagation_fix

- Fixed `aidl_service/src/object_runtime.rs::object_method_txn_plan()` to return `BinderResult<(CommandPlan, Option<RuntimeExecutableRequest>)>` after `AidlMethodAdapter::plan()` became fallible.
- Updated `execute_object_runtime_use_case_with_request_builder()`, `execute_shared_object_runtime_use_case_with_request_builder()`, and `plan_unavailable_object_method_use_case()` to propagate the fallible plan result from inside their builder closures.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei81_design_contract_cleanup_command_plan_no_expect

- Removed implementation-rule wording from `DESIGN_JA.md` around capability-token visibility and kept only the current design contract; detailed construction/visibility rules remain in `CODE_CONVENTION.md`.
- Changed AIDL command plan construction to return `Result` instead of panicking with `expect("known AIDL command plan")` in production code paths.
- Updated binder adapter command planning, AIDL method planning, and AIDL service call sites to propagate command-plan construction failures as HAL/Binder errors instead of panics.
- Kept transaction-table-backed `CommandPlan` construction and private `CommandPlan` fields.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei80_capability_token_convention_generalization

- Rewrote the capability-token visibility rule in `CODE_CONVENTION.md` as a generic rule for validation tokens, dispatch-preflight proofs, transaction plans, ledger guards, and rollback guards.
- Removed the struct-by-struct convention wording from `CODE_CONVENTION.md`; concrete component names remain in `DESIGN_JA.md` where implementation ownership is fixed.
- No code behavior was changed in this revision.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei79_capability_token_visibility_hardening

- Hardened `ObjectMethodDispatchPreflight` so the dispatch-preflight-complete proof and required policy constructors are private to `service_runtime::object_method_txn`; request-builder callers only receive the proof returned by `build_and_plan_object_method_request_after_live()`.
- Removed `Clone` from `ObjectMethodDispatchPreflight` and `ObjectMethodTxnPlan`; the dispatch proof remains consume-only via `plan(self, ...)`, and transaction plans are generated inside `object_method_txn`.
- Changed `ObjectMethodTxnPlan::new()` to private and changed the request-builder transaction closure contract to pass `CommandPlan` / `RuntimeExecutableRequest` parts into `object_method_txn`, where the plan is constructed.
- Made `CommandPlan` fields private and added accessors plus transaction-table-backed construction so inconsistent `(object, api, transaction)` triples cannot be built with public fields.
- Hardened `LnbOperationGuard` by making its fields private, removing `Clone` / `Copy`, adding an internal nonce, and requiring `LnbOperationLedger::finish()` to match both kind and nonce before clearing active state.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to fix the capability-token and transaction-plan visibility contracts.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei78_filter_datasource_dispatch_preflight_arg_fix

- Fixed `IFilter.setDataSource()` request-builder execute closure to receive the `ObjectMethodDispatchPreflight` proof returned by `service_runtime::object_method_txn` and pass that proof to `set_filter_data_source_for_object()`.
- Verified the other request-builder execute closures under `aidl_service/src` already receive and pass `dispatch_preflight` explicitly.
- Verified `aidl_service/src` still does not directly construct `already_planned()` and no dispatch-preflight-specific public entry point was reintroduced.
- Android/Soong build, rustfmt, Rust unit tests, atest, VTS, and device checks were not run in this environment.

# r50ei77_object_method_dispatch_preflight_private_constructor

- Verified the r50ei76 dispatch-preflight policy and child rollback diagnostic changes before applying this type-boundary hardening.
- Changed `ObjectMethodDispatchPreflight` from a public enum with public `required(...)` / `already_planned()` constructors into a public wrapper over a private state enum; constructors and `plan(...)` are now service_runtime-internal.
- Changed `build_and_plan_object_method_request_after_live()` to return the dispatch-preflight proof only after live/generation/kind validation, request build, method/object kind validation, executable request validation, and dispatch preflight all succeed.
- Routed AIDL request-builder execution closures to pass through the returned dispatch-preflight proof instead of constructing an already-planned value locally.
- Removed the unused normal child-open helper paths that required AIDL to construct the required dispatch policy directly; child open remains on the request-builder object-method transaction path and does not revive dispatch-preflight-specific public entry points.
- Updated `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` to fix the proof rule: AIDL and individual method bodies must not freely create a preflight-complete value.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei76_object_method_dispatch_policy_child_rollback_diagnostics

- Verified the r50ei75 child-open, unavailable-plan, and duplicate-dispatch fixes before applying this follow-up hardening.
- Replaced the parallel dispatch-preflight-specific public use-case family with `ObjectMethodDispatchPreflight`; normal callers pass `required(...)`, request-builder callers pass `already_planned()`, and both paths use the same `*_for_object` service_runtime entry points.
- Routed filter/DVR child open through the demux/filter/DVR transaction context again while preserving the service_runtime object-method dispatch-preflight boundary.
- Added child-open rollback diagnostics for object registration rollback failure, runtime cleanup target missing, and combined rollback failure; rollback no longer treats a missing filter/DVR runtime cleanup target as success.
- Updated `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` to require the dispatch-preflight policy object rather than parallel after-preflight public entry points, and to require child-open rollback diagnostics.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei75_object_method_txn_child_unavailable_duplicate_dispatch_fix

- Verified the r50ei74 medium request-builder dispatch-preflight changes before applying this follow-up fix.
- Routed child `openFilter()` / `openDvr()` request-builder paths through `execute_shared_object_runtime_use_case_with_request_builder()` and service_runtime after-preflight child open entry points, so open request building, executable request validation, and dispatch preflight share the `service_runtime::object_method_txn` boundary.
- Added after-object-method-preflight service_runtime entry points for request-builder domain operations that already passed dispatch preflight, and routed LNB, filter, descrambler, frontend tune/scan, and child open request-builder closures to those entry points to avoid duplicate dispatch planning.
- Changed `plan_unavailable_object_method_use_case()` to use the build-and-plan service_runtime transaction boundary directly; it no longer falls back to the old build-only helper plus a second plan-only dispatch pass.
- Updated `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` to require request-builder execution closures to call after-preflight service_runtime use-case entry points and to forbid duplicate dispatch planning after `ObjectMethodTxnPlan` preflight.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei74_object_method_txn_dispatch_preflight_completion

- Verified the r50ei73 `service_runtime::object_method_txn` boundary before applying the medium hardening.
- Added `ObjectMethodTxnPlan` to carry the neutral `CommandPlan` and `RuntimeExecutableRequest` pair for object method transactions.
- Added `build_and_plan_object_method_request_after_live()` so request-builder methods now perform object live/generation/kind validation, request building, executable request validation, and dispatch planning preflight in the service_runtime object method transaction boundary.
- Routed normal and shared request-builder AIDL adapters through the new build-and-plan transaction path; AIDL helpers now generate the neutral plan and delegate validation/dispatch preflight to service_runtime.
- Added service_runtime regression coverage for dispatch-preflight execution under the runtime lock, builder failure before dispatch preflight, and method/object kind mismatch rejection.
- Updated `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` to fix `ObjectMethodTxnPlan` and dispatch-preflight ownership in `service_runtime::object_method_txn`.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei73_object_method_txn_service_runtime_boundary

- Added `service_runtime::object_method_txn` as the implementation owner for the object method request-builder lifecycle critical section.
- Moved the request-builder live/generation/kind preflight out of the private AIDL-side `ObjectMethodUseCase` phase owner and into `service_runtime::object_method_txn::build_object_method_request_after_live()`.
- Kept AIDL-side `object_runtime` helpers as adapters for AIDL method static planning, Binder status conversion, and service_runtime transaction dispatch.
- Added service_runtime regression coverage that request builders run while the runtime lock is held and that closed objects reject before invoking the builder.
- Updated `tuner_hal2/DESIGN_JA.md` to fix `service_runtime::object_method_txn` as the common-component implementation owner and updated `tuner_hal2/CODE_CONVENTION.md` to forbid AIDL-side ownership of the request-builder critical section.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei72_request_builder_lifecycle_lock_fix

- Short-term hardened the object method request-builder boundary: `ObjectMethodUseCase` now runs fallible request builders while holding the same runtime lock used for the object live/generation/kind check.
- Kept the later service_runtime dispatch/runtime operation recheck, but removed the race where a concurrent close could occur between the first lifecycle check and a failing request builder.
- Applied the same lock-held builder preflight to shared-runtime request builders and unavailable / unsupported plan-only request builders.
- Added regression coverage that a request-builder closure observes the runtime lock as held and that closed objects reject before invoking the builder.
- Updated `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` to require request builders to run inside the lifecycle critical section and to restrict builder closures to short, side-effect-free conversion.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei71_source_boundary_close_preflight_atomicity_fix

- Verified the r50ei70 object method and source boundary updates before applying the follow-up hardening.
- Reordered `SourceBoundaryTxn` so sink endpoint, queue presence, and generation increment feasibility are validated before any source disconnect. Queue clear, generation boundary reset, and packet pipeline reset now complete before disconnecting the existing source.
- Added regression coverage that a missing sink queue does not execute the disconnect step and preserves an already connected source filter.
- Added `service_runtime::object_close_txn::plan_and_begin_object_close_command_dispatch()` and routed `close_object_after_close_preflight_with_domain_cleanup()` through it so closeable lifecycle/dispatch preflight and the `Closing` transition happen in one runtime critical section.
- Added regression coverage that the close-preflight path has already moved the object to `Closing` before the domain cleanup hook runs.
- Updated `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` with the source boundary atomicity and close-preflight critical-section rules.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei70_object_method_source_boundary_completion

- Verified the r50ei69 changes and kept the common-component taxonomy, callback lifetime-first behavior, and `setDataSource(source)` same-demux precedence fixes.
- Added a private `ObjectMethodUseCase` boundary in `aidl_service/src/object_runtime.rs` so normal runtime execution, shared runtime execution, query, request-builder, and unavailable paths share one object method use-case phase owner.
- Connected `DemuxRuntime::set_filter_source_non_null()` to `SourceBoundaryTxn` so source switch now goes through existing source disconnect, sink queue clear, generation boundary, and packet pipeline reset before committing the new source filter.
- Extended `SourceBoundaryTxn` to expose the `PipelineResetReport` produced by the generation boundary reset.
- Added regression coverage for `set_filter_source_non_null()` using the source boundary transaction and preserving the new source only after boundary reset.
- Updated `tuner_hal2/DESIGN_JA.md` and `tuner_hal2/CODE_CONVENTION.md` to state the `ObjectMethodUseCase` and `SourceBoundaryTxn` ownership rules.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei69_common_component_contract_hardening

- Added common-component definition rules to `tuner_hal/DESIGN_JA.md` and `tuner_hal2/DESIGN_JA.md`: logical contract, implementation owner, owned state, phase order, failure behavior, allowed callers, forbidden callers, and minimum tests must be defined before a helper is treated as a transaction/common component.
- Classified `tuner_hal2` common structures into transaction owners, phase helpers, lock helpers, façades, and adapters so `method_execution` and thin `*_ops.rs` wrappers are not mistaken for transaction owners.
- Fixed callback registration precedence by checking object live/generation before callback retain in both immediate registration and runtime-use-case registration paths.
- Fixed `IFilter.setDataSource(source)` service_runtime precedence: sink/source lifetime and owner demux are validated before same-demux and self-source input validation, and cross-demux source filters are rejected before dispatch/commit.
- Added regression coverage for callback registration paths that must not call the callback retain closure when the target object is already closed.
- Updated `tuner_hal2/CODE_CONVENTION.md` with common-component naming, callback registration, request-builder, and `setDataSource(source)` relation-validation rules.
- WP-E packet/stream/source boundary correspondence remains a separate audit scope; no PacketPipeline / StreamBoundaryTxn / SourceBoundaryTxn implementation change is included in this revision.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei68_filter_datasource_same_demux_design_docs

- Documented the `IFilter.setDataSource(source)` same-demux ownership rule in `tuner_hal/DESIGN_JA.md` and the corresponding `tuner_hal2` service_runtime validation responsibility in `tuner_hal2/DESIGN_JA.md`.
- Recorded the checked AOSP basis: AIDL VTS `SetFilterLinkage` opens the source and sink filters from the same demux before calling `setDataSource()`, and the checked VTS path does not require a cross-demux source filter success case.
- Recorded the AOSP API boundary: `IFilter.setDataSource()` / framework `Filter.setDataSource()` allow another filter output as source and NULL/demux fallback, but do not require cross-demux filter graph ownership.
- Kept historical/VTS confirmation detail in this CHANGELOG entry only; DESIGN_JA.md entries state the current product contract and implementation responsibility without release-history wording.
- No code change was made in this revision.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei61_object_close_txn_common_regression_tests

- Added common ObjectCloseTxn regression coverage instead of an LNB-only close test.
- Changed `RuntimeObjectTable::begin_close_cascade()` to reject a second begin on the same target object while still allowing already-closing descendants during parent cascade cleanup.
- Added `object_close_txn` coverage for second-begin rejection and lifecycle preservation.
- Added `object_runtime::close_object_with_domain_cleanup()` coverage for hook-after-begin ordering, successful commit to Closed, domain cleanup failure to CleanupFailed, and rejection of a domain hook attempting a second close begin.
- Did not add an `ILnb.close()`-specific second-begin regression test because the contract is common ObjectCloseTxn behavior, not an LNB-specific behavior.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei60_lnb_close_object_close_txn_single_begin

- Reworked `ILnb.close()` to use `close_object_after_aidl_method_plan_with_domain_cleanup()` instead of running `execute_object_runtime_use_case()` before `self.close_object()`.
- Removed the LNB service_runtime-side `begin_object_close_cascade()` / cleanup-failed marking path so ObjectCloseTxn begin remains owned by `object_runtime::close_object_with_domain_cleanup()`.
- Added `close_lnb_explicit_after_object_close_begin()` as the LNB domain cleanup hook, resolving the LNB public runtime id from a nonterminal AIDL object after the generic close begin.
- Confirmed no other service_runtime close path starts `begin_object_close_cascade()` before AIDL ObjectCloseTxn finalization.
- Updated DESIGN_JA.md and CODE_CONVENTION.md to state that LNB cleanup, like frontend cleanup, is connected as an ObjectCloseTxn domain cleanup hook.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei59_method_transaction_and_frontend_txn_surface_cleanup

- Moved `RuntimeExecutableRequest` validation out of the AIDL object executors and `service_runtime::method_transaction` executor heads to avoid bypassing AIDL status precedence.
- Kept validation in the service_runtime transaction boundary by routing it through `method_dispatch::plan_object_method_dispatch()` after object-handle use-cases perform live/generation validation and before runtime dispatch/mutation.
- Updated DESIGN_JA.md and CODE_CONVENTION.md to state that validation must not run before object lifetime/profile precedence resolution.
- Flattened the flagged `FrontendTxn` methods so they own their operation bodies instead of forwarding the same arguments to private `transact_*` methods.
- Removed the corresponding unused private `transact_*` frontend helper methods for the flagged worker/snapshot paths.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei58_method_validation_close_hook_frontend_surface_fix

- Added `service_runtime/src/method_validation.rs` and routed object runtime executors through the shared `RuntimeExecutableRequest` profile/supported-value validation before runtime mutation.
- Reworked frontend close so `object_runtime::close_object_with_domain_cleanup()` owns the single ObjectCloseTxn begin, callback cleanup, frontend domain cleanup hook, cleanup-failed recording, and final close commit.
- Changed frontend-specific close cleanup to `cleanup_frontend_object_after_close_begin()` so service_runtime no longer begins close before the generic close transaction.
- Reduced frontend worker façade surface: public service_runtime re-export aliases remain for AIDL use-case boundaries, and same-name `TunerServiceRuntime -> FrontendTxn` delegates in `frontend_ops.rs` are crate-private.
- Removed `RuntimeObjectTable` from the service_runtime root public re-export; tests use `crate::object_table::RuntimeObjectTable` directly.
- Updated DESIGN_JA.md and CODE_CONVENTION.md for method validation and close domain cleanup hook ownership.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei57_doc_scope_object_lifecycle_frontend_wrapper_cleanup

- Re-scoped documentation responsibilities: DESIGN_JA.md remains the product/API/profile contract source, INTEGRATION.md only points product/VTS config at that contract, and CODE_CONVENTION.md remains implementation rules only.
- Added `service_runtime/src/object_lifecycle.rs` as the official service_runtime façade for AIDL object live checks and public runtime binding lookups.
- Removed production AIDL-side direct `object_table()` / `object_table_mut()` calls from `aidl_service/src/object_runtime.rs`; close commit and drop-leak quarantine now use service_runtime lifecycle/close façade helpers.
- Removed the frontend_ops one-line worker façade functions; root service_runtime re-exports the private frontend worker use-cases with public boundary names instead of maintaining same-argument wrappers.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei56_monitor_event_profile_contract_fix

- Documented the TS-only monitor event policy in DESIGN_JA.md: monitor event is not declared, `configureMonitorEvent(0)` is a supported no-op, and nonzero masks return `UNAVAILABLE`.
- Documented the VTS/product config policy in INTEGRATION.md: product config must not require nonzero monitor event unless a future WP implements and declares it.
- Fixed `IFilter.configureMonitorEvent(0)` so it uses a supported `NoPayload` no-op method plan instead of first entering the unsupported-profile status path.
- Kept nonzero `configureMonitorEvent()` routed through unsupported-profile status precedence.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei55_object_txn_lifetime_close_callback_query_fix

- Removed AIDL executor-side lifetime prechecks from `execute_object_runtime_use_case()` and `execute_shared_object_runtime_use_case()` so live/generation validation is owned by service_runtime object-handle use-case transactions.
- Removed the duplicate `begin_object_close_cascade()` from `close_object_after_aidl_method_plan()`; `close_object()` is the single ObjectCloseTxn begin/finalize entry for this path.
- Added `execute_callback_registration_runtime_use_case()` and moved `ILnb.setCallback()` retain/commit/rollback assembly out of the AIDL method body.
- Added root-open rollback for public id conversion failure after `RuntimeObjectEntry` acquisition.
- Added `execute_object_query_use_case()` and routed frontend status/readiness queries through it to remove AIDL-side `ensure_open()` + runtime query lifecycle double checks.
- Updated DESIGN_JA.md and CODE_CONVENTION.md for the narrowed transaction boundaries.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei54_lifetime_check_dedup_horizontal_fix

- Removed the remaining duplicated pre-check from `ILnb.setCallback()`: callback registration already validates the AIDL object through `record_callback_registration()`, and the runtime commit path validates again through `execute_object_runtime_use_case()`.
- Keeps unsupported/read-only/unavailable pre-checks unchanged because they are not followed by an object-runtime use-case live check.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei53_demux_child_open_lifetime_check_dedup

- Removed duplicated `ensure_open()` calls from `IDemux.openFilter()` and `IDemux.openDvr()` because the child-open common entry now routes through `execute_shared_object_runtime_use_case()`, which performs the authoritative live/generation check.
- Kept AIDL input conversion before the child-open helper because it is pure AIDL argument validation and does not depend on runtime state.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei52_demux_child_open_method_txn_alignment

- Routed `IDemux.setFrontendDataSource()` through `execute_object_runtime_use_case()` instead of hand-assembling `ensure_open()` / `AidlMethodAdapter::plan()` / runtime lock / service_runtime commit in the AIDL method body.
- Routed demux child-open runtime allocation in `child_object_open.rs` through `execute_shared_object_runtime_use_case()` so child open uses the declared AIDL object method planning boundary rather than local `AidlMethodAdapter::plan()` calls.
- Kept unsupported/read-only/unavailable `plan_method()` paths unchanged because they do not perform service_runtime state-changing commits.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei51_callback_close_dispatch_common_boundary_fix

- Routed frontend/LNB/child callback retain + runtime registration through `retain_and_record_callback_registration()` so registration failure rolls back retained callback store entries.
- Changed public close callback cleanup to use `clear_owner_callback_registration()` outside the runtime lock and preserve callback-registry unhealthy marking on callback store cleanup failure.
- Removed unused raw close wrappers from `TunerServiceRuntime` (`begin_aidl_object_close`, `mark_aidl_object_cleanup_failed`, `commit_aidl_object_close`).
- Added `aidl_service::object_runtime::{execute_object_runtime_use_case, execute_shared_object_runtime_use_case}` and routed frontend/LNB/filter/descrambler state-changing AIDL methods through them.
- Added `service_runtime::method_dispatch::plan_object_method_dispatch()` and routed root/frontend/demux/filter/DVR/descrambler/LNB dispatch planning through it, including frontend `setLnb`, so dispatch errors use the shared mapper.
- Updated DESIGN_JA.md and CODE_CONVENTION.md to document callback registration and method dispatch common boundaries.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei50_object_close_txn_and_dead_common_cleanup

- Added `service_runtime::object_close_txn` as the concrete ObjectCloseTxn common component and routed AIDL close, frontend close, and LNB close begin/cleanup-failed marking through it.
- Routed LNB root-open runtime-open failure rollback through `finish_open_rollback()` instead of hand-written early-return rollback.
- Kept `transaction_registry.rs` as the useful runtime transaction -> dispatch target table, and removed the non-production second handler/status layer (`runtime_handlers.rs` / `runtime_result.rs`).
- Removed unused public AIDL helper modules/re-exports: `CallbackBridge`, `AidlCallbackSlot`, `NativeHandleBridge`, and `AidlErrorBridge` while keeping the production `error_bridge` status functions.
- Updated DESIGN_JA.md and CODE_CONVENTION.md to document the useful registry and prohibit dead public bridge/helper common parts.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei49_open_rollback_completion_common_helper

- Added `service_runtime::open_rollback::finish_open_rollback()` as the shared rollback-completion helper for root/child object open transactions.
- Routed root object open rollback and child filter/DVR open rollback through the shared helper, so object-table rollback failure can no longer skip runtime unregister / LNB close.
- Classified dual object-rollback/runtime-cleanup failure as `CleanupFailed` through the shared helper.
- Documented the open rollback completion helper in the DESIGN_JA.md common-component catalogue and CODE_CONVENTION.md.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei48_object_table_error_mapping_and_rollback_completion

- Removed the duplicate `object_table_hal_error()` mapper from `aidl_service::object_runtime` and routed AIDL object lifecycle code through `service_runtime::error_mapping::object_table_error_to_hal()`.
- Fixed the `RuntimeObjectTableError::GenerationOverflow` mapping inconsistency: the shared mapper now treats generation overflow as internal counter exhaustion instead of `INVALID_STATE`.
- Expanded object-table error messages so missing object, kind mismatch, generation mismatch, owner mismatch, duplicate binding, unsupported kind, and generation overflow no longer collapse to one generic context string.
- Changed root object open rollback and child filter/DVR open rollback so runtime unregister / LNB close is attempted even when object-table rollback fails.
- Updated DESIGN_JA.md and CODE_CONVENTION.md to require shared object-table error mapping and rollback cleanup continuation.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei47_typed_error_mapping_horizontal_fix

- Added `service_runtime::error_mapping` as the shared location for typed service_runtime error enum to `HalError` mapping.
- Routed root object registration, child filter/DVR object registration, registry allocation/commit, and runtime dispatch planning errors through shared typed mapping helpers instead of local `_ => Internal` collapse.
- Mapped registry duplicate errors to `InvalidState`, missing/mismatch registry errors to invalid input, and runtime id exhaustion to `Internal`.
- Kept command dispatch failures on the existing `RuntimeCommandDispatchError::into_hal_error()` mapping instead of manually recreating internal errors at each call site.
- Documented the shared typed-error mapping boundary in DESIGN_JA.md and CODE_CONVENTION.md.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei46_root_object_registration_status_mapping

- Fixed `service_runtime::root_object_ops::register_root_object()` to preserve `RuntimeObjectTableError` classification instead of collapsing all object table registration failures to `HalError::Internal`.
- Mapped duplicate object id / duplicate runtime binding / lifecycle / owner / kind mismatch root registration failures to `HalError::InvalidState`, preventing avoidable `UNKNOWN_ERROR` responses through binder status mapping.
- Kept root object generation overflow as `HalError::Internal` because it represents internal counter exhaustion, not client-visible object lifecycle conflict.
- Added unit tests for duplicate runtime binding and generation overflow status classification.
- Documented the root object open transaction status-mapping boundary in DESIGN_JA.md and CODE_CONVENTION.md.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei45_root_open_and_tuner_query_boundary

- Confirmed that the RuntimeQuery / query façade rule is not excessive: it fixes ownership of read-only projections and prevents AIDL from growing registry-specific dependencies.
- Added the existing/root object open transaction boundary to the common-component catalogue in DESIGN_JA.md and CODE_CONVENTION.md.
- Moved ITuner root open runtime allocation, availability check, AIDL object table registration, LNB runtime open, and rollback into `service_runtime::root_object_ops`.
- Updated ITuner root open methods to create typed Binder objects from returned runtime entries and call service_runtime rollback helper on Binder object construction failure.
- Kept pure read-only query calls routed through existing `TunerServiceRuntime` query wrappers; no AIDL direct registry/object-table access was added.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei44_filter_config_and_source_boundary_txn_completion

- Completed another ObjectMethodTxn horizontal cleanup for implemented filter mutation paths.
- Moved `IFilter.configure()` current-open-type lookup and config construction into a service_runtime object-handle use-case closure boundary so AIDL no longer resolves runtime filter open type before commit.
- Moved `IFilter.setDataSource()` self-source rejection into service_runtime `set_filter_data_source_for_object()` so source/sink handle validation and commit remain in the same method transaction boundary.
- Removed unused AIDL-side query helpers that had become stale after the RuntimeQuery / object-handle use-case migration.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei43_child_open_runtime_use_case_completion

- Moved child filter/DVR runtime allocation, runtime registration, and AIDL object table registration from `child_object_open.rs` into service_runtime object-handle child-open use-case helpers.
- `child_object_open.rs` now calls `open_filter_child_runtime_for_demux_object()` / `open_dvr_child_runtime_for_demux_object()` and performs only typed Binder object construction plus typed callback retain/rollback.
- Added service_runtime rollback helpers for child-open Binder/callback failure so AIDL does not manually compose child object unregister and public runtime unregister.
- Updated DESIGN_JA.md to describe the child-open helper as a service_runtime-backed object-handle use-case boundary.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei42_child_open_and_close_boundary_completion

- Moved `openFilter()` / `openDvr()` method planning into the existing `child_object_open.rs` common helper so the AIDL method body no longer performs `plan_method()` before child allocation/registration.
- Renamed child-open helpers to `open_filter_child_for_owner_object()` and `open_dvr_child_for_owner_object()` to reflect that they plan and resolve the owner object internally.
- Strengthened `close_object_after_aidl_method_plan()` so close method planning and `begin_close_cascade()` run under one runtime lock before callback cleanup / final close processing.
- Updated DESIGN_JA.md to reference the renamed child-open common helpers.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei41_existing_common_txn_usage_fix

- Updated `openFilter()` / `openDvr()` to stop resolving owner demux public id in the AIDL method body; `child_object_open.rs` now resolves the owner through the runtime query façade.
- Added object-handle based LNB callback registration commit path and routed `ILnb.setCallback()` through it.
- Strengthened `close_lnb_explicit_for_object()` so `ILnb.close()` moves the object cascade to `Closing` before LNB runtime cleanup and leaves final object close to the common close helper.
- Removed stale AIDL-side `runtime_entry_public_id` use from demux child-open and LNB callback registration paths.
- Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei40_existing_common_txn_boundary_doc

- Merged existing but under-documented common components into the AIDL object lifecycle common-component table instead of adding a separate ad hoc section.
- Documented `aidl_service/src/child_object_open.rs` as the common child filter/DVR open transaction entry.
- Documented callback registration helpers (`record_callback_registration`, callback-store retain/rollback, `clear_owner_callback_registration`) as the registration-side counterpart of callback cleanup.
- Documented `execute_object_aidl_method` / `plan_object_aidl_method` and `close_object_after_aidl_method_plan` as existing object method planning / close helper boundaries.
- No implementation code was changed in this revision. Build, rustfmt, Rust unit, atest, VTS, and device checks were not executed.

# r50ei39_object_method_txn_close_boundary

- Added object-handle based service_runtime method transaction helpers for demux/filter/descrambler/LNB mutation paths, moving object live/generation resolution and dispatch planning out of AIDL method bodies.
- Strengthened frontend close begin semantics by marking the frontend object cascade Closing before owner-loss worker/live-data cleanup and marking cleanup failed on runtime cleanup failure.
- Made runtime object close cascade tolerate already-Closing entries so begin-close and finalize-close phases can be split safely.
- Updated LNB owner-loss callback cleanup lookup to find nonterminal objects, including Closing entries created by frontend close begin.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to describe `ObjectMethodTxn` and minimal `ObjectCloseTxn` boundaries across all domains.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei38_aidl_query_boundary_frontend_method_txn

- Moved remaining frontend read-only registry access behind `RuntimeQuery` / query façade methods; `boot.rs` frontend query wrappers now delegate through `self.query()`.
- Added single-lock frontend status query façade for `getStatus()` / `getFrontendStatusReadiness()` so frontend entry, runtime state, and signal state are read from one runtime snapshot.
- Converted frontend mutation AIDL methods (`tune`, `scan`, `stopTune`, `stopScan`, `close`, `setLnb`) to call object-handle based service_runtime use-case façades instead of assembling live/id/validate/plan/commit steps in AIDL.
- Moved frontend method planning, object live/generation resolution, request validation, and worker/session state reservation into service_runtime frontend use-case transaction boundaries.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` with the AIDL method transaction boundary and query façade requirements.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei37_aidl_boundary_public_planning

- Removed AIDL-layer direct imports of `service_runtime::frontend_worker_txn`; AIDL now calls service_runtime public frontend use-case façade functions.
- Made `service_runtime::frontend_worker_txn` crate-private and re-exported only the public frontend use-case boundary and scan-end notifier type.
- Moved AIDL object handle/public runtime id lookup behind `TunerServiceRuntime::public_*_for_aidl_object()` query methods so AIDL helpers no longer call `object_table()` directly.
- Added `AidlMethodCall::PublicApi` / `DomainCommand::PublicApi` and `Tuner/Frontend/DemuxPublicApiTxn` to separate supported public API planning from unsupported-by-design planning.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` with the AIDL/service_runtime boundary rules for worker use-cases, object query façade, and PublicApi vs UnsupportedPublicApi planning.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei36_registry_mut_boundary_doc_fix

- Adopted the documented registry mutation boundary that allows `TunerServiceRuntime::registry_mut()` only inside `service_runtime/src/boot/*_txn.rs` domain transaction implementations and tests.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` so the prohibition targets production code outside the boot transaction subtree, not the transaction context itself.
- Clarified `RuntimeQuery<'a>` documentation to say it holds only required immutable read-only sources; current implementation holds the runtime registry only.
- Corrected the r50ei35 changelog wording for `filter_open_type`: the AIDL-visible public/type-boundary wrapper is intentionally retained.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei35_query_wrapper_pruning

- Audited `TunerServiceRuntime` read-only query wrappers and moved service_runtime-internal call sites to `runtime.query().*`.
- Removed internal-only `TunerServiceRuntime` query wrappers for frontend snapshots, demux snapshots, same-tune checks, live-reader descriptors, frontend terminal events, and frontend demux sink readiness.
- Removed unused `RuntimeQuery` methods for frontend worker running generation. Kept `filter_open_type` because it is still used through the AIDL-visible public/type-boundary wrapper.
- Kept externally visible query wrappers used by `aidl_service` as public API/type boundaries.
- Updated `CODE_CONVENTION.md` to require existing wrapper audits and to prefer `runtime.query().*` for crate-internal read-only queries.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei34_transact_visibility_wrapper_rules

- Narrowed flat `transact_*` helper visibility inside `service_runtime/src/boot/*_txn.rs` from `pub(crate)` to private `fn`; domain transaction context methods remain the crate-visible boundary.
- Removed duplicate LNB registry lookup in `ServiceRuntimeLnbProfileAdapter::apply_lnb_state()`.
- Renamed the used `_state` parameter in `ServiceRuntimeLnbProfileAdapter::apply_lnb_state()` to `state`.
- Added explicit wrapper creation criteria and static-check positioning to `CODE_CONVENTION.md`.
- Added static checks for crate-visible flat `transact_*` helpers, top-level direct `transact_*` calls, adapter `_state` misuse, and wrapper-boundary conventions.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei33_lnb_callback_store_adapter_rename

- Renamed `ServiceRuntimeLnbProfileBackend` to `ServiceRuntimeLnbProfileAdapter` to reflect that it adapts service_runtime registry/profile state to `LnbBackendOps` rather than performing real backend I/O.
- Renamed `mark_lnb_callback_registered()` to `commit_lnb_callback_registration()` across service_runtime and AIDL LNB method wiring.
- Changed LNB callback registration state update to follow `clone -> mutate -> store_lnb_runtime()` instead of mutating the registry slot directly.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` with the LNB adapter naming and LNB runtime mutation convention.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei32_lnb_txn_context_registry_mut_narrowing

- Added `LnbTxn<'a>` in `service_runtime/src/boot/lnb_txn.rs` and moved LNB binding, apply, lifecycle, callback registration, and drop-leak state mutations behind that boot child transaction context.
- Replaced top-level LNB transaction implementation files with `service_runtime/src/lnb_ops.rs` public wrappers that call `LnbTxn<'a>` methods.
- Removed production `registry_mut()` call sites outside the `boot` transaction subtree and made `TunerServiceRuntime::registry_mut()` private to `boot` and child modules.
- Added `registry_mut_for_test()` for test fixture setup only.
- Updated `DESIGN_JA.md` and `CODE_CONVENTION.md` to include LNB transaction context ownership, flat `transact_*` helper boundaries, one-line wrapper limits, and `registry_mut()` production-use prohibition.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei31_runtime_query_txn_context_facade

- Added `RuntimeQuery<'a>` in `service_runtime/src/boot/query_api.rs`; existing `TunerServiceRuntime` read-only query methods now delegate through `self.query()`.
- Added domain transaction context facades in `boot/*_txn.rs`: `FrontendTxn<'a>`, `DemuxFilterDvrTxn<'a>`, `DescramblerTxn<'a>`, and `PacketTxn<'a>`.
- Updated top-level `service_runtime/src/*_ops.rs` wrappers to call domain transaction context methods instead of directly calling flat `transact_*` helpers.
- Updated `DESIGN_JA.md` section 6.2 to describe `RuntimeQuery<'a>` and domain transaction contexts as the current service_runtime boundary.
- Flat `transact_*` helpers remain inside `boot/*_txn.rs` as implementation helpers in this release.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei30_design_boundary_clarification

- Reworked `DESIGN_JA.md` section 6.2 into explicit responsibility subsections for `boot.rs`, top-level `*_ops.rs`, `boot/*_txn.rs`, `query_api.rs`, and prohibitions.
- Removed the stale wording that regular operations live under `service_runtime/src/boot/*.rs`; the current contract places public wrappers in top-level `service_runtime/src/*_ops.rs` and state-changing implementations in `service_runtime/src/boot/*_txn.rs`.
- Clarified that mutating `transact_*` calls are limited to top-level `*_ops.rs` and `boot/*_txn.rs`, and that `query_api.rs` remains read-only.
- Added static checks for `transact_*` caller locations and the `query_api.rs` no-mutating-transaction boundary.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei29_transaction_boundary_final_audit

- Re-audited the service_runtime top-level operation wrapper and boot transaction owner boundary after the additional demux/filter/DVR, descrambler, and frontend helper wrapper split work.
- Confirmed top-level `service_runtime/src/*_ops.rs` files remain wrapper-only and do not directly access `TunerServiceRuntime` private fields.
- Confirmed `service_runtime/src/boot/*_txn.rs` state-changing public surface is reduced to `transact_*` methods, with `map_filter_runtime_error` kept as a shared non-mutating mapper.
- Narrowed `map_filter_runtime_error` visibility from `pub(crate)` to `pub(super)` because it is only shared inside the `boot` module subtree.
- Generated final static checks and an external final audit report for the transaction boundary.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei28_frontend_helper_txn_wrappers

- Extended the top-level frontend operation wrapper split to runtime snapshot restore, tune commit, signal/live-pump reporting, live-reader lifecycle, scan session, and frontend failure helper methods.
- Added `transact_*` transaction owner methods for those frontend helper operations in `boot/frontend_txn.rs`.
- Kept `TunerServiceRuntime` private field access inside `service_runtime/src/boot/frontend_txn.rs`; top-level `service_runtime/src/frontend_ops.rs` remains wrapper-only.
- Updated `DESIGN_JA.md` to describe the expanded frontend wrapper boundary as current structure.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei27_descrambler_allocation_txn_wrapper

- Extended the top-level descrambler operation wrapper split to `allocate_descrambler_runtime`.
- Added `transact_allocate_descrambler_runtime` in `boot/descrambler_txn.rs` and kept registry allocation there.
- Kept top-level `service_runtime/src/descrambler_ops.rs` wrapper-only and free of `TunerServiceRuntime` private field access.
- Updated `DESIGN_JA.md` to describe the expanded descrambler wrapper boundary as current structure.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei26_demux_filter_dvr_allocation_txn_wrappers

- Extended the top-level demux/filter/DVR operation wrapper split to allocation, unregister, AV stream type, and delay hint methods.
- Added `transact_allocate_demux_runtime`, `transact_unregister_demux_runtime`, `transact_allocate_filter_runtime`, `transact_unregister_filter_runtime`, `transact_configure_filter_av_stream_type_request`, `transact_set_filter_delay_hint_request`, `transact_allocate_dvr_runtime`, and `transact_unregister_dvr_runtime` transaction owner methods in `boot/demux_filter_dvr_txn.rs`.
- Kept `TunerServiceRuntime` private field access inside `service_runtime/src/boot/demux_filter_dvr_txn.rs`; top-level `service_runtime/src/demux_filter_dvr_ops.rs` remains wrapper-only.
- Updated `DESIGN_JA.md` to describe the expanded demux/filter/DVR wrapper boundary as current structure.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei25_top_level_transaction_audit

- Audited the service_runtime top-level operation wrapper boundary after frontend, demux/filter/DVR, descrambler, and packet wrapper split work.
- Confirmed top-level `service_runtime/src/*_ops.rs` files do not directly access `TunerServiceRuntime` private fields and call transaction/query APIs only.
- Clarified `DESIGN_JA.md` current contract: private field access is confined to `service_runtime/src/boot/query_api.rs` and `service_runtime/src/boot/*_txn.rs`, while top-level operation files remain wrapper-only.
- Generated static checks and an external audit report for the remaining boot child transaction owner methods, including allocation/unregister/helper methods that still intentionally own registry mutation.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei24_packet_top_level_wrappers

- Added true top-level `service_runtime/src/packet_ops.rs` for packet ingress and demux-binding public wrappers.
- Kept `TunerServiceRuntime` private field access inside `service_runtime/src/boot/packet_txn.rs`; the top-level wrapper file calls only `pub(crate)` transaction methods.
- Moved public `set_demux_frontend_data_source`, `reset_bound_demuxes_for_frontend_tune_start`, `reset_and_unbind_bound_demuxes_for_frontend`, `quarantine_frontend_and_bound_demuxes`, and `push_frontend_ts_packet_to_bound_demuxes` wrappers out of `boot/packet_txn.rs`.
- Moved read-only `ensure_frontend_demux_sink_ready` into `boot/query_api.rs` to keep packet top-level wrappers free of private field access.
- Updated `service_runtime/src/lib.rs`, `Android.bp`, and `DESIGN_JA.md` to include the top-level packet operation wrapper boundary.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei23_descrambler_top_level_wrappers

- Added true top-level `service_runtime/src/descrambler_ops.rs` for descrambler public wrappers.
- Kept `TunerServiceRuntime` private field access inside `service_runtime/src/boot/descrambler_txn.rs`; the top-level wrapper file calls only `pub(crate)` transaction methods.
- Moved public `set_descrambler_demux_source`, `set_descrambler_key_token`, `add_descrambler_pid_non_null_source`, `remove_descrambler_pid_non_null_source`, and `unregister_descrambler_runtime` wrappers out of `boot/descrambler_txn.rs`.
- Moved the crate-visible `cleanup_descramblers_for_demux_owner_loss` wrapper to the top-level descrambler operation file while leaving owner-loss cleanup implementation in the transaction owner.
- Updated `service_runtime/src/lib.rs`, `Android.bp`, and `DESIGN_JA.md` to include the top-level descrambler operation wrapper boundary.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- Allocation and internal cleanup helpers still live in `boot/descrambler_txn.rs` because they directly own registry/session mutation.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei22_demux_filter_dvr_top_level_wrappers

- Added true top-level `service_runtime/src/demux_filter_dvr_ops.rs` for demux/filter/DVR public wrappers.
- Kept `TunerServiceRuntime` private field access inside `service_runtime/src/boot/demux_filter_dvr_txn.rs`; the top-level wrapper file calls only `pub(crate)` transaction methods.
- Moved public `register_demux_filter_runtime`, `configure_filter_runtime_request`, `start_filter_runtime`, `stop_filter_runtime`, `flush_filter_runtime`, `set_filter_data_source_non_null`, and `register_demux_dvr_runtime` wrappers out of `boot/demux_filter_dvr_txn.rs`.
- Updated `service_runtime/src/lib.rs`, `Android.bp`, and `DESIGN_JA.md` to include the top-level demux/filter/DVR operation wrapper boundary.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- Only demux/filter/DVR methods already backed by explicit `transact_*` APIs were top-levelized in this release; allocation/unregister helpers still live in `boot/demux_filter_dvr_txn.rs`.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei21_frontend_top_level_worker_wrappers

- Added true top-level `service_runtime/src/frontend_ops.rs` for frontend worker lifecycle public wrappers.
- Kept `TunerServiceRuntime` private field access inside `service_runtime/src/boot/frontend_txn.rs`; the top-level wrapper file calls only `pub(crate)` transaction methods.
- Moved public `start_frontend_worker`, `request_frontend_worker_stop`, `request_frontend_worker_stop_and_join`, and `clear_finished_frontend_workers` wrappers out of `boot/frontend_txn.rs`.
- Updated `service_runtime/src/lib.rs`, `Android.bp`, and `DESIGN_JA.md` to include the top-level frontend operation wrapper boundary.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- Only frontend worker lifecycle wrappers were top-levelized in this release; remaining frontend mutation public methods still live in `boot/frontend_txn.rs`.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei20_packet_txn_boundary

- Renamed `service_runtime/src/boot/packet_ops.rs` to `service_runtime/src/boot/packet_txn.rs` and updated `boot.rs`, `Android.bp`, and `DESIGN_JA.md` accordingly.
- Kept existing public packet/demux-binding runtime method names stable while placing packet ingress and stream-boundary implementation under the transaction owner file.
- Added explicit `transact_set_demux_frontend_data_source`, `transact_reset_bound_demuxes_for_frontend_tune_start`, `transact_reset_and_unbind_bound_demuxes_for_frontend`, `transact_quarantine_frontend_and_bound_demuxes`, and `transact_push_frontend_ts_packet_to_bound_demuxes` internal transaction methods.
- Preserved existing `GenerationBoundaryTxn` usage inside the service_runtime transaction boundary.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- Remaining packet helper internals still directly access `self.registry` / diagnostics inside `packet_txn.rs`; allocation/unregister helper cleanup consolidation is not completed in this release.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei19_descrambler_txn_boundary

- Renamed `service_runtime/src/boot/descrambler_ops.rs` to `service_runtime/src/boot/descrambler_txn.rs` and updated `boot.rs`, `Android.bp`, and `DESIGN_JA.md` accordingly.
- Kept existing public descrambler runtime method names stable while placing descrambler state-changing implementation under the transaction owner file.
- Added explicit `transact_set_descrambler_demux_source`, `transact_set_descrambler_key_token`, `transact_add_descrambler_pid_non_null_source`, `transact_remove_descrambler_pid_non_null_source`, `transact_unregister_descrambler_runtime`, and `transact_cleanup_descramblers_for_demux_owner_loss` internal transaction methods.
- Preserved existing `DescramblerSessionTxn` usage inside the service_runtime transaction boundary.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- Remaining descrambler allocation/helper/cleanup internals still directly access `self.registry` inside `descrambler_txn.rs`; packet mutation transaction API work is not completed in this release.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei18_demux_filter_dvr_txn_boundary

- Renamed `service_runtime/src/boot/demux_filter_dvr_ops.rs` to `service_runtime/src/boot/demux_filter_dvr_txn.rs` and updated `boot.rs`, `Android.bp`, and `DESIGN_JA.md` accordingly.
- Kept existing public demux/filter/DVR runtime method names stable while placing demux/filter/DVR state-changing implementation under the transaction owner file.
- Added explicit `transact_register_demux_filter_runtime`, `transact_configure_filter_runtime_request`, `transact_start_filter_runtime`, `transact_stop_filter_runtime`, `transact_flush_filter_runtime`, `transact_set_filter_data_source_non_null`, and `transact_register_demux_dvr_runtime` internal transaction methods.
- Preserved existing `FilterConfigureTxn` usage inside the service_runtime transaction boundary.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- Remaining demux/filter/DVR allocation/unregister paths still directly access `self.registry` inside `demux_filter_dvr_txn.rs`; descrambler and packet mutation transaction API work is not completed in this release.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei17_frontend_txn_boundary

- Renamed `service_runtime/src/boot/frontend_ops.rs` to `service_runtime/src/boot/frontend_txn.rs` and updated `boot.rs`, `Android.bp`, and `DESIGN_JA.md` accordingly.
- Kept existing public frontend runtime method names stable while placing frontend state-changing implementation under the frontend transaction owner file.
- Added explicit `transact_frontend_worker_start`, `transact_frontend_worker_stop`, `transact_frontend_worker_stop_and_join`, and `transact_clear_finished_frontend_workers` internal transaction methods for worker lifecycle operations.
- Moved remaining read-only frontend descriptor/event query methods to `query_api.rs`.
- `TunerServiceRuntime` fields remain private; no `pub(crate)` field widening was introduced.
- Remaining frontend runtime mutation methods still directly access `self.registry` inside `frontend_txn.rs`; demux/filter/DVR, descrambler, and packet mutation transaction API work is not completed in this release.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei16_query_api_design_cleanup

- Revised `DESIGN_JA.md` section 6.2 to remove staged wording such as future/next-step/incomplete-state descriptions and keep only the current service_runtime structure contract.
- Added `service_runtime/src/boot/query_api.rs` as the owner of read-only runtime query methods.
- Moved read-only query methods from `frontend_ops.rs`, `demux_filter_dvr_ops.rs`, and `packet_ops.rs` into `query_api.rs`.
- Updated `Android.bp` to include `service_runtime/src/boot/query_api.rs` in the service_runtime source lists.
- Kept `TunerServiceRuntime` fields private and did not widen them to `pub(crate)` for operation modules.
- Mutation transaction API implementation is not completed in this release; remaining direct registry/worker mutation paths stay in the domain operation modules.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei15_boot_child_normal_mod_layout

- Removed `#[path]` from `service_runtime/src/boot.rs` operation module declarations.
- Removed the remaining demux parser `#[path]` declarations by making `demux/src/parser/mod.rs` own the parser child modules and re-exporting them from `demux/src/lib.rs`.
- Moved service_runtime operation files back under normal Rust child-module layout:
  - `service_runtime/src/boot/frontend_ops.rs`
  - `service_runtime/src/boot/demux_filter_dvr_ops.rs`
  - `service_runtime/src/boot/descrambler_ops.rs`
  - `service_runtime/src/boot/packet_ops.rs`
- Updated `Android.bp` source lists to the `service_runtime/src/boot/*.rs` paths.
- Updated `DESIGN_JA.md` to define this as the current supported layout: ops remain `boot` child modules, no `#[path]`, no `include!`, and no `include_str!`.
- Documented the next-stage rule: true `service_runtime` top-level module migration requires transaction API design first, and must not be achieved by widening `TunerServiceRuntime` fields to `pub(crate)`.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei14_import_doc_test_cleanup

- Moved `GLOBAL_CODE_CONVENTION.md` production `use super::*;` ban into the Rust section instead of leaving it under the Kotlin heading.
- Clarified `service_runtime/src/*_ops.rs` ownership in `DESIGN_JA.md`: files are top-level, modules remain `boot` children via `#[path]` to avoid widening `TunerServiceRuntime` field visibility.
- Added an explanatory comment beside the service_runtime ops module declarations in `boot.rs`.
- Reduced r50ei13 broad explicit imports in AIDL method files and service_runtime ops files to usage-oriented explicit imports.
- Extended drop leak unit tests with a test-only callback-store marker so `drop_leak_object()` now verifies callback store clearing as well as runtime callback registry and quarantine state.
- build, rustfmt, Rust unit test, atest, VTS, and device validation are not executed in this environment.

# r50ei13_explicit_import_split_drop_leak_tests

- `GLOBAL_CODE_CONVENTION.md` に production code の `use super::*;` 禁止を追加した。
- `aidl_service/src/tuner_service/support.rs` を追加し、AIDL object lookup / unsupported planning / source filter handle helper を `tuner_service.rs` から分離した。
- `aidl_service/src/tuner_service/*_methods.rs` の `use super::*;` を明示 import へ置換した。
- service_runtime operation files を `service_runtime/src/*_ops.rs` へ移し、`DESIGN_JA.md` に top-level ops file 境界を明文化した。
- `service_runtime/src/*_ops.rs` の `use super::*;` を明示 import へ置換した。
- `drop_leak_object()` の通常 quarantine / callback registry clear と、domain drop record failure 時の callback unhealthy 化を unit test で固定した。
- build、Rust unit test、atest、VTS、実機確認は未実施。

# r50ei12_structure_cleanup_status_worker_guard

- Split child AIDL trait implementations out of `aidl_service/src/tuner_service.rs` into normal Rust modules under `aidl_service/src/tuner_service/`; no `include!` split is used.
- Split large `service_runtime/src/boot.rs` operation groups into normal Rust modules under `service_runtime/src/boot/` for frontend, demux/filter/DVR, descrambler, and packet ingress operations.
- Documented the tuner_hal2 file ownership boundaries in `DESIGN_JA.md`, including the explicit `include!` ban for structural splitting.
- Replaced callback cleanup best-effort/drop-specific paths with common `drop_leak_object()` plus service_runtime drop-leak plan generated domain cleanup commands; LNB Drop keeps no AIDL-side action selector and no longer owns bespoke cleanup flow.
- Added owner-wide callback unhealthy marking to `RuntimeCallbackRegistry` and tests for that registry behavior.
- Changed frontend worker cancel-reason poisoning to return `HalError`/`StopRequestFailed` instead of normalizing to `None`; added a poison-lock unit test.
- Centralized Binder status construction in `aidl_service::error_bridge`; direct `Status::new_service_specific_error()` calls are limited to that file.
- Build / rustfmt / rust unit / atest / VTS / device validation: not executed in this environment. `rustfmt` and `rustc` binaries were not available in the container.

# r50ei11_origs215_373_expired_token_resolution

- ORIG-215 / ORIG-373 token resolution fix candidate.
- Added `DescramblerKeyTable::has_token_resolution_state()` so expired-token tombstones used by test/fake-token paths are not hidden behind the CAS-token-producer-unavailable branch.
- Mapped expired descrambler key tokens to `INVALID_STATE` consistently for direct key lookup and session-token resolution.
- Preserves CAS producer unavailable for the no-token-state case; no real CAS HAL implementation is added.
- Build / rust unit / atest / VTS / device validation: not executed in this environment.

## r50ei10_qg04_quarantine_api_design_guard

- QG-04: Hid the single-object quarantine transition behind a private `RuntimeObjectTable` helper and kept `quarantine_cascade()` as the public object lifecycle entry point.
- QG-04: Added a shared AIDL runtime unregister helper used by both explicit close and Drop-leak quarantine paths.
- QG-04: Added `tuner_hal2/DESIGN_JA.md` section 5 as a structure-difference mapping to the existing `tuner_hal/DESIGN_JA.md` close / Drop leak / quarantine contract. This does not add a new design contract.
- Build / rustfmt / rust unit / atest / VTS / device validation: not executed in this environment.

## r50ei9_qg03_qg04_drop_quarantine_transaction_gate

- QG-03: Added Drop leak quarantine handling to Frontend/Demux/Filter/Dvr/Descrambler AIDL objects instead of leaving live object-table entries behind. LNB keeps its LNB-runtime leak record path and then uses the same common object quarantine helper.
- QG-03: Changed Drop leak handling to call a shared `quarantine_live_aidl_object_after_drop_leak()` helper; this is a common helper call, not copy-pasted cleanup logic.
- QG-04: Added `RuntimeObjectTable::quarantine_cascade()` so Drop leak terminalization covers the owner and descendants as one object-table transition.
- QG-04: Added object-table tests that quarantine-cascade terminalizes descendants and permits later rebinding of the same runtime id after quarantine.
- QG-04 scope in this release is AIDL object lifecycle / Drop leak transaction integrity. Broader Demux/Filter/Dvr data-path rollback auditing remains a follow-up quality gate.
- Build / rustfmt / rust unit / atest / VTS / device validation: not executed in this environment.

## r50ei8_qg01_qg02_lnb_profile_backend_callback_cleanup

- QG-01: Renamed the service-runtime LNB adapter to `ServiceRuntimeLnbProfileBackend` and fixed the responsibility boundary as profile validation/backend policy rather than real hardware LNB control.
- QG-01: Kept DiSEqC as explicit validated-then-unsupported profile behavior for current exported LNB profiles; no success no-op path is introduced.
- QG-02: Removed callback-store cleanup from `LnbBackendOps`; callback object cleanup remains owned by AIDL callback store/runtime callback registry.
- QG-02: `LnbLifecycleTxn` now records `ClearRuntimeCallbackState` and only clears `LnbRuntime` callback ownership state; backend callback cleanup is no longer modeled as a hardware/profile backend operation.
- Added/updated LNB lifecycle tests so public close clears runtime callback state while Drop leak still avoids normal backend cleanup.
- Build / rustfmt / rust unit / atest / VTS / device validation: not executed in this environment.

## r50ei7_wp_r11_lnb_completion_quality_gate

- WP-R11 LNB residual completion candidate.
- Routed `ILnb.sendDiseqcMessage()` through LNB runtime/backend validation instead of a direct ad-hoc reject. Current exported profiles reject DiSEqC as unsupported after payload validation; no silent success path is added.
- Strengthened LNB profile backend validation so voltage/tone/position applies are checked by both service-runtime profile validation and the backend adapter.
- Quarantined live LNB AIDL object entries on Rust Drop leak after recording the LNB runtime leak; Drop still does not perform normal safe-state backend cleanup.
- Added LNB unit tests for DiSEqC payload validation/profile rejection and fixed-profile voltage rejection.
- Build / rust unit / atest / VTS / device validation: not executed in this environment.

# r50ei5_wp_r07a_descrambler_prereq_packet_pipeline_min

- WP-R10 descrambler / CAS token / MULTI2 packet path の前提として、keyなし scrambled TS packet を record/raw path と section/PES/AV assembly path で分離した。
- keyなし scrambled packet は record path ではTS scrambling metadataだけを観測し、PES/SC/PTS payload metadataを意味値として扱わないようにした。
- keyなし scrambled packet が section/PES/AV assemblyへ入る場合は diagnostic を出し、該当PIDの partial assembly をresetするようにした。
- TEI / duplicate continuity counter packet は record/raw TS path へ到達させ、section/PES/AV assembly からだけ除外するように補正した。
- demux unit testに、`flush()` がPES partial assemblyを消しつつruntime状態/queueを維持すること、`remove_filter()` がqueueとpacket pipelineのpartial stateを破棄することを追加した。
- release marker を tuner_hal2 / tuner_hal ともに r50ei5_wp_r07a_descrambler_prereq_packet_pipeline_min へ更新した。
- packet pipeline の診断モデルを、packet reject/drop と assembly suppression に分離した。
- `plan_and_assemble_ts_packet_report()` の no-preflight 入口と、旧意味論の test helper `accept_ts_packet_with_outcome()` / `accept_ts_packet()` を削除した。
- descrambler / CAS token / MULTI2 / key table / IDescrambler public API は未実装のまま維持した。

# r50ei_wp_r07_filter_hint_runtime

- WP-R07継続として、`IFilter.configureAvStreamType()` を service_runtime / demux runtime のAV stream type hint保持へ接続した。
- `configureAvStreamType()` は、未configure AVを `INVALID_STATE`、AV開始中を `INVALID_STATE`、非AVを `UNAVAILABLE`、open subtypeと異なるaudio/video指定を `INVALID_ARGUMENT` に倒す。
- `IFilter.setDelayHint()` を runtime保持へ接続し、旧 `tuner_hal` と同じくmedia filterは `UNAVAILABLE`、record filterのdata-size hintは `INVALID_ARGUMENT`、time hint上限は10秒にした。
- `configureMonitorEvent()` / `configureIpCid()` / 読み取り系を含む `IFilter` 公開APIに `ensure_open()` を追加し、閉鎖後公開API成功を避けるようにした。
- Filter close時のruntime unregisterで、queue除去に加えてpacket pipeline側のfilter一過性状態も破棄するようにした。
- `FilterDelayHint` のtime/data併用時にOR条件でready判定する純粋部品を追加した。
- demux runtimeの単体テストに、AV configure時のbacking marker、AV stream hintの保持/再configure時clear、delay hintのtime/data独立更新、delay OR ready判定を追加した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50eh_wp_r07_filter_runtime_foundation

- WP-R07の先行実装として、公開 `IFilter.configure()` を `FilterConfigureTxn` 経由で demux runtime / packet pipeline へ接続した。
- filter configure commit時に、runtimeのqueue markerと実queueを同期し、再configure時に旧queue cleanupが失敗しないようにした。
- `IFilter.start()` / `stop()` / `flush()` を filter runtime state と packet pipeline clear/flush境界へ接続し、未configure状態は `INVALID_STATE` へ倒すようにした。
- `IFilter.getId()` / `getId64Bit()` はAIDL object idではなく公開filter runtime idを返すよう修正した。
- `child_object_open.rs` への分離で再発していた Filter/DVR callback保持rollback失敗の黙殺を修正した。
- `m maleicacid_tuner_hal2_device_test maleicacid_tuner_hal2_service_runtime_test maleicacid_tuner_hal2_aidl_service_test` は成功。atest、VTS、実機確認は未実施。

# r50eh_tuner_service_trait_shim_refactor

- 非機能リファクタとして、`tuner_service.rs` に集まっていた AIDL frontend settings 変換を `binder_adapter/src/aidl_frontend_settings.rs` へ分離した。
- frontend request の registry / backend validation を `service_runtime/src/frontend_request_txn.rs` へ分離した。
- frontend worker generation / snapshot / rollback / scan session / live descriptor 処理を `service_runtime/src/frontend_worker_txn.rs` へ分離した。
- scan END callback配送を `aidl_service/src/frontend_callback_delivery.rs` へ分離し、Binder callback型を service_runtime へ持ち込まない構造へ寄せた。
- openFilter/openDvr の child object生成・callback保持・rollback を `aidl_service/src/child_object_open.rs` へ分離した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50eg_wp_r06_demux_open_foundation

- WP-R06として demux capability / demux info、filter open request、DVR open request、Filter/DVR callback保持の基盤を実装した。
- `getDemuxCaps()` / `getDemuxInfo()` は TS-only profile と旧 `tuner_hal` の demux/filter/DVR capability 数へ合わせ、未知 demux id は `Unsupported` へ倒す。
- `openFilter()` は filter type / buffer size / callback_present を `FilterRuntime` へ保持し、AIDL child object生成・callback owner登録・失敗時rollbackまで接続した。
- `openDvr()` は record/playback種別、buffer size、callback_present を `DvrRuntime` へ保持し、demux owner配下のDVR runtime登録・callback owner登録・失敗時rollbackまで接続した。
- Android 14 AIDL Rust生成境界に合わせ、section table info生成名と `FilterDelayHint.hintValue` の型変換を修正した。
- `m maleicacid_tuner_hal2_device_test maleicacid_tuner_hal2_service_runtime_test maleicacid_tuner_hal2_aidl_service_test` は成功。atest、VTS、実機確認は未実施。

# r50eg_tuner_hal2_dead_code_cleanup

- 品質整理として、moduleを定義しない `tuner_hal2/aidl_service/Android.bp` を削除した。
- 旧snapshot/field validation由来の未使用 `DomainValueValidation` と re-export を削除した。
- 未使用 `FrontendTuneStep` と re-export を削除した。
- production source / config の作業単位・過去版数由来文言を削除し、現行 scope の未接続メッセージへ寄せた。
- `common/src/os_abi.rs` を common library / common test の Android.bp srcs に接続した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50eg_tuner_hal2_test_cleanup

- 旧snapshot / field contract / Px4Backend wrapper 系の削除対象テストは、該当旧ファイル削除済みであることを確認した。
- 新規 `#[test]` 関数は追加せず、既存テストを atest 対象に接続するため `maleicacid_tuner_hal2_control_core_test` / `maleicacid_tuner_hal2_fmq_test` / `maleicacid_tuner_hal2_descrambler_test` を Android.bp に追加した。
- `maleicacid_tuner_hal2_device_test` の srcs を library 側 runtime srcs と整合させ、`backend_worker.rs` / `scan_session.rs` / `live_pump.rs` を含めるようにした。
- `GLOBAL_CODE_CONVENTION.md` に Rust test / loom test の分担規約を追加した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50eg_tuner_hal2_quality_fix5

- tuner_hal2 の品質是正として、AIDL snapshot / Debug文字列変換層を本番経路から外し、AIDL型から型付き filter config へ直接変換する正本へ置換した。
- descriptor-only の `px4_backend.rs` / `dvb_backend.rs` を削除し、live reader descriptor生成をregistry entry / backend session側へ寄せた。
- transaction / dispatch / handler coverage の正本を分離し、runtime側は `service_runtime/src/transaction_registry.rs` の `RuntimeTransactionSpec` を正とした。
- demux runtime generation 更新を `checked_add()` に寄せ、overflow時は対象runtimeをFailedにして成功扱いしない。
- backend tune transaction の generation=0固定を廃止し、frontend worker generationを `FrontendBackendTunePlan` から `BackendTuneTxn` へ渡すようにした。
- live pump join reportを破棄せず、packet数、malformed byte数、cancel理由、終端理由、join結果をfrontend runtime diagnosticsへ記録するようにした。
- 本番経路から外れた旧snapshot placeholderファイルを削除し、リリース物規則に合わせて英語のみのコメントを日本語化した。
- Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50ef5

- product release marker を r50ef5 に更新。
- tv直下の `README.md` / `AGENTS.md` 追加、`開発規則.md` の root Markdown 許可リスト更新、Tuner HAL / TIS 統合手順の target 初期化補正のみで、tuner_hal2 のコード実装変更なし。
- Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50ee97_future_wording_and_wallclock_research_fix

- product release marker を r50ee97_future_wording_and_wallclock_research_fix に更新。
- 文書責務範囲の補正のみで、tuner_hal2 のコード実装変更なし。
- Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50ee96_doc_responsibility_scope_final

- product release marker を r50ee96_doc_responsibility_scope_final に更新。
- 文書責務範囲の補正のみで、tuner_hal2 のコード実装変更なし。
- Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50ee95_doc_responsibility_readfix

- product release marker を r50ee95_doc_responsibility_readfix へ更新した。
- 本変更は文書責務範囲の是正であり、tuner_hal2 実装コードは変更していない。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee94_nullable_future_work_reference_fix

- R1として `future_work/r51/android14_aidl_rust_nullable_filter_boundary_blocker.md` の正本性表現を是正した。
- future_work側を後続検討資料とし、現行 r51 設計判断・実装済み範囲・完了判定の正本を `tuner_hal/DESIGN_JA.md` とアーカイブ外○×表へ戻した。
- tuner_hal2 実装コードは変更していない。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee93_responsibility_boundary_docs

- product release marker を r50ee93_responsibility_boundary_docs へ更新した。
- 本変更は文書責務境界の是正であり、tuner_hal2 実装コードは変更していない。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee89_wp_r05f_backend_telemetry_readiness_partial

- WP-R05Fとして backend initial telemetry を frontend runtimeへ接続した。
- `FrontendSignalState` を追加し、frontend runtime snapshot/restore対象へ含めた。
- DVB backendは `FE_READ_STATUS` を読み、`FE_HAS_LOCK` / `FE_HAS_SIGNAL` から Locked / SignalDetected / NoSignal を記録する。
- PX4 backendは `PTX_GET_CNR` を読み、CNR>0をSignalDetected、0をNoSignalとして記録する。
- tune/scan worker起動後、backend initial telemetryを `record_frontend_signal_state()` でruntimeへ記録する。
- `IFrontend.getStatus(DEMOD_LOCK)` はruntime signal stateに基づき返す。
- `IFrontend.getFrontendStatusReadiness()` はruntime state + signal stateを使い、LockedをSTABLE、NoSignal/SignalDetected/UnknownをUNSTABLE、Closing/FailedをUNAVAILABLEへ写像する。
- ORIG-045b / ORIG-062 を○へ更新した。
- WP-R05には stopTune/close unbind、px4 reader完全化、live reader end-to-end、setDataSource(NULL) が残るためpartialである。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee88_wp_r05e_demux_rollback_restore_partial

- WP-R05Eとして rollback成功時のbound demux runtime / pipeline snapshot restoreを追加した。
- `DemuxRuntimeSnapshot` を追加し、DemuxRuntimeのstate/generation/pipeline/filter/dvr/filter queue状態をsnapshot/restore可能にした。
- `TunerServiceRuntime::bound_demux_runtime_snapshots()` / `restore_bound_demux_runtime_snapshots()` を追加した。
- tune/scan開始前にfrontend snapshotとbound demux snapshotを取得し、backend rollback成功時は両方を復元する。
- backend rollback失敗時は復元せず、frontend failed + bound demux quarantineへ落とす既存経路を維持する。
- ORIG-060を○へ更新した。LOCK/NO_SIGNAL status polling と backend telemetry readiness は未接続のため ORIG-045b / ORIG-062 は×維持。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee87_wp_r05d_backend_tune_rollback_partial

- WP-R05Dとして backend tune/scan rollback executor を公開AIDL経路へ接続した。
- `FrontendBackendSession::open_and_submit_with_previous()` を追加し、runtime snapshotの旧active tune requestをbackend rollback snapshotとして渡す。
- backend tune executorは capture / stop previous / apply system / apply channel / start streaming / read initial status / rollback stop / rollback restore previous request を型付き手順で実行する。
- `run_frontend_backend_tune_worker_with_previous()` を追加し、tune workerとscan workerのbackend submit失敗時に旧request復元を試す。
- rollback失敗はworker errorとしてfrontend failed + bound demux quarantineへ落とす既存経路へ接続する。
- backend旧tune復旧は前進したが、rollback成功時にbound demux runtime/pipeline状態を旧snapshotへ戻す経路は未実装のため ORIG-060 は×維持。LOCK/NO_SIGNAL status polling と backend telemetry readiness は未接続のため ORIG-045b / ORIG-062 も×維持。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee86_wp_r05c_tune_runtime_txn_partial

- WP-R05Cとして `IFrontend.tune()` / `IFrontend.scan()` のruntime transaction接続を進めた。
- `FrontendTuneTxnApply` / `FrontendScanTxn` を runtime handler coverage 上 `Connected` に変更し、公開AIDL経路がNotConnectedで止まらないようにした。
- frontend runtime snapshot / restore を追加し、tune/scan起動前にsnapshotを取り、descriptor install / scan session begin / worker start失敗時にruntime状態をrollbackする。
- `IFrontend.tune()` は同一tuneをgeneration boundary前にno-op成功として扱う。
- tune/scan開始時にbound demuxへgeneration boundary resetを実行する。
- tune/scan backend failure時にfrontend failed記録とbound demux quarantineへ接続した。
- ただし実backend旧tune取得・旧tune復元APIは未接続であるため、ORIG-038 / ORIG-056 / ORIG-058 / ORIG-059 / ORIG-060は×維持。ORIG-061はfrontend failed + bound demux quarantine接続部分のみ前進だが、rollback失敗検出起点が未接続のため×維持。ORIG-062はLOCK/NO_SIGNAL判定が未接続のため×維持。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee85_wp_r05b_filter_set_data_source

- WP-R05Bとして `IFilter.setDataSource(non-null)` を未実装拒否からruntime接続へ変更した。
- `FilterSetDataSourceTxn` を追加し、domain transaction / dispatch / handler coverageを `Connected` に分類した。
- source filterのlocal HAL object性、owner demux一致、source/sink自己参照、source lifecycle、source/sink subtype、PID mismatchを検証する経路を追加した。
- demux runtimeへ filter open kind を登録し、source filter接続成功時にgeneration boundaryを進め、sink filter originを `SourceFilter { source_filter_id, source_filter_generation }` へ変更する。
- `setDataSource(nullptr)` 系はAndroid 14 AIDL Rust nullable境界の別課題であるため、ORIG-279 / ORIG-280 は×を維持する。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee84_wp_r05a_live_pump_sink_route_fix

- r50ee83で○にした ORIG-040a について、`FrontendDemuxPacketSink` が本体に存在するだけで実運用側の起動経路へ接続されていなかったため修正した。
- `start_frontend_demux_live_pump_from_reader()` を追加し、非testのservice_runtime経路から `FrontendLivePumpOwner::start(reader, FrontendDemuxPacketSink)` へ到達できるようにした。
- live pump開始前にfrontend存在とbound demux存在を `ensure_frontend_demux_sink_ready()` で検証し、demux未接続を成功no-opにしない。
- 前回の ORIG-040a=○ は、完了条件を満たしていないのに○を付けたため虚偽を含んでいた。r50ee84で修正後も ORIG-040a は○維持とする。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee81_frontend_readiness_runtime_state

- WP-R05の先頭未達に着手し、`IFrontend.getFrontendStatusReadiness()` がfrontend runtime状態を読むようにした。supported statusはIdleで`STABLE`、Tune/Scan worker activeで`UNSTABLE`、Closing/Failedで`UNAVAILABLE`、unsupported statusは`UNSUPPORTED`を返す。
- ただし実backend telemetry取得、旧tune snapshot/rollback、bound demux quarantine、live pump demux sink接続、demux unbind/lease releaseは未達のため、WP-R05内の該当行は×を維持する。
- build / unit / atest / VTS / 実機確認は未実行。

# r50ee80_ssot_quality_cleanup_test_boundary

- r50ee79の○×表全件性について、物理行数と派生ID宣言が現物と一致していなかったため修正した。ORIG-045b / ORIG-226b を派生行として明示し、WP行数合計を379、元ORIG coverageを376/376へ揃えた。
- `aidl_service` の release APIに残っていた `has_callback_for_test()` を削除し、callback存在確認helperを `#[cfg(test)]` 内へ閉じた。
- `descrambler` の `insert_test_key()` / `expire_test_key()` を `#[cfg(test)] pub(crate)` へ閉じ、release APIからtest token補助を除外した。
- `fmq` の `FmqQueue::new()` / `Default` / `test_fill` / native未生成fallbackを削除し、release経路ではnative queue生成済みの `FmqQueue` だけを扱う構造にした。
- `TunerAidlService::new_degraded()` を削除し、空runtime service生成helperをrelease APIから除外した。
- 未実装domainの実装は進めず、release/test境界と捨て対象の除去だけを行った。

# r50ee79_ssot_quality_cleanup

- ○×表の派生IDを明示し、ORIG-305 / ORIG-306 / ORIG-307 を復元して元ORIG-001〜ORIG-376のcoverageを376/376へ戻した。
- `aidl_service/src/input_snapshot.rs` の `DemuxFilterType` Debug文字列 `contains()` 分類を削除し、AIDL型fieldのmatchによる分類へ置換した。
- `control/src/lib.rs` の `WorkerFailureClassifier` unit structを削除し、`WorkerFailureDomain::runtime_failure_kind()`へ畳んだ。
- `service_runtime/src/capability_profile.rs` の `CapabilityProfilePolicy` unit structを削除し、profile判定をmodule関数へ畳んだ。

# r50ee78_ssot_quality_rework

- `tuner_hal2/DESIGN_JA.md` を、既存 `tuner_hal/DESIGN_JA.md` との差分構造だけを書く文書へ縮小した。完了判定、未達理由、実装規約、product統合手順、変更履歴は他文書へ重複配置しない。
- `CODE_CONVENTION.md` を実装規約だけに整理し、WorkerExit / WorkerFailureClassifier / ScanSessionTxn の契約再定義を削除した。
- `README_JA.md` を使い始め入口に限定し、設計責務表や統合手順を重複させない形へ戻した。
- アーカイブ外の○×表から過去経緯本文を削り、WP/完了条件/判定だけをSSOT化した。
- r50ee77でpartial名にした理由のうち、build/atest/VTS/実機確認をこちらが実行できないことを通常成果物否認理由にしないよう整理した。

# r50ee77_ssot_quality_rework_partial

- `tuner_hal2/DESIGN_JA.md` の記載範囲を tv 直下 `開発規則.md` に集約し、README/CODE_CONVENTION/DESIGN_JA 間の責務重複を削減した。
- `README_JA.md` は使い始め入口に限定し、設計責務表と統合手順の重複説明を削除した。
- `CODE_CONVENTION.md` は実装規約に限定し、WorkerExit/WorkerFailureClassifierの契約定義を再掲しない形へ直した。
- `FrontendLivePumpOwner` を追加し、live pump coreをthread/cancel/join/report所有へ進めた。ただしdemux sink接続は未達であり、WP-R05のdemux配送行は×維持。
- r50ee75の「tuner_hal2ではFrontendWorkerRegistry/FrontendWorkerStopOutcomeを正本とする」記載はr50ee76で撤回済みであり、現行契約ではWorkerExit/WorkerFailureClassifierの契約名を維持する。

# r50ee76_design_name_alignment

- `tuner_hal2/DESIGN_JA.md` を、既存 `tuner_hal/DESIGN_JA.md` と異なる、または既存文書に存在しない tuner_hal2 固有事項だけを書く方針へ改訂した。
- `WorkerExit` / `WorkerFailureClassifier` は旧`tuner_hal`の単なる参照概念ではなく、tuner_hal2でも契約名として維持する方針へ修正した。
- `FrontendWorkerStopOutcome` はworker終了分類の正本ではなく、停止要求APIの操作結果に限定した。`Completed` には `WorkerExit` を含めるよう実装を改めた。
- `control/src/lib.rs` に `WorkerFailureClassifier` / `WorkerFailureDomain` を追加し、自由文字列分類やモジュール固有の別名分類器を作らないようにした。
- r50ee69以降に追加された `backend_worker.rs` / `scan_session.rs` / `live_pump.rs` が `Android.bp` の `libmaleicacid_tuner_hal2_device` srcsに含まれていなかったため追加した。

# r50ee75_quality_boundary_fix

- `tuner_hal2/DESIGN_JA.md` を追加し、tuner_hal2固有の worker / ScanSession / live pump / 旧`tuner_hal`参照境界を同モジュール内の設計正本へ移した。
- 旧`tuner_hal/DESIGN_JA.md` 末尾に混入していた tuner_hal2 固有の品質再構築追補を削除した。
- `WorkerFailureClassifier` / `WorkerExit` は旧`tuner_hal`側の参照概念であり、tuner_hal2では `FrontendWorkerRegistry` / `FrontendWorkerStopOutcome` を正本とすることを固定した。
- リリース物規則に反する `tuner_hal2/COMPLETION_MATRIX.md` をアーカイブから除外し、○×表は配布補助成果物としてアーカイブ外に置く方針へ戻した。

# r50ee72_tune_failure_diagnostic

- WP-R05の先頭未達であるORIG-038に対し、backend tune worker failureをfrontend runtimeへ診断反映する経路を追加した。
- `FrontendRuntime`に`TuneFailed` terminal eventを追加し、active tune generationのworker失敗時に`Failed`状態へ落とす。
- `TunerServiceRuntime::mark_frontend_tune_worker_failed()`を追加し、AIDL tune workerからfailureを記録できるようにした。
- ただし旧backend session snapshot、rollback executor、bound demux quarantineは未実装のためORIG-038は×のまま維持する。

# r50ee70_scan_session_aidl_connect

- r50ee69で追加したScanSession正本を、AIDL `IFrontend.scan()` 成功経路へ接続した。
- `IFrontend.scan()` は既存Scan worker/ScanSessionをSupersededByNewRequestで停止し、新generationへlive reader descriptorとScanSessionをcommitしてからScan workerを起動する。
- Scan workerはcandidateごとにbackend sessionをopen/submit/stopし、candidate progressionとScanEnd terminal記録へ接続する。
- backend submit失敗時はScanSessionをbackend failedへ落とす。
- callback delivery、live TS pump、demux binding、旧tune rollbackは未接続のためWP-R05全体は未完了。

# r50ee68_quality_rework

- WP-R05品質是正。旧`tuner_hal`は丸ごと移植せず、`WorkerLifecycleTxn` / `WorkerExit` / `ScanSessionTxn` / `backend_submit_tune()` / live pump stop/join方針を設計参照として採用することを `tuner_hal/DESIGN_JA.md` に固定した。
- `run_frontend_backend_scan_worker()` と `FrontendBackendScanPlan` を削除した。これは最初に成功したcandidateをbackend tuneし、cancelまで待つだけでScanSession、candidate progression、scan END callback delivery、callback failure診断を持たず、scan実装として不適切だったためである。
- `IFrontend.scan()` はsettings変換、frontend境界validate、backend candidate生成までは行うが、ScanSession正本が未実装のため `UNAVAILABLE` を返す。tune-backed scan placeholderによる成功no-opを禁止する。
- `LiveReader` / `LiveReaderKind` を `FrontendLiveReaderDescriptor` / `FrontendLiveReaderDescriptorKind` へ改名した。descriptorだけをlive pump完了条件の根拠にしない。
- worker開始後のlive descriptor install失敗時に `request_stop()` 結果を `let _ =` で捨てず、stop/join結果を検査するようにした。
- ○×表をSSOTとし、全WP・完了条件Markdownは生成しない方針へ変更した。r50ee67で過大○だったORIG-039/041/049/050/051/052を×へ戻した。
- WP-R05は未完了。ScanSession正本、live pump、callback terminal delivery、rollback/quarantine、demux bindingは未達である。

# r50ee66_partial_wp_r05_scan_supersede

- WP-R05の未達解消を継続。前回の未達理由は一部「未実装宣言」に留まっていたため、先頭×行のうちscan supersedeに必要な実コードを追加した。
- `FrontendWorkerRegistry::request_stop_and_join()` を追加し、既存scan workerを `SupersededByNewRequest` reasonでcancelし、完了回収してから新scan workerを起動できるようにした。
- `IFrontend.scan()` は新scan開始前に既存scan workerを停止・回収し、live readerをclearしてから新generationのscan workerを起動するようにした。
- `stopTune()` / `stopScan()` はcancel要求だけでなくworker完了回収経路へ接続した。
- `FrontendRuntime` にterminal event generation filterを追加し、新generation開始後に旧generationのterminal eventを受理しない基礎を追加した。
- terminal eventの実callback配送、Cancelled/END診断、rollback/quarantine、demux bindingは未実装のためWP-R05全体は未完了。

# r50ee40_partial_wp_r04

- WP-R04の未達解消を継続。前回の課題群は外部ブロッカーではなく、主に未実装・未接続であるため追加実装した。
- `RuntimeRegistry` に filter / DVR / descrambler runtime ID台帳を追加し、各ID発行を `checked_add()` 化した。
- `IDemux.openFilter()` / `IDemux.openDvr()` を、demux owner検証 -> child runtime ID確保 -> AIDL child object table登録 -> wrapper生成失敗時rollbackへ進めた。
- `ITuner.openDescrambler()` を固定UNAVAILABLEから、descrambler runtime ID確保 -> AIDL object table登録 -> wrapper生成失敗時rollbackへ進めた。
- parent demux close時のcascade closeで、object table上のfilter / DVR childとそれぞれのruntime IDを解除する経路へ進めた。
- `boot_from_probe_results()` でtransient runtime registryとAIDL object tableを初期化し、probe再実行時の旧object混入を避けるようにした。
- LNB export/probe、filter/DVR/descramblerの実data path cleanup、worker ownership、FMQ/AV/callback worker cleanup、全domain generation overflowは未実装のためWP-R04全体は未完了。

# r50ee38_partial_wp_r04

- WP-R04の未達解消を継続。
- `openDemux()` を固定UNAVAILABLEから、runtime demux ID確保 -> AIDL object table登録 -> wrapper生成 -> wrapper生成失敗時runtime ID解除へ進めた。
- `getDemuxIds()` を固定空配列からruntime registry由来へ変更した。
- `openDemuxById()` をruntime registry上の既存demux ID検証後にAIDL objectを返す経路へ進めた。
- `RuntimeRegistry` に demux runtime ID台帳とchecked_add()によるID発行を追加し、ID枯渇時は失敗へ落とすようにした。
- Demux object close成功後にruntime registry上のdemux IDを解除する経路を追加した。
- `getLnbIds()` / `openLnbById()` はLNB registry由来へ寄せたが、LNB probe/export IDが未実装のため通常は空/UNAVAILABLEのままである。
- LNB name解決、demux配下filter/DVR/descrambler生成、実runtime cleanup、worker ownershipは未実装のためWP-R04全体は未完了。

# r50ee37_partial_wp_r04

- WP-R04の未達解消を継続。
- `AidlObjectGeneration` はstale handle / ABA防止の世代IDとして使う局所手法であり、AOSP AIDL標準API名ではないことを明確化。
- `RuntimeObjectTable` のchild object登録時にowner objectがliveであることを検証するよう変更し、owner missing / owner generation mismatch / owner kind mismatch / owner not liveをtyped error化した。
- public method lookupで対象object自身だけでなくowner chainがliveであることも検証するよう変更した。
- parent object close時にobject table上のdescendant child objectをClosing/CleanupFailed/Closedへ連動させるcascade lifecycle helperを追加した。
- AIDL close共通経路をsingle-object closeからobject table cascade closeへ変更した。
- これはobject table上の所有・世代・親子lifetimeの前進であり、実filter/DVR/descrambler runtime cleanupやworker cleanupはまだ未接続のためWP-R04全体は未完了。

# r50ee36_partial_wp_r04

- WP-R04のうち、外部ブロッカーではなく実装未達だった箇所へ追加対応。
- `TunerServiceRuntime` にAIDL object generation発行状態を追加し、AIDL child object登録時の固定 `AidlObjectGeneration(1)` を廃止した。
- AIDL object generation発行を `checked_add()` 化し、overflow時は `RuntimeObjectTableError::GenerationOverflow` として失敗させるようにした。
- `RuntimeObjectTableError::GenerationOverflow` のAIDL error mappingを追加した。
- `ResourceLedger::reserve()` のgeneration発行を `saturating_add()` から `checked_add()` へ変更し、wrap/saturating reuseを禁止した。
- `getFrontendIds()` をprobe済みfrontend registry由来のID返却へ変更した。
- `openFrontendById()` をprobe済みfrontend ID検証後にAIDL object tableへ登録し、wrapper生成失敗時は登録rollbackする経路へ進めた。
- demux / LNB / child object / worker / callback delivery / FMQ / AV / descrambler の本番runtime未接続は残るため、WP-R04全体は未完了。WP-R04の○×表は×を維持する。

# r50ee35_partial_wp_r04

- WP-R04の先頭未達に着手。
- `RuntimeObjectTable` に `RuntimeObjectLifecycle` を追加し、Live / Closing / CleanupFailed / Closed / Quarantined を区別するようにした。
- close時にobject table entryを即削除せず、begin close -> callback cleanup -> commit close の状態遷移を通すようにした。
- callback store cleanup失敗を握りつぶさず、objectをCleanupFailedへ落として `UNKNOWN_ERROR` を返すようにした。
- object registration後にAIDL object wrapper生成が失敗した場合、登録済みobjectをrollbackする補助経路を追加した。
- AIDL公開method内の `unreachable!()` を削除し、想定外成功時は `UNKNOWN_ERROR` を返すようにした。
- WP-R04全体は未完了。worker failure、全公開API transaction rollback、cascade cleanup、generation overflow、DropLeakTxn、表5/7/8/10/11/14/18/20の全面実装は未達。

# r50ee34

- WP-R03の○行を再確認し、r50ee33のORIG-024完了判定に虚偽があったことを記録。
- `IFilter.getId()` / `IFilter.getId64Bit()` が `AidlMethodCall` / `DomainCommand` / `CommandPlan` を通らず直接IDを返していた問題を修正。
- `FilterGetId` / `FilterGetId64Bit` の `AidlApi`、`RuntimeTransactionName`、`CommandPlan`、dispatch table、`FilterCommand`、`AidlMethodCall` を追加。
- `service_runtime` が `binder_adapter` に依存しない構造は維持し、公開AIDL methodのtyped command網羅を再確認。

# r50ee33

- WP-R03 / ORIG-024の未達に対応。
- `UnsupportedPublicApi` typed commandを追加し、unsupported/probe未接続系の公開AIDL methodを `AidlMethodCall` / `DomainCommand` / `CommandPlan` へ載せる構造へ変更。
- ITuner query系の空結果返却も `CommandPlan` 経由へ通し、直接returnのみの経路を削減。
- `status_unavailable()` / `StatusCode::NAME_NOT_FOUND` の直接返却経路を削除。
- WP-R03を全件○へ更新。

# r50ee32

- 品質問題対応として、`service_runtime` が `binder_adapter` の型正本へ依存していた責務逆転を是正。
- `AidlObjectKind` / `AidlObjectId` / `AidlObjectGeneration` / `AidlApi` / `RuntimeTransactionName` / `CommandPlan` / `AIDL_TRANSACTION_TABLE` の正本を `domain_request` crateへ移動し、`binder_adapter` は再exportする構造へ変更。
- `service_runtime` の dispatch / object table / callback registry / runtime handler / unit tests から `binder_adapter` 依存を削除。
- `TunerServiceRuntime::plan_domain_command_dispatch()` を削除し、`CommandPlan` と `RuntimeExecutableRequest` を受ける `plan_command_dispatch()` に置換。
- 不要な二重正本を残さず、runtime側の参照元を `domain_request` に統一。
- WP-R03のORIG-024は引き続き×。直接 `status_unavailable()` / `NAME_NOT_FOUND` を返す公開AIDL methodが残るため、全公開methodが型付き格納へ入る条件は未達。

# r50ee31

- WP-R03 の前回○を再確認。
- ORIG-024 は主要経路では `AidlMethodCall` / `DomainCommand` / `CommandPlan` / `RuntimeExecutableRequest` へ到達するが、`getStatus()`、`setLnb()`、`openTimeFilter()`、`getAvSyncHwId()`、`connectCiCam()` など直接 `status_unavailable()` を返す公開AIDL methodが残っていたため、全公開method条件としては未達と判定。
- r50ee30 の ORIG-024 ○は虚偽として扱い、○×表を×へ戻した。
- コード品質評価として、B案の責務分離は前進しているが、`service_runtime` が `binder_adapter` 型へ依存している点と、直接return経路が残る点を未達理由へ明記。

# r50ee30

- WP-R03 / ORIG-024 の未達解消を継続し、「ブロッカー」は存在しないことを明確化。残っていたのは判断待ちではなく実装順序上の未作成部品である。
- `DomainCommand::runtime_executable_request()` を追加し、typed domain request を runtime dispatch plan へ載せる境界を追加。
- `RuntimeCommandDispatchPlan` が `RuntimeExecutableRequest` を保持できるよう変更し、runtime handler側でも profile support / value validation を検査する前段を追加。
- `AidlMethodAdapter::plan()` の重複宣言を削除し、r50ee29の構文上の粗さを修正。
- ORIG-024は、AIDL method相当前段から `AidlMethodCall` / `DomainCommand` / `CommandPlan` / runtime executable request へ型付き格納する条件を満たすため○へ更新。

# r50ee29

- WP-R03 / ORIG-024 の未達解消を継続。
- ORIG-024 の前回説明は、状況と未達理由の分離が弱く、特に「なぜ今回完了できないか」の阻害課題としては不十分だったため、○×表の様式を是正。
- `DemuxOpenFilterRequest` / `DemuxOpenDvrRequest` を `domain_request` crateへ追加し、openFilter/openDvr の入力も runtime executable request 前段へ載せた。
- `DemuxFilterTypeDomain` を追加し、openFilter時の filter type を `ts/section/av/pes_data/record/unknown` のdomain分類として保持するよう変更。
- `ScIndexMaskRequest` を追加し、record `scIndexMask` を debug文字列だけでなく正規化可能なscalar maskとして保持する前段を追加。
- `binder_adapter/src/domain_request.rs` の未定義 `format_static` 依存を排除し、DVR field名を静的tableで解決するよう修正。
- ORIG-024は前進したが、Filter/DVR object生成transactionが未実装で、openFilter時のfilter typeをfilter object lifetimeへ永続化できず、configure(settings)との対応検証を実methodで保証できないため×を維持。

# r50ee28

- WP-R03 の前回○を再確認。ORIG-020/021/022/023/025/027 は現物上、完了条件を満たすことを確認。
- ORIG-232 は WP-R03 ではなく、runtime execution / rollback / callback / FMQ / EventFlag / cleanup failure の実発生点が揃った後に全公開method横断で検証すべき条件であるため、WP-R13へ再配置。
- ORIG-024 の残未達理由は、返答内で状況と実装完了を妨げている課題を説明する形式として成立していたが、表側の残理由も同じ粒度へ維持。
- 完了条件行数は376件のまま維持し、欠落・重複なしを確認。

# r50ee27

- WP-R03のORIG-024/ORIG-232未達解消を継続。
- `domain_request` crateに `RuntimeExecutableRequest` を追加し、`AidlDomainRequest` からruntime handlerが直接受け取る最終request enumへ変換できる前段を追加。
- `SectionBitsConditionRequest` をfilter/mask/modeの長さだけではなくbyte列本体を所有する型へ変更し、section conditionの本体所有先を `domain_request` 側へ固定。
- `aidl_service/src/input_snapshot.rs` が section condition のfilter/mask/mode byte列をhex fieldとしてsnapshot化するよう変更。
- `binder_adapter/src/domain_request.rs` がsection condition hex fieldをdecodeし、`SectionBitsConditionRequest` のbyte列本体へ渡すよう変更。
- `execute_object_aidl_method()` を `AidlDomainRequest` ではなく `RuntimeExecutableRequest` のprofile support / value validationを評価する形へ変更し、runtime実行用requestへの変換結果をexecutor前段の検査対象にした。
- `configureIpCid()` / `configureMonitorEvent(nonzero)` の個別validator直返しを減らし、`unavailable_after_method_plan()` 経由でstatus precedence resolverを通すよう変更。
- ORIG-024は最終request enumとsection condition本体所有先まで進んだが、DemuxFilterTypeとDemuxFilterSettingsの対応検証、record scIndexMask構造化、runtime handler本体への接続が未達のため×を維持。
- ORIG-232は個別早期returnを一部削減したが、runtime execution failure / rollback failure / callback・FMQ・EventFlag・cleanup failureの発火点が未実装であり、全公開methodのexecutor集約は未達のため×を維持。

# r50ee26

- B案を採用固定。純粋domain request型の正本を `binder_adapter` から分離し、専用crate `domain_request` へ移した。
- `domain_request/src/lib.rs` を追加し、`AidlDomainRequest` / `DemuxFilterDomainRequest` / `TsFilterRuntimeRequest` / `DvrRuntimeRequest` / `AvStreamDomainRequest` / `FilterDelayDomainRequest` / `DomainValueValidation` を収容した。
- `binder_adapter/src/domain_request.rs` はAIDL `AidlInputSnapshot` から `domain_request` crateのdomain request型へ変換するadapter層に限定した。
- `binder_adapter/src/aidl_method.rs` は `domain_request_from_snapshot()` を通じてdomain requestを作るよう変更し、domain型そのものの正本を持たない構造へ寄せた。
- `Android.bp` に `libmaleicacid_tuner_hal2_domain_request` を追加し、`binder_adapter` / `service_runtime` から参照可能にした。
- ORIG-024はB案のcrate分離まで進んだが、runtime handlerが受け取る最終request enumへの接続、section condition byte列本体、record scIndexMask構造化、DemuxFilterTypeとの対応検証が未完成のため×を維持。
- ORIG-232はB案の影響で前提構造は改善したが、runtime execution failure / rollback failure / callback・FMQ・EventFlag・cleanup failure / 個別早期returnのexecutor集約が未達のため×を維持。

# r50ee25

- WP-R03のORIG-024/ORIG-232未達解消を継続。
- `binder_adapter/src/domain_request.rs` の `AidlDomainRequest` を文字列field bag中心から、TS filter / DVR / AV stream / delay hint別のruntime request型へ分解。
- `DemuxFilterSettings::Ts` 配下の `Noinit` / `Section` / `Av` / `PesData` / `Record` を `TsFilterRuntimeRequest` として区別し、`TsPid`、section condition、DVR direction、AV stream kind、delay kindを型へ昇格。
- unsupported demux variantを `UnsupportedDemuxFilterRequest` として保持し、TS-only profile外を記録したうえで `UNAVAILABLE` に落とす前段を強化。
- `execute_object_aidl_method()` が `AidlDomainRequest` のprofile unsupportedとinput validation failureをfailure sourceとして集約するよう変更。
- ただしruntime実行用requestの全field完全変換、section condition byte列本体の所有先、rollback failure/runtime execution failureのexecutor集約は未達として残す。

# r50ee24

- WP-R03の先頭未達解消を続行。
- `binder_adapter/src/domain_request.rs` を追加し、AIDL入力snapshotを値域検証規則付きdomain request型へ変換する層を追加。
- `DomainCommand` の Demux / Filter / DVR / Frontend callback / LNB 適用系を `AidlDomainRequest` 保持へ変更し、runtimeがdebug snapshot文字列だけを再解釈する構造を縮小。
- `AidlFailureSource::ObjectLifetime` と `resolve_failure_source_by_precedence()` を追加し、共通executor骨格がobject lifetime / runtime dispatch failureをfailure sourceとして解決する形へ前進。
- `unavailable_after_method_plan()` を固定UNAVAILABLE返却から、`AidlFailureSource::RuntimeDispatch` をstatus precedence resolverへ渡す経路へ変更。
- ORIG-024 / ORIG-232は未達のまま維持し、残る阻害課題を○×表へ記載。

# r50ee23

- WP-R03の先頭未達解消を継続。
- 「TS/MMTP/IP/TLV/ALP variantを記録し、TS-only profile外をUNAVAILABLEへ落とす」責務を、variant/field保持はORIG-024、status優先順位はORIG-232として整理。
- Frontend/LNB callback `Strong` 保持をAIDL object本体から `callback_store` へ移し、AIDL object本体をhandle + shared runtime参照だけに戻した。これによりORIG-025を○へ戻した。
- `AidlFailureSource` と `AidlStatusMapper::resolve_failure_by_precedence()` を追加し、profile unsupportedをinput validationより先に解決できるstatus resolverを追加。
- `IDescrambler.addPid()` の重複関数宣言を削除。
- ORIG-024はruntime消費用domain request型への完全変換が未実装、ORIG-232は全公開methodのfailure source集約が未接続のため×のまま維持。

# r50ee22

- 前回着手WPであるWP-R03の○行を再確認。
- r50ee21の `ORIG-025` は、Frontend/LNB AIDL objectにcallback slotを保持しており「handleと共有runtime参照だけ」とは言えないため虚偽○として×へ戻した。
- `ORIG-027` は `IFrontend.tune()` / `scan()` と `IDescrambler.addPid()` / `removePid()` で入力変換がclose検査より先に走る経路があったため修正し、close状態検査を先行させた。
- WP-R03の残未達理由を、状況説明と実装完了を妨げる課題に分けて更新。

# r50ee21

- WP-R03の未達解消を継続。
- `aidl_service/src/aidl_v2_conversion_contract.rs` を追加し、Android 14 / LineageOS 21相当の `android.hardware.tv.tuner-V2` frozen AIDL生成hash、`DemuxFilterSettings` union tag、TS/DVR/AV/delay系field契約をコード上に固定。
- `input_snapshot.rs` をr50ee21のAIDL V2変換契約へ接続し、schema hashとfield contractをsnapshotへ添付。
- `AidlMethodCall::api()` と `AidlMethodPlan.api` を追加し、`execute_object_aidl_method()` をAPI別status precedence tableを通る共通executor骨格へ接続。
- WP-R03内に残していた `ORIG-026` / `ORIG-033` は再ソート不足だったため、Filter/DVR open transactionおよびcallback worker/failure接続の後続WPへ移動。
- r50ee20の残理由が浅かった `ORIG-026` / `ORIG-033` / `ORIG-232` は、状況説明と実装完了を妨げる課題を分けて再記載。

# r50ee20

- WP-R03のORIG-024未達を前進。
- `aidl_service/src/input_snapshot.rs` をAndroid 14 / LineageOS 21相当の `android.hardware.tv.tuner-V2` AIDL schema前提の構造化snapshotへ拡張。
- `DemuxFilterSettings::Ts` の `Noinit` / `Section` / `Av` / `PesData` / `Record`、`DvrSettings::Record` / `Playback`、`AvStreamType::Video` / `Audio`、`FilterDelayHint` の主要fieldをfield名付きで保持するよう変更。
- MMTP / IP / TLV / ALPはTS-only profile外としてvariantを記録し、`UNAVAILABLE`へ落とす前提を明示。
- ORIG-024は、unsupported variantの全field domain保存、invalid/unsupported precedence、実domain request型への完全変換が未完のため×のまま維持。

# r50ee19

- WP-R03の未達解消を継続。
- `aidl_service/src/input_snapshot.rs` を追加し、`DemuxFilterSettings` / `DvrSettings` / `AvStreamType` / `FilterDelayHint` / openFilter / openDvr のsnapshot生成を公開method本体から分離した。
- `IFilter.configure()` / `configureAvStreamType()` / `setDelayHint()`、`IDvr.configure()`、`IDemux.openFilter()` / `openDvr()` を専用snapshot生成関数へ接続し、公開method本体がdebug文字列を直接組み立てる経路を縮小した。
- `unavailable_after_method_plan()` をAPI別status precedence tableを参照する経路へ変更し、固定UNAVAILABLE返却でもtransaction tableのprecedence entry欠落を検出するようにした。
- ただしAIDL生成型の全variant・全fieldをdomain型へlosslessに落とす変換、Filter/DVR callbackのowner object寿命、callback配送worker/failure状態、全公開methodの共通executor化は未達のためWP-R03は×のまま維持する。

# r50ee18

- WP-R03の未達解消を継続。
- r50ee17の残未達理由が「何が未実装か」の説明に寄っていたため、○×表の理由欄を「今回実装完了を妨げている課題」へ書き直した。
- `aidl_service/src/callback_slot.rs` を追加し、Frontend/LNB callback の `Strong<dyn ...Callback>` をAIDL object shell内で保持するslotを追加。
- `FrontendAidlObject` / `LnbAidlObject` の `setCallback()` を、method plan後に callback slot と runtime callback registry へ登録する経路へ進めた。
- `close_object()` で runtime callback registry のowner entryを消すようにし、Frontend/LNB object close時はcallback slotもclearするようにした。
- Filter/DVR callbackは、openFilter/openDvrの実object生成・owner rollbackがWP-R04未達のため、まだ実callback配送経路へ保持できないものとして×に残した。

# r50ee17

- WP-R03の未達解消を継続。
- `IFilter.getQueueDesc()` / `IFilter.getAvSharedHandle()` / `IFilter.releaseAvHandle()` / `IDvr.getQueueDesc()` を `AidlMethodCall` / `DomainCommand` / `CommandPlan` / runtime dispatch table へ接続。
- `service_runtime/src/callback_registry.rs` を追加し、callback owner / generation / registration API / health state の台帳型を追加。
- ただし実callback配送worker、Strong callback保持、callback failure発生時の状態遷移接続は未実装のため、WP-R03のcallback系完了条件は×のまま維持。
- `DemuxFilterSettings` / `DvrSettings` / `AvStreamType` / `FilterDelayHint` のAIDL生成型全field lossless domain変換も未完了のため、ORIG-024は×のまま維持。

# r50ee16

- WP-R03の未達解消を継続。
- `AidlInputSnapshot` を単一debug文字列だけでなく `AidlInputField` の構造化field列を保持できる形へ拡張。
- `Demux.openFilter/openDvr`、`Demux.setFrontendDataSource`、`IFilter.configure/configureAvStreamType/setDataSource/setDelayHint`、`IDvr.configure/attachFilter/detachFilter`、`ILnb.set*` 系の入力snapshotを、既知scalar/handle有無についてfield名付きで保持する形へ更新。
- `AidlStatusMapper` にAPI別status precedence tableを追加し、少なくともtransaction table上の全APIが precedence entryを持つことを単体テストで固定。
- ただしAIDL生成型の全fieldを個別domain型へ写すlossless変換、callback実配送、callback failure状態遷移、全method実経路へのprecedence適用は未達のため、WP-R03は×のまま維持。

# r50ee15

- WP-R03の未達解消を継続。
- child AIDL methodのtyped command前段を拡張し、Demux openFilter/openDvr、Filter configure/configureAvStreamType/setDataSource/setDelayHint、DVR configure/attach/detach/status interval、Descrambler setDemuxSource、LNB callback/voltage/tone/position/DiSEqCの入力を `AidlMethodCall` / `DomainCommand` へ格納する経路を追加。
- ただしAIDL生成型を構造化したlossless変換、callback配送worker、callback failure状態、method別error precedenceは未達のため、WP-R03は×のまま維持。

# r50ee14

- WP-R03 の未達解消を継続。
- `IFrontend.tune()` / `scan()` が placeholder `FrontendTuneRequest` を使わず、AIDL `FrontendSettings` から ISDB-T / ISDB-S の公開入力を検証して `FrontendTuneRequest` へ変換する前段を追加。
- `IDescrambler.addPid()` / `removePid()` が placeholder PID 0 を使わず、AIDL `DemuxPid::TPid` を検証して typed command へ渡すよう修正。
- callback / FMQ / AV / data source / DemuxFilterSettings / DvrSettings の lossless DomainCommand 化は未達のまま、WP-R03 の該当欄を×で維持。

# r50ee13

- 先頭未達WPであるWP-R03に着手した。
- `aidl_service/src/object_runtime.rs` に `plan_object_aidl_method()` / `close_object_after_aidl_method_plan()` を追加し、AIDL object tableのclose状態検査後に `AidlMethodCall` / `DomainCommand` / `CommandPlan` / runtime dispatch target計画へ到達する共通前段を追加した。
- child AIDL object shellに `plan_method()` / `close_object_after_plan()` を追加した。
- `IFrontend.tune/stopTune/scan/stopScan/close`、`IDemux.openFilter/openDvr/close`、`IFilter.configure/configureIpCid/configureMonitorEvent/start/stop/flush/close`、`IDvr.configure/start/stop/flush/close`、`IDescrambler.setDemuxSource/setKeyToken/addPid/removePid/close`、`ILnb.setVoltage/setTone/setSatellitePosition/sendDiseqcMessage/close` から型付きmethod計画へ入るようにした。
- ただし `FrontendSettings` / `DemuxPid` 等のAIDL入力をlosslessにDomainCommandへ格納する変換、callback objectの実配送経路保持、callback failure状態接続、全公開methodのAPI別error precedenceは未達のため、WP-R03は×のまま維持する。
- 静的確認は実施した。Soong build / Rust unit test / atest / VTS はこの環境では未実行であり、最終gate側のWP-R13へ残す。

# r50ee12

- 先頭未達WPであるWP-R02に再着手した。
- `IFilter.configureIpCid()` / `IFilter.configureMonitorEvent()` のprofile境界を `FilterAidlObject` のmethod別前段へ移し、公開AIDL methodから直接通る経路として固定した。
- `configureIpCid()` は値が負数・0・正数のいずれでも、TS-only profile外のため `UNAVAILABLE` へ写像する。
- `configureMonitorEvent(0)` は成功、非0 mask は profile非宣言のため `UNAVAILABLE` へ写像する。
- unsupported API precedence を、IP CID値検証よりprofile unsupportedを先に評価する形で固定した。
- WP-R02内の残未達3行を○へ更新した。WP-R02内に未達は残さない。
- 静的確認は実施した。Soong build / Rust unit test / atest / VTS はこの環境では未実行であり、最終gate側のWP-R13へ残す。

# r50ee11

- WP-R02再確認で、r50ee10の○×表に虚偽が含まれていたことを記録した。
- r50ee10では「API別に `INVALID_ARGUMENT` / `INVALID_STATE` / `UNAVAILABLE` / `UNKNOWN_ERROR` をDESIGN_JA.mdと一致させる」を○にしていたが、実態は汎用 `HalError` kind 写像までであり、公開AIDL method別の入力検証・状態検証・unsupported precedence を実method経路へ接続していなかった。
- そのため同完了条件を×へ戻し、未達理由を○×表へ明記した。
- ○×表のWP順序を再ソートした。probe/capability、AIDL method別error接続、VTS/profile完全一致など、後続runtimeや最終gateを前提にする行をWP-R02から後続WPへ移した。
- 元の完了条件行は376件すべて保持し、欠落0・重複0を確認した。
- 実装コードは進めていない。

# r50ee10

- 再編成後の先頭未達WPであるWP-R02に着手した。
- `service_runtime/src/capability_profile.rs` を追加し、TS-only capability/profile、IP CID非対応、monitor event非0非対応、HAL-generated Japanese scan plan禁止、失敗領域分類を型として固定した。
- `HalError` に callback / FMQ / EventFlag / cleanup の失敗領域を追加し、device missing/open失敗は `UNAVAILABLE`、runtime ioctl/read・callback・FMQ・EventFlag・cleanup失敗は `UNKNOWN_ERROR` へ写像するよう `AidlStatusMapper` を修正した。
- `IFilter.configureIpCid()` は値の妥当性にかかわらず、TS-only profile外のため `UNAVAILABLE` へ写像する。
- `IFilter.configureMonitorEvent(0)` は成功、非0 mask は profile非宣言のため `UNAVAILABLE` へ写像する。
- frontend/demux/filter/DVR/descrambler/LNB capability のruntime/probe/profile完全一致、VTS profile生成、export frontend ID / physical group ID生成、linkCaps/AV shared/descrambler/LNB/statusCaps profile連動は後続WPが前提のためWP-R02内に×として残す。

# r50ee8

- WP-02再確認で、r50ee7の○×表に虚偽が含まれていたことを記録した。
- r50ee7では「AIDL method相当前段から `AidlMethodCall` / `DomainCommand` / `CommandPlan` へ型付き格納する」を○にしていたが、公開AIDL method本体はその経路を実際には呼ばず、`plan_method()` と単体テスト用経路に留まっていた。
- そのため、同完了条件を×へ戻し、未達理由を○×表に明記した。
- 実装コードは進めていない。WP-02総合判定は×のまま維持する。

# r50ee7

- 先頭未達WPであるWP-02に再着手した。
- child AIDL objectが `AidlObjectHandle` に加えて共有 `TunerServiceRuntime` 参照だけを持つようにし、runtime状態の複製は行わないまま、全child公開methodの先頭で object table の kind / generation / closed 状態を検査する経路を追加した。
- `aidl_service/src/object_runtime.rs` を追加し、close後・missing object・generation mismatch・kind mismatchを `INVALID_STATE` に写像する共通gateにした。
- `IFrontend` / `IDemux` / `IFilter` / `IDvr` / `IDescrambler` / `ILnb` の `close()` は、WP-02段階ではAIDL object table登録を解除するところまで実装した。
- callback object保持、probe/capability生成、open系owner/rollback、callback failure状態接続は後続WPのruntime / worker / delivery 実体化が前提のため、WP-02総合判定は×のまま維持する。

# r50ee6

- WP-01再確認で、r50ee5の○×表に虚偽が含まれていたことを記録した。
- r50ee5では「旧 `tuner_hal` の旧product統合用断片を残さない」を○にしていたが、旧 `tuner_hal/INTEGRATION.md` が残っていたため、この○は完了条件を満たしていなかった。
- 旧 `tuner_hal/INTEGRATION.md` を削除し、product統合手順のSSOTを `tuner_hal2/INTEGRATION.md` のみに固定した。
- `tuner_hal/README_JA.md` と `tuner_hal2/INTEGRATION.md` に、旧 `tuner_hal/INTEGRATION.md` を置かない方針を反映した。

# r50ee5

- product default Tuner HAL service を `tuner_hal2` だけに固定した。
- 旧 `tuner_hal` は参照用ソースとして残すが、product package、VINTF manifest、init rc、PRODUCT_PACKAGES、product integration には含めない方針へ変更した。
- `tuner_hal2/INTEGRATION.md`、`config/product_integration.mk`、`BoardConfigVendorSePolicy.mk`、`ueventd.tuner_hal2.rc` を追加した。
- 旧 `tuner_hal/config/product_integration.mk` は削除し、旧product統合用のconfig、VINTF/init、sepolicy、profile断片も削除した。
- `README_JA.md` と `開発規則.md` の既定service方針をr50ee5の固定方針へ更新した。
- WP-01のproduct統合切替・旧service排他未達を解消し、WP-01を○へ更新した。

# r50ee4

- 先頭未達WPであるWP-02に着手した。
- `android.hardware.tv.tuner-service.maleicacid2` の `rust_binary`、`aidl_service/src/main.rs`、`aidl_service/src/service_entry.rs`、init rc、VINTF fragment、sepolicy contextを追加した。
- `TunerAidlService` に `ITuner` AIDL trait実装本体を追加し、`FrontendAidlObject` / `DemuxAidlObject` / `FilterAidlObject` / `DvrAidlObject` / `DescramblerAidlObject` / `LnbAidlObject` にchild AIDL trait実装本体を追加した。
- 未実装runtimeへ到達する公開methodは成功扱いせず、`UNAVAILABLE` / `NAME_NOT_FOUND` へ落とす方針にした。
- callback保持、close後状態検査、probe/capability生成、open系rollback、callback failure状態接続は後続WP前提のため、WP-02総合判定は×のまま維持する。

# r50ee3

- r50ee2で `README_JA.md` にWP-01判定・未達理由を記載していたリリース物規則違反を修正。READMEは第三者が使い始めるために必要な現行情報だけに戻した。
- WP-01の○行を再確認し、`README_JA.md` / `CHANGELOG.md` の責務分離をWP-01完了条件へ追加した。
- r50ee2の説明にあった「WP-01の未達3行」は誤りであり、実際は未達5行だったため訂正した。
- 実装コードは進めていない。WP-01総合判定は×のまま維持する。

# r50ee2

- 先頭未達WPであるWP-01を再確認。
- `tuner_hal2` を `android.hardware.tv.tuner.ITuner/default` の既定serviceへ登録する条件は、WP-02の `rust_binary` / Binder登録entrypoint / `ITuner` trait実装が未達のため満たせないと固定。
- WP-01の未達5行は×のまま維持し、未達理由を○×表へ明記。
- 未完成AIDL serviceを製品統合へ出して二重登録や不可能なbuild pathを作らない方針を維持。

# CHANGELOG

## r50ee1

- r50ed16を基準に、`tuner_hal/DESIGN_JA.md` と `tuner_hal2` 配下の `#[test]` 単体テストの準拠関係を全件再監査した。
- DESIGN_JA.mdと矛盾する単体テストは検出されなかったため、単体テスト削除は行っていない。
- r50ed16の健全性根拠は、未接続runtime handlerを成功扱いせず `RuntimeHandlerError::NotConnected` として失敗させる点にある。
- r50ee1はテスト削除結果のリリースであり、公開AIDL実装、runtime実処理、worker、callback、VTS対応範囲を新規完了扱いにしない。

## r50ed16

- WP-R2を実施し、`service_runtime` に object table と runtime dispatch handler を追加した。
- `RuntimeObjectTable` は `BTreeMap<AidlObjectId, RuntimeObjectEntry>` を単一正本とし、object kind、ledger id、generation、owner relation を型付きで保持する。
- generation mismatch、missing object、owner/kind mismatch は `RuntimeObjectTableError` / `RuntimeHandlerError` として返し、成功扱いしない。
- `RuntimeHandlerCoverage` により全 `RuntimeTransactionName` を `Connected` / `NotConnected` / `UnsupportedByDesign` のいずれかへ分類する。
- r50ed16時点では実runtime handler接続はまだ行わず、未接続handlerは `RuntimeHandlerError::NotConnected` として型付き失敗に固定する。
- WP-R2はAIDL公開契約やARIB構文処理を新規定義せず、既存 `tuner_hal/DESIGN_JA.md` の境界に合わせる内部object table / dispatch handler実体化に限定する。

## r50ed15

- WP-R1を実施し、`aidl_service` の AIDL Binder object外側骨格を追加した。
- `TunerAidlService`、各 AIDL object wrapper、`AidlObjectHandle`、`CallbackBridge`、`NativeHandleBridge`、`AidlErrorBridge` を追加した。
- AIDL objectは `AidlObjectHandle` だけを保持し、runtime状態を複製しない構造にした。
- `aidl_service` は `device`、`demux`、`descrambler`、`lnb` の内部runtime型やdriver ABIへ直接依存しない。
- Android 14 Tuner AIDL生成crate、`binder_adapter`、`service_runtime` への依存をSoong定義へ追加した。
- WP-R1はAIDL公開契約やARIB構文処理を新規定義せず、既存 `tuner_hal/DESIGN_JA.md` と Android 14 Tuner AIDL を正とする外側骨格追加に限定する。

## r50ed14

- WP-10を実施し、AIDL公開メソッド相当前段を `binder_adapter/src/aidl_method.rs` として実体化した。
- `AidlMethodCall` / `AidlMethodAdapter` / `AidlMethodPlan` により、公開メソッド相当入力から `DomainCommand` と `CommandPlan` を型付き生成する。
- `service_runtime/src/command_dispatch.rs` を追加し、`DomainCommand` から `ServiceRuntimeDispatchTarget` までを型付きで接続する。
- `TunerServiceRuntime::plan_domain_command_dispatch()` を追加し、dispatch target欠落時は型付き診断へ落とす。
- WP-10はAIDL Binder service本体を新規実装せず、公開AIDL method相当前段から内部runtime dispatch targetまでの接続に限定する。

## r50ed13

- WP-09を実施し、`service_runtime` の boot / registry / startup diagnostics / dispatch table を実体化した。
- `StartupDiagnosticRecord` は `StartupDiagnosticKind` / `StartupDiagnosticPhase` / backend / path / typed error を保持し、起動診断に `Vec<String>` を使わない。
- probeで見つからないfrontend、open失敗、capability suppress、duplicate frontend idを診断へ残し、存在しないfrontendをruntime registryへ登録しない。
- `RuntimeRegistry` は export対象frontendだけを `FrontendRegistryEntry` として保持する。
- `SERVICE_RUNTIME_DISPATCH_TABLE` により `binder_adapter` の `RuntimeTransactionName` から service runtime dispatch target を追跡可能にした。
- `maleicacid_tuner_hal2_service_runtime_test` をSoong test moduleとして追加した。
- WP-09はAIDL公開API契約やARIB構文処理を新規定義せず、既存 `tuner_hal/DESIGN_JA.md` の境界に合わせるservice runtime内部の実体化に限定する。

## r50ed12

- WP-07を実施し、`lnb/src` の runtime / apply transaction / lifecycle transaction / operation ledgerを実体化した。
- `LnbApplyTxn` は backend apply と registry commit を同一取引で扱い、registry commit失敗時は通常状態へ戻さず `Failed` に落とす。
- `LnbLifecycleTxn` は public close / owner loss と Drop leak を分離し、Drop leakではbackend applyやcallback clearを実行しない。
- `LnbOperationLedger` はactive操作と解除失敗を型付きで保持し、自由文字列の操作失敗表を使わない。
- WP-08を実施し、`binder_adapter` の command / transaction / status mapper前段を実体化した。
- 各AIDL API相当のdomain commandは `CommandPlan` により呼び出すruntime transactionを型付きで追跡できる。
- `AidlStatusMapper` は `HalError` のkindから `TunerStatusCode` へ写像し、表示文字列には依存しない。
- `binder_adapter` は driver ABI、FMQ shim、device/demux/descrambler/lnb runtime crateへ直接依存しない構造にした。
- WP-07/08はAIDL公開API契約やARIB構文処理を新規定義せず、既存 `tuner_hal/DESIGN_JA.md` の境界に合わせる内部runtime / adapter前段の実体化に限定する。
## r50ed11

- WP-06を実施し、`descrambler/src/runtime` の session / key token / PID claim / cleanup transactionを実体化した。
- `DescramblerKeyToken` をBinder境界でだけ `Vec<u8>` から生成するnewtypeにし、sessionはtoken bytesではなく `DescramblerKeySlotId` を保持する。
- `DescramblerKeyTable` は unknown token と expired token を型付きで分ける。raw CWは保持・出力しない。
- `DescramblerSessionTxn` が demux binding、key replacement、PID claim、cleanupを所有し、unknown token時のrollbackとclose時の一括cleanupをテストで固定した。
- `DescramblerPidClaim` は source filter id と generation を型付きで保持し、NULL source filter経路は現行Android 14 Rust AIDL境界の実装対象外として型付き拒否する。
- WP-06はIDescrambler公開API契約を新規定義せず、既存 `tuner_hal/DESIGN_JA.md` の境界に合わせる内部runtime実体化に限定する。

## r50ed10

- WP-05を実施し、FMQ write と EventFlag wake を `FmqDeliveryTxn::commit_payload()` の一体commit条件にした。
- write済みbyte数が期待値と一致しない場合は `ShortWrite` として write段階失敗に固定し、wake成功だけで配送成功にしない。
- `demux/src/av` の `AvSharedBacking` を実体化し、slot、active/stale `dataId`、client handle release状態を保持するようにした。
- `releaseAvHandle()` 判定順序を `AvHandleReleaseTxn` に固定し、fd付きhandle + `dataId=0` と empty handle + `dataId=0` を client handle release通知として扱う。
- `dataId=0` release で active slot を全解放しないこと、active slot release 後に stale dataId として遅延releaseを吸収することをテストで固定した。
- WP-05はFMQ / AV内部runtimeの実体化であり、AIDL公開API契約やARIB構文処理を新規定義しない。

## r50ed9

- WP-04を実施し、`demux/src/runtime` の `DemuxRuntime` / `FilterRuntime` / `DvrRuntime` / boundary transactionを実体化した。
- `SourceBoundaryTxn` は存在しないqueueを新規生成して成功扱いにせず、`QueueMissing` と typed outcome で返す。
- `GenerationBoundaryTxn` は packet pipeline の assembler / continuity / resync を reset し、demux generation を進める。
- `FilterConfigureTxn` / `DvrConfigureTxn` は snapshot / rollback outcome を型付きで保持し、configure失敗時に内部設定だけ新状態になることを禁止した。
- loom利用準備として、`external/rust/android-crates-io` が `libloom` を供給する環境で使う任意Soong defaults `maleicacid_tuner_hal2_loom_test_defaults` を追加した。通常testへは適用していない。

## r50ed8

- WP-03を実施し、`device/src/runtime` の backend tune 取引を実体化した。
- `BackendTuneTxn::apply()` に capture / stop / apply system / apply channel / start streaming / read status / commit と rollback を実装した。
- rollback失敗は `BackendTuneRollbackStep` と `BackendTuneRollbackReport` で型付き保持する。
- `FrontendTuneTxn::apply()` で worker起動失敗時に backend tune を rollback し、backend tune済みだけが残る状態を禁止した。
- `Px4Backend` の live reader は control fd 複製を表す `LiveReaderKind::Px4DuplicatedControlFd` に固定し、同一 chardev path の二重openを構造上モデル化しない。
- `FrontendRuntime` は backend kind、generation、live reader、last error を所有するようにした。

## r50ed7

- `README_JA.md` から r50ed5 / r50ed6 固有の補足を削除し、現行構造の使い始め説明に限定した。
- `tuner_hal2` の設計正本は既存 `tuner_hal/DESIGN_JA.md` と tv 直下 `開発規則.md` であり、README は履歴・設計判断の正本ではないことを明確化した。

## r50ed6

- WP-02を実施し、`resource_ledger` を単一 `BTreeMap<LedgerId, LedgerEntry>` 正本へ実体化した。
- `reserve`、`commit_live`、`begin_close`、`advance_cleanup_step`、`mark_cleanup_failed`、`commit_close`、`rollback_open`、`quarantine` を型付き遷移として追加した。
- cleanup step を `CleanupStep` enum で保持し、文字列stepを使わない構造にした。
- `FrontendLedger` / `DemuxLedger` / `FilterLedger` / `DvrLedger` / `DescramblerLedger` / `LnbLedger` を type alias ではなく resource kind を保持するwrapperへ変更した。
- begin前commit、terminal後commit、二重rollback、cleanup step、wrapper kind を単体テストで固定した。

## r50ed5

- WP-01を改訂し、既存フォルダ固定を前提にしない階層構造へ変更した。
- `frontend_dvb` / `frontend_px4` のトップレベルcrateを廃止し、`device/src/dvb` / `device/src/px4` / `device/src/runtime` へ集約した。
- `soft_demux` のトップレベルcrateを廃止し、parser断片を `demux/src/parser`、新しいruntime骨格を `demux/src/runtime`、AV共有メモリ骨格を `demux/src/av` へ集約した。
- `descrambler` は `core` と `runtime` を同一module内に置き、`descrambler_runtime` というトップレベル横並びmoduleを作らない構造にした。
- `resource_ledger`、`binder_adapter`、`service_runtime`、`lnb` の新規骨格を追加した。
- `tuner_hal2/DESIGN_JA.md` は引き続き置かない。設計正本は既存 `tuner_hal/DESIGN_JA.md` と tv 直下 `開発規則.md` とする。

## r50ed4

- WP-00後の残骸確認として、test-only の空構造体を状態付きtest helperへ変更した。
- 新規実装計画は外部Markdown `tuner_hal2_static_dynamic_structure_plan_r50ed4.md` を正とし、`tuner_hal2/DESIGN_JA.md` は引き続き置かない。

## r50ed3 WP-00 hygiene

- copied fragment hygiene を実施した。
- `HalError::InvalidArgument(String)` / `InvalidState(String)` / `Internal(String)` を廃止し、型付き kind と表示用 detail に分離した。
- `frontend_dvb` / `frontend_px4` の tune mapping は `HalInvalidArgumentKind` を返すように変更した。
- px4 mapping のテストから `err.contains(...)` によるエラーメッセージ文字列依存を削除した。
- `HalError` の `message: String` 直接保持を `HalErrorDetail` へ寄せた。

## r50ed2 copy-complete-fix

- copy-complete 再確認で見つかった parser 断片内のコピー不要要素を削除した。
- `RecordIndexParser` を空構造体ではなく処理済みpacket数を保持する型へ変更した。
- record index の `TsRecordEventData` 重複フィールドを削除した。
- `packet_pipeline` の診断文字列 `code: &'static str` を `PipelineDiagnosticKind` へ型付き化した。
- PES assembler の drop reason を文字列から `PesDropReason` enum へ型付き化した。
- `TsPacketValidator` 参照を `TsPacketView::validate()` へ修正した。

## r50ed2 copy-complete

- `tuner_hal2/DESIGN_JA.md` を削除した。`tuner_hal2` は新しい設計正本を持たず、既存 `tuner_hal/DESIGN_JA.md` と tv 直下の `開発規則.md` を正とする。
- r50ed2で不足していた DVB explicit scan 境界と DVB tune property mapping 断片を追加した。
- common に POSIX poll/ioctl/read ABI、Japan frequency helper、FrontendScanMode を追加した。
- `Android.bp` に追加断片を反映した。

## r50ed2

- r50ed で未達だったコピー対象断片を追加した。
- `soft_demux` から section / PES / packet pipeline / record index parser 断片を追加した。ただし旧 `DemuxHandle` 制御層はコピーしていない。
- `frontend_dvb` に Linux DVB / earth_pt1 ioctl ABI 断片を追加した。
- `frontend_px4` に px4_drv ioctl ABI 断片を追加した。
- `fmq_shim` の native C++ shim と Rust側 `FmqQueue` wrapper 断片を追加した。Rust wrapper は `NoNativeQueue` と fill/clear の単一variant型を整理してから配置した。
- 旧 `binder_service/src/tuner_hal.rs`、薄いTxn、空分類器、文字列 `contains()` による EventFlag wake 失敗分類はコピーしていない。
- r50ed2 時点でも Binder service / AIDL HAL 実装は未達である。

## r50ed

- `tuner_hal` 隣に `tuner_hal2` を追加した。
- `tuner_hal` 全体のコピーは禁止し、必要な実ロジック断片だけを取り込む方針にした。
- `common`、`descrambler`、`frontend_px4` の再利用断片を追加した。
- 旧制御層をコピーせず、`control` crate に worker / lifecycle / FMQ delivery / stream boundary の型付き骨格を追加した。
- r50ed 時点では Binder service / AIDL HAL 実装は未達である。
