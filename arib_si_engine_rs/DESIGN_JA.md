# arib_si_engine_rs 設計判断

### 解析coreとTIS向け保存policyの境界

本crateの`src/core/eit.rs`はEITのraw識別子・時刻状態・記述子・構文診断を解析し、`src/core/eit_instances.rs`が同一collectionの表ごとの受信事実を保持する。共通`SectionTracker`を用い、TIS固有の公開scope、永続キーの採用可否、旧Program保護、更新・削除区間は算出しない。`ServiceDiscoveryEngine` / `ServiceDiscoveryCollector`へEPG保存stateや公開gateを置かない。JNIは同じ放送事実を、Rust所有のtyped snapshot DTOからcodegen生成Kotlin DTOおよびnested DTOへ直接構築して渡す。完全snapshotは`BulkSnapshotDto`、反復参照する有限collection factは`SiCollectionSnapshotDto`とし、両者で共有する意味factは同じRust projection helperから生成する。Kotlinの`GeneratedSiSnapshotMapper`はこれらをTIS側domain snapshotへ機械的に投影する。Rust側のSI意味型・snapshot型をfield集合、意味、値域、nullable条件、enum、cross-field不変条件のSSOTとし、codegen生成Kotlin DTOと`GeneratedSiSnapshotMapper`は同一build内の機械的bindingに限定する。Kotlin側で同じ意味契約をvalidatorとして再定義しない。`../開発規則.md`の同時更新不変条件に従い、Rust→TISのruntime境界を異なるproduct build間で相互運用するversioned wire protocolにしない。Rust側DTOとKotlin側DTOは同一変更・同一buildで更新し、`schemaVersion` negotiation、旧snapshot DTO受理、片側差し替え互換を設けない。JSON Schemaを試験・診断用に保持する場合もruntime互換の規範正本にはしない。TISの公開判断の唯一のownerはKotlin `EpgPublicationPolicy` / `EpgSectionPolicy`であり、具体契約は`../tis/DESIGN_JA.md`の「TIS / EPG 公開境界」を正とする。

現在の完成したSDT actualから、サービス単位でEITのp/f・schedule送出フラグを返す。受信していない局、不完全な版、同版矛盾では各値を未確定とする。SDT otherの受信ではactualの値を変更しない。完成SDT actualが非送出を宣言した表は受信保持から退役し、その後の未完成版では再開しない。次の完成版で送出を確認した後に受信したEITだけを保持する。地上波のp/fは完成SDTで停止と宣言されたH/M/LのPIDを個別に退役させる。再取得した表には新しい取得開始の入力順を付け、継続している表の取得開始順は維持する。

collection snapshotにはblocking版とnon-blocking版を用意する。non-blocking版はparser state mutexを待たず、取得中なら「snapshot未取得」を返すだけとし、別cache・shadow state・別parserを作らない。mutex poison、invalid handle、JNI変換失敗はbusyへ丸めず従来どおりtyped failureにする。どのruntime phaseでblocking/non-blocking entryを使うかはTIS側の有限走査policyであり、本crateでは重複定義しない。scanでの利用方針は`../tis/DESIGN_JA.md`を正とする。

両時刻未定義でもraw event_idを捨てない。JNIのidentity表現とprovider-dataのcanonical key生成は放送識別子の符号化に限定し、保存用identityへ採用するかを判断しない。

### JNI内部ログの初期化

SI JNIライブラリの公開ロード入口`JNI_OnLoad`で標準`android_logger::init_once`を呼び、JNI 1.6を返す。初期化は通常のJNI API呼出しより前に行い、独自logger・再初期化・呼出しごとのlogger交換を設けない。Rustの最大レベルはTRACEを維持し、標準FilterBuilderのtargetフィルタ`trace,jni::=debug`でJNI実装内部のTRACEだけを整形・書込み前に除外する。JNIのDEBUG/INFO/WARN/ERRORと他targetのTRACEは維持する。JavaのTISログやHAL別プロセスのloggerは変更しない。同じloggerへの別の初期化を追加せず、既存loggerの上書きを行わない。タグ短縮と製品採取の制約は`../tis/INTEGRATION.md`を参照する。

## 責務

`arib_si_engine_rs` は、Tuner HAL → framework/JNI/Tuner SDK API → TIS → arib_si_engine_rs という経路で渡された PSI/SI section payload と TIS 側 メタデータを入力として、PSI/SI/EIT descriptor の構文・意味解析を Rust で実装する。PMT/CAT の CA_descriptor から得られる CA_system_id、ECM PID、EMM PID と、SDT 等から得られる free_CA_mode / scrambling flag、サービス識別子補助情報を含むCA情報 / サービスメタデータ意味モデルも本crateの責務とする。raw TS packet demux、PID filter、section assembly、section payload delivery は Tuner HAL の責務であり、本crateに重複実装しない。Tuner HAL を CA情報 / サービスメタデータ意味モデルの生成者またはSSOTにしない。

本crateの公開意味境界は、放送信号とARIB/MPEG規格から導出できる事実と構文・意味診断に限定する。Android `TvContract` / `TvTrackInfo` / TIFの状態、製品releaseの対応codec、実decoder availability、CAS実装可否、channel登録可否、EPG公開可否、live playback可否はTISのpolicyであり、本crateで算出・キャッシュ・fallback・永続化しない。provider-data builderはARIB意味データのcanonical保存形式を所有するが、TIS/product policyの判定器にはしない。


## ARIB 文字列 decoder の適用範囲

自前の ARIB 文字列 decoder は、サービス名、番組名、短形式イベント、長形式イベント、各種 descriptor のテキストなど、字幕以外の SI/EPG 文字列に限定して使う。本crateはPMT Data Component DescriptorをPSI/SI descriptorとして構文・意味解析し、`data_component_id`と`additional_arib_caption_info`のDMF/Timing等の放送factをTISへ渡す。一方、字幕/文字スーパーPES、caption management/statement data、字幕本文、外字・DRCSのdecode/renderは本crateへ持ち込まない。caption managementのTIF track discovery / TMD / STMに必要な有限構造fieldは`tis/DESIGN_JA.md`を正としてTIS caption pathのRust JNI boundaryが扱い、全文字decode/renderは`libaribcaption`の責務とする。`arib_si_engine_rs` の自前 decoder に字幕用 ARIB B24 decoderとしての完全性を対応宣言しない。

未対応の SI/EPG 文字・escape は `panic` させず、置換文字または診断によって安定動作させる。字幕 payload を `decode_arib_string_lossy()` に渡す経路は禁止する。字幕本文処理は TIS 側の libaribcaption 経路だけで行う。
`arib_si_engine_rs` は libaribcaption ラッパーを所有しない。libaribcaption は TIS 側の字幕 path から Rust JNI boundary と安全なRustラッパー経由で呼ぶ。

strict APIとlossy APIはdesignation / invocation、graphic set、APR/SP/MSZ/NSZ、CSI/XCSを処理するdecoder coreを一つだけ共有する。差分は`ErrorPolicy::Strict`が最初の異常を返すか、`ErrorPolicy::Replace`がoffset・理由付き診断を残し、通常は`U+FFFD`、未割当図形の直後に有効なXCSがある場合は代替表記を出力するかとする。正常入力で両APIの文字出力が一致しなければならない。意味論を二本のdecoderへ複製しない。

ARIB適合性の規範対象と検証証拠の分離は `../開発規則.md` を正とする。本decoderがSI/EPG文字列として受理する符号profileは、対象放送方式に適用される現行日本語TR-B14 / TR-B15のSI運用規定を正とし、STD-B24が定義する汎用的な文字符号機能全体をSI/EPG入力能力へ自動的に昇格させない。STD-B10 / STD-B24は、当該SI運用profileから参照される構文、designation / invocation、文字集合、制御機能の意味を解釈する基礎規格として用いる。取得可能なARIB公式英語版を条項単位の検証証拠に用いる場合も、現行日本語原文との版差を未証明差分として残し、改定概要、版一覧、二次資料を未取得本文の具体規定の代用にしない。

従来8単位符号のSI/EPG文字列は、TR-B14 / TR-B15のSI運用profileで定義された初期状態と使用文字集合を適用する。初期状態は G0=JIS互換漢字第1面、G1=Alphanumeric、G2=Hiragana、G3=Katakana、GL=LS0(G0)、GR=LS2R(G2)、文字サイズ=NSZ とする。SI運用profileが使用しないMacro code set、DRCS code set、外字字形転送を正常なSI入力として要求しない。これらがSI/EPG入力に現れた場合、strict APIは規格外または未対応入力としてエラーにし、lossy APIだけが`U+FFFD`とoffset・理由付き診断へ変換する。STD-B24の汎用Macro展開器、DRCS renderer、字幕組版機能を本crateのSI decoder capabilityとして設計しない。

2バイト集合指定の終端 `0x39` と `0x3a` は、それぞれ JIS X 0213:2004 第1面と第2面を指定先のG集合に設定する。GL/GRの呼出先はG集合番号のまま維持し、SS2/SS3でも指定された面の2バイトを復号する。旧JIS漢字集合指定 `0x42` / `0x40` は割当ビット列で旧JISの6,879区点を判定してから、第1面と同じ表を参照する。旧JISの未割当は復号エラーになり、追加記号指定 `0x3b` は専用の表を参照する。条項の検証証拠は [ARIB TR-B15 4.6-E1 第4編 §4.1–4.3](https://www.arib.or.jp/english/html/overview/doc/8-TR-B15v4_6-2p4-E1.pdf#page=31) と [ARIB STD-B24 5.1-E2 第1編 §7.1.1.3](https://www.arib.or.jp/english/html/overview/doc/6-STD-B24v5_1-1p3-E2.pdf#page=51) の公式英語本文で、現行日本語原文との差分は未証明である。

2バイト文字の両バイトは、GLおよびSS2/SS3では `0x21..=0x7e`、GRでは `0xa1..=0xfe` に属する。末尾欠け、符号領域の不一致、表の未割当は厳密復号でエラーにする。1バイト集合の未割当も同じ診断で扱う。置換を許す復号では位置と理由を記録し、符号領域外の後続バイトは次の文字または制御として再評価する。根拠は [ARIB STD-B24 5.1-E2 第1編 Fig. 7-1・Table 7-1、7.1.1.3](https://www.arib.or.jp/english/html/overview/doc/6-STD-B24v5_1-1p3-E2.pdf#page=53) とする。

漢字面のUnicode対応は Project X0213 の [2009-05-03 対応表](https://x0213.org/codetable/jisx0213-2004-std.txt) から生成する。合成文字のUnicode列を保持し、全角形の指定がある記号はその形を使う。既存の共通記号 `￣`、`―`、`￥` は表示上の対応を維持する。第1面は全94行を直接参照し、第2面は94バイトの行索引で割当済み26行だけを参照する。行内のセルは両面とも同じ6バイトのUTF-8表現を使う。旧JISの割当ビット列は、第1面の割当済み区点から対応表の `[2000]` と `[2004]` 注記が付いた区点を除いて生成する。必要な1,105バイトを両面の表の末尾に置き、生成時には立っているビットが6,879個であることを確認する。更新時は上記テキスト（SHA-256 `388ae7822cbf0aecff09b8466dd630ea343673d01a3c7df9d61947ad1ad5b2dd`）を入力し、モジュールのディレクトリで `rustc --edition=2021 codegen/jis_x0213.rs -o /tmp/jis_x0213` と `/tmp/jis_x0213 jisx0213-2004-std.txt src/core/arib_jis_x0213.bin` を実行する。

SI運用profileで使用するAPR、SP、MSZ、NSZは、未対応制御ではなく正常なSI/EPG入力として受理する。APRはoperation positionで改行を発生させ、SPは空白を出力する。MSZはmiddle size（半角）へ、NSZはstandard size（全角）へ文字サイズ状態を切り替える。[ARIB TR-B15 4.6-E1 第4編 §4.2 表4-2](https://www.arib.or.jp/english/html/overview/doc/8-TR-B15v4_6-2p4-E1.pdf#page=31) が許可する英数字と空白には、1バイト集合の英数字および`0x20`、漢字集合・第1面の2バイト英数字（3区の`0–9`、`A–Z`、`a–z`）および`0x2121`がある。GL、GR、SS2/SS3のいずれでもMSZ時の2バイト英数字と空白は半角で出力する。対象外の文字へMSZを適用する入力はstrict APIでエラー、lossy APIで置換とoffset・理由付き診断にする。LS0 / LS1 / SS2 / SS3 / ESCは後記designation / invocation契約、XCS(CSI)は後記CSI / XCS契約に従う。

UCSについても、STD-B24に符号方式が存在することだけを根拠にSI/EPG入力として受理しない。対象放送方式のSI運用profileが対象fieldについてUCSのsignalingとcoding formを明示的に許可する場合に限り、そのprofileが指定する境界で受理する。適用profile上でUCSを使用しないfieldでは、BOMやbyte patternからUCSを推測して復号しない。したがって、SI/EPG decoderの通常契約に「BOMなしならUTF-8」「`FE FF`ならUTF-16BE」のようなSTD-B24汎用UCS判定を置かず、profileで許可されたUCS入力専用の入口を設ける場合にだけSTD-B24のcoding-form規定を適用する。

CSIはパラメーター、中間バイト、終端の順に読んで通常列中の予約パラメーターを拒否する。XCSは開始と終了が対応するブロックとして消費する。先行図形を表示できる場合は代替列を読み飛ばす。未割当図形に正しい代替列が直結する場合は、置換復号でその表記を文字幅の範囲内で採用し、元の位置と異常理由は保持する。代替列は親の改行・表示幅を使い、消費数と打ち切りを引き継ぐ。XCSを構文として終了まで消費しても、文字診断のプレビューは代替列内で打ち切った位置までとする。呼出状態は外へ持ち出さない。厳密復号は元の未割当をエラーとする。受信上限内の完全な開始は長形式の継続先まで追い、開始自体が上限で途切れた場合と区別する。孤立した終了や不正な入れ子は異常とし、終了位置を確定できない代替列は表示しない。

本decoderの適合主張は、字幕ではないSI/EPG文字列について、次の境界に限定する。

| 項目 | 対応境界 |
|---|---|
| 初期状態 | 対象放送方式のSI運用profileに従い、従来8単位符号では G0=JIS互換漢字第1面、G1=Alphanumeric、G2=Hiragana、G3=Katakana、GL=LS0(G0)、GR=LS2R(G2)、NSZ |
| 文字集合 | [TR-B15 第4編 表4-5](https://www.arib.or.jp/english/html/overview/doc/8-TR-B15v4_6-2p4-E1.pdf#page=32) が定めるJIS互換漢字第1面・第2面、Alphanumeric、Hiragana、Katakana、追加記号を扱う。Alphanumericの `0x5c` と `0x7e` は [STD-B24 第1編 附属書E.4](https://www.arib.or.jp/english/html/overview/doc/6-STD-B24v6_4-1p3-E1.pdf#page=154) に従い円記号（U+00A5）とチルダ（U+007E）に復号する |
| designation / invocation | SI運用profileで規定されたESC designation、LS/SS invocationを扱う |
| 受信互換 | 既存入力を引き続き復号できるよう、2バイト終端 `0x40`・`0x42` を旧JIS漢字として扱う。1バイト終端 `0x42` はASCII、`0x49` はJIS X 0201片仮名、`0x37`・`0x38` はプロポーショナル平仮名・片仮名の文字として扱う。これらは表4-5に列挙された送出指定とは区別する |
| SI control (APR / SP / MSZ / NSZ) | APR、SP、MSZ、NSZを正常なSI controlとして受理する。APRは改行、SPは空白、MSZはmiddle size（半角）、NSZはstandard size（全角）として扱う。MSZの適用対象はSI運用profileで許可されたalphanumeric characterとspaceに限定する |
| Macro | SI運用profileで使用しない。Macro code setを正常なSI/EPG入力能力として宣言せず、出現時はstrictでエラー、lossyで置換と診断にする |
| DRCS・外字 | SI運用profileで使用しないDRCS code set / 外字字形転送を正常なSI/EPG入力能力として宣言しない。字幕・DRCS表示は`libaribcaption`側の責務とする |
| UCS | 対象放送方式のSI運用profileが対象fieldについて明示的に許可・signalingする場合だけ、そのprofileで指定された入口から受理する。STD-B24にUCSが存在することやBOM/byte patternだけを根拠に従来8単位符号fieldをUCSとして推測しない |
| CSI / XCS | CSIはsequence終端まで構文として完全にconsumeする。正当なXCSは先行図形が未割当のときだけ置換復号の代替表記に使う。構文不正・切詰めCSI / XCSは通常のstrict/lossy異常境界に従う |
| 不明・切詰めescape | `U+FFFD`へ置換し、offset、入力prefix、理由を診断へ記録する。未対応の指定は終端まで消費する。終端の前に別の制御が現れたときは途中切れを記録して、その制御から復号を再開する。`panic`、無言の脱落、推測による状態遷移を禁止する |
| lossy境界 | 置換を許すAPIは`decode_arib_string_lossy()`だけとし、置換数と理由を返す。strict APIは未対応または不正な符号列をエラーにする |

この表にない文字集合、制御機能、字幕、BML、組版、DRCS字形レンダリングを、STD-B24に定義があるという理由だけでSI/EPG対応能力に含めない。対応文字集合、制御機能、または別coding systemを追加する場合は、適用するTR-B14 / TR-B15のSI運用条項、参照するSTD-B10 / STD-B24の版・分冊・条項、入力状態、出力、置換規則、試験ベクトルを先に更新する。


## EIT 範囲

本crateは、TISから渡されたEIT sectionについてEIT/descriptorの構文・意味解析を担当する。どのEIT tableをいつ収集し、TvProviderへどの期間・用途で利用するかという製品releaseの収集scopeは`../開発規則.md`を正とし、本書では再定義しない。TIS runtimeのfilter起動・停止は`../tis/DESIGN_JA.md`を正とする。

### 複数table instanceの完成・更新・寿命

`repeat=true`で継続配送されたsectionについて、一般SIはPID/table ID/extension/SDTのONID、EITはPID/table ID/ONID/TSID/SIDを表のscopeとする。current_next_indicator=0は現在の収集・公開・削除根拠へ入れない。共通`SectionTracker`が現在版・last_section_number・受信番号・同一sectionのbyte一致を保持する。初回の有効版を採用し、同じ版の同じbyte列は再処理しない。同一版の同一番号で内容またはlast_section_numberが矛盾した場合、その版の完成を取り消す。

版交替は受信側の保守的規則として `(new + 32 - old) % 32` が1..15の場合だけ許可し、31→0を前進として扱う。16..31の差は継続受信中には逆行または判別不能として保留する。当該表の採用済み入力が60秒途切れた後は、その表に到着する版を再取得の基点とし、他の表を失効させず再同期する。受信断中に版番号が一周して同じ値へ戻り、同一section番号の内容が変化した場合も対象表の旧section証拠を退役し、同版矛盾と誤分類しない。同版の同じbyte列の反復や未受信sectionの追加だけでは、受信間隔にかかわらず既存section証拠を消さない。各入力内の版受理・派生fact失効・section証拠置換は同一の受信時刻で判定し、処理中の期限到達で相互に食い違わせない。60秒は版番号の曖昧さから回復する製品上の受信断判定であり、周期的なSI全消去期限ではない。これはARIBが15版以下の欠落しか許さないという適合主張ではない。一般SIは採用新版のscopeだけを無効化・再構成する。EITは前回完成したp/f actualの事実を旧更新区間の計算用に保持し、新版の未完成sectionと混ぜて現在の公開事実にしない。

EITの通常bulk `eitInstances[]` はtable ID・ONID/TSID/SID・version・current_next_indicator・last_section_number・receivedSections・missingSections・safeSections・complete・inconsistentを返す。current/nextは独立したinstanceとし、nextはcurrent eventsへ混ぜない。p/fは放送された0..lastの全section、scheduleは8番号のsegmentごとの先頭から観測したsegment_last_section_numberまでを必要集合とする。未観測segmentは先頭section不足として残す。構文的な空event loopも受信済みsectionであり、event数を完成条件にしない。`safeSections`はevent loop完結かつ構造破損診断なしを表し、未知descriptorのUnsupportedValueを構造破損に変換しない。媒体別の公開section選択・requiredLast・deletionAuthoritativeはRust DTOへ含めない。segment構成の根拠は[ARIB公式TR-B15 4.6-E1 第4編13.3.1–13.3.2（誌面4-73–4-74）](https://www.arib.or.jp/english/html/overview/doc/8-TR-B15v4_6-2p4-E1.pdf)で、現行日本語原文との差は未証明のままとする。

bulkの表別 `acquisitionSequence` はそのinstanceを最初に取得した入力順であり、継続受信中の版交替で変えない。p/f actualの受信断や完成SDTの非送出で退役するのは該当instanceだけである。同じ版を再取得した場合も取得順が異なり、Kotlinが旧公開区間を流用しない。他の局・PIDの受信と時計は継続する。選局・明示的resetではparserとKotlinの投影状態を作り直す。JNIのbulk snapshotは現在の放送事実を同一buildの型付き`NativeSiSnapshot`として返す。

TIS向けJNI parserは選局・明示的reset・closeまで一般SIと放送時計を保持する。経過60秒、反復受信の回数、累積入力byte数だけで全消去しない。EITは受信表識別子（PID / table_id / ONID / TSID / service_id / current_next）ごとに最終採用入力を管理する。現在p/f actual（table_id=0x4e、current_next=1）だけは60秒入力が途切れた表を退役する。schedule、other TS、nextにはこの期限を適用せず、版交替または明示resetまで保持する。公開英訳ARIB TR-B14 3.8-E1 Fascicle 2 §31.1.2（印刷頁4-279〜280、[公式PDF](https://www.arib.or.jp/english/html/overview/doc/8-TR-B14v3_8-2p3-E1.pdf)）にもH-EIT scheduleの基本繰返し群360秒、p/fの3秒という送出例があるため、全EITの60秒不在を受信断と判断しない。この旧版の例を現行規格全体への適合証明とはせず、60秒は現在p/fに限定した製品の保守的失効方針とする。正常な同版反復でも当該表の受信時刻を更新し、常時受信している表の寿命を周期的に切らない。一般SIは既存の版交替・矛盾検出による対象scopeの失効を維持する。

地上波のM-EIT（PID 0x0026）・L-EIT（PID 0x0027）はp/f actualを受理する。H-EIT（PID 0x0012）と同じサービス・版でも、受信section、完成判定、安全性と失効時刻はPIDごとに独立する。スナップショットは各表と各番組の入力PIDを保持する。地上波の完全な現SDT actualからH/M/Lの送出フラグ（4/2/1）を投影する。送出種とPIDの対応は[ARIB TR-B14 6.5-E1 第4編 §13.8–13.10](https://www.arib.or.jp/english/html/overview/doc/8-TR-B14v6_5-4p5-E1.pdf#page=107)に従う。


JNI parserは、一般SIとEITのそれぞれについて既存trackerが保持するsection証拠byte列を4MiB、section保持枠を8192までとする。未完成・不整合でpayloadが空のtrackerも最低1枠を消費し、空entryだけの増殖で上限を迂回させない。同版反復、不正入力、未知PIDは保持量に加算しない。版置換は旧版を差し引いた置換後の保持量で判定する。上限は入力rateや放送規格上の制限ではなく、異なる識別子を持つ入力によるメモリ増加を有限化する製品防御値であり、実heap使用量そのもの、または対象放送の全表を必ず収容できる実測保証とは表現しない。一般SIとEITは別々に判定し、EIT量だけでPAT/PMT等の更新を拒否しない。保持上限を超えて実保持量を増やす新規入力だけを`COLLECTION_LIMIT_EXCEEDED`で拒否し、無関係な既存の完成・未完成の表と時計を保持する。同版同番号の矛盾や不整合の検出は追加payload保持を要しないため容量拒否で遮断せず、対象表の旧完成根拠を失効させる。保持量予測・版受理・証拠置換は同じ入力時刻で判定する。JNIの容量判定はまず対象表の旧・新保持量を比較し、byte数・枠数のいずれも増えない入力では総量を再走査しない。増加時だけ既存trackerから総量を算出し、別の保持量台帳は作らない。EitInstancesは現在p/f actualの最も早い失効候補時刻を同じowner内に保持し、未到達時の全表走査を省く。この値は早期判定の補助だけとし、期限到達時は各trackerの最終受信時刻で退役を決め、残る表から次の候補時刻を再算出する。次の反復・版置換・EIT退役後の新規入力は通常通り判定し、collection全体を入力拒否状態に固定しない。section証拠を重複保持するEIT trackerを一般SI collectorには作らず、EITの完成判定・寿命・保持量はEitInstancesを唯一の所有者とする。

本crateは、製品または個別操作が必要とするinstance集合そのものを決定せず、instance別の完成・更新・寿命状態をTISへ返す。どの集合の完成でfilterを停止するかはTISのruntime責務とする。

## descriptor 変換

表示・保存対象として扱うEIT descriptorは現行仕様で構造化変換する。TvProvider標準列への投影は tv直下の `ARIB_SI_EPG_TvProvider投影方針.md` を正とし、`internal_provider_data` の具体schema / canonical encodeは本crateのRust provider-data serde構造体をSSOTとする。受信スナップショットは短形式の文字列候補を `shortEvents[]`、長形式の記述子から再構成した項目を `extendedItems[]` として言語コード付きで返す。受信側では未使用の `text_char` の長さと記述子境界だけを検査する。保存形式の `extendedTexts[]` は既存データの読み込みと未更新の言語の本文保持に使う。標準列へ何を投影するか、投影しないかは投影方針側だけで決め、本crateは放送factとprovider-data schemaを提供する。Android投影結果、runtime選択track、decoder/CAS capability結果はprovider-dataへ保存しない。

`components.audio[]` は `audio_component_descriptor` の独立意味fieldをAndroid runtime metadataへ潰さず保持する。取得できた `stream_content / component_type / component_tag / stream_type / simulcast_group_tag / ES_multi_lingual_flag / main_component_flag / quality_indicator / sampling_rate / ISO_639_language_code(_2) / text_char` をraw放送factとして保持し、同じdescriptorから一意に導出できる `channelConfiguration`、`channelCount`、`sampleRateHz`、`audioDescription`、`hardOfHearing`、`dualMono` をtyped意味factとしてbulk snapshotへ投影する。reserved / 未定義値では対応するtyped factを生成せず、TISへraw bitfield解釈を移さない。provider-dataには既存のchannel configuration / sampling表示を保持し、Android `TvTrackInfo`や`AudioFormat`への投影結果は保存しない。`components.video[]` も `component_descriptor` のraw放送factとSI engineが確定した映像意味factを保持し、TIS側でraw `component_type`を再解釈しない。

PMT Data Component Descriptorで`data_component_id=0x0008`を受信した場合、`additional_arib_caption_info`を固定byte値として比較せず、`DMF:4bit / reserved:2bit / Timing:2bit`へ構造化する。raw DMF、raw Timing、DMFから一意に導出できる受信時automatic-presentation factを放送由来意味factとして保持する。現行日本向けprofileでのservice kindは`Timing=01`をcaption、`Timing=00/10`をsuperimposeとしてTISが利用できるtyped factへ正規化し、`Timing=11`はreserved診断として既知kindへ丸めない。DMFをcaption/superimpose分類へ転用せず、`data_component_id=0x0008`だけでもkindを決定しない。`data_component_id=0x0012`等の別profileはその適用規定に従い、0x0008のTiming規則を無条件転用しない。

`arib_si_engine_rs` は Android canonical genre の写像表をSSOTとして所有しない。

本crateはprovider-data schema、canonical encode、保存上限、parser/descriptor診断schemaの正本を所有する。TvProvider標準列への投影判断は `ARIB_SI_EPG_TvProvider投影方針.md`、TIS runtimeでの書き込み契機、retry、現在番組解決、視聴セッション利用は `tis/DESIGN_JA.md` を正とする。

content_descriptor由来のARIB分類、表示文字列、user_nibbleを構造化して出力する。どのAndroid標準列へどう写像するかは `ARIB_SI_EPG_TvProvider投影方針.md` を正とし、その投影結果を本crateの意味モデルまたはprovider-dataへ戻さない。

## parental_rating_descriptor の構造化契約

`arib_si_engine_rs` は `parental_rating_descriptor` を診断文字列だけに落とさず、Android投影層が利用できる構造化データとして出力する。具体的な `TvContentRating` 写像は `ARIB_SI_EPG_TvProvider投影方針.md` を正とする。

出力する最小フィールドは次とする。

```text
parental_rating_descriptor:
  entries[]:
    country_code
    raw_rating_byte     # ARIB STD-B10 5.13-E1 Part 2 6.2.12のRating 8 uimsbfを8bit値のまま保持する
  raw_descriptor_bytes
  parse_status          # ok / malformed_length / truncated_descriptor / unsupported_value
```

`arib_si_engine_rs` は Android `TvContentRating` のdomain、ratingSystem、rating文字列、flatten形式、対応可否をSSOTとして決めない。具体写像は tv直下の `ARIB_SI_EPG_TvProvider投影方針.md` をSSOTとし、TISはそのruntime実装を担う。

未対応 country_code、未定義 raw rating byte、不正 descriptor は破棄せず、`parse_status` と診断JSONに保持する。未対応値を推測で一般ユーザー向けレーティングに変換してはならない。

## 放送profile別 discovery

discovery profileはTISの選局候補から`ISDB_T / BS / CS110`を明示して設定し、ONIDや受信済みtableから推測しない。PAT、PMT、SDT actual、NIT actualはprofileにかかわらず固定必須条件とする。変化するprofile値はoptional tableの必須化だけであり、ISDB_TはSDT other/NIT otherを必須化せず、BSはSDT otherを必須・NIT otherを任意、CS110はSDT other/NIT otherを必須とする。BATは受信した場合に解析・意味利用するが、未受信だけをdiscovery incompleteの理由にしない。

完成状態の正本は`TableRequirementStatus(component, scope, required, complete)`の集合とする。global missing、complete、discovery stageはこの集合から導出し、同じ意味のbooleanやmissing listを並行して保持しない。complete判定はtable_idだけのglobal完了ではなく、table_extensionとNIT/BAT transport loopから得たONID/TSID scopeを使ってtransport/service単位で判定する。リモコンキーが得られない場合はservice_idを表示番号の代替値とする。

`arib_si_engine_rs` は、service / transport単位の `ServiceSemanticFacts` として、ONID / TSID / SID、ARIB `service_type`のraw 8-bit値、NIT Partial Reception Descriptor (0xFB) に列挙されたSIDから導出する`partialReception`放送fact、PMT/PCRの存在・構文状態、audio/video/subtitle/data ES一覧とcodec signaling、caption/superimpose用Data Component Descriptorの`data_component_id / DMF / Timing / automatic-presentation`等の放送fact、CA descriptor / free_CA_mode、CA descriptor等から導出した`requiresCas`、SMD意味状態、欠落・不正理由を構造化してTISへ渡す。`ServiceSemanticFacts` は放送信号から導ける事実と構文・意味解析結果だけを持ち、Android channel登録可否、EPG公開可否、現行productのdecoder/CAS対応可否、字幕言語のplayable capability、ライブ再生可否を算出しない。caption management data由来のlanguage set/TMD/STMはPES runtime factなので本snapshotへ混ぜない。Android channelを登録するか、partial snapshotをchannel insertへ使用するかはTISの責務であり、`../tis/DESIGN_JA.md`を正とする。`Channels.COLUMN_SERVICE_TYPE`への最終投影は`../ARIB_SI_EPG_TvProvider投影方針.md`を正とし、本crateはAndroid generic `TvContract.Channels.SERVICE_TYPE_*`への意味変換を行わない。

CA_descriptorはraw値を保持する一方、`CA_PID=0x1FFF`はECM非送出であり、単独では`requiresCas`を肯定しない。`ServiceSemanticFacts.requires_cas`はサービスの各ESへ実効的に適用するCAをCA方式別に評価する。第2ループの明示CA descriptorは同方式のPROGRAM指定に優先するため、全ESが非スクランブルを明示すればPROGRAMに有効ECMがあっても`false`、一部ESにだけ非スクランブル指定があれば残るESのPROGRAM ECMを判定する。raw descriptorと実効復号要否は区別する。他の実ECMを示すCA descriptorは独立に評価する。ARIB TR-B14 6.0-E1 第5編 §4.10.1・§4.10.3（https://www.arib.or.jp/english/html/overview/doc/8-TR-B14v6_0-5p5-E1.pdf）に従う。

## system_management_descriptor と通常受信判定

`system_management_descriptor`（SMD、`descriptor_tag=0xFE`）はNITのnetwork loopに属するネットワーク単位の意味情報として`arib_si_engine_rs`が解析する。Tuner HALはSMDを解釈せず、他のsectionと同じ汎用section配送だけを行う。SMDの構文・意味はARIB STD-B10 5.13-E1 Part 2 §6.2.21、通常受信対象の判定はARIB STD-B21 5.12-E2 Chapter 13 §13.2を根拠とする。

SMDの意味モデルは`system_management_id`の16 bit原値、上位2 bitの`broadcasting_flag`、次の6 bitの`broadcasting_identifier`、下位8 bitの`additional_broadcasting_identification`、後続の`additional_identification_info`、構文検査結果を保持する。未知値を既知方式へ丸めずraw値と診断を残す。ただし現行productの通常受信可否を下位8 bitまたは`additional_identification_info`で制限しない。

正常なSMDについては、`broadcasting_flag=0b00`かつ現行productが認識する`broadcasting_identifier`である場合を`SUPPORTED_BROADCAST`、`01`または`10`を`NON_BROADCAST`、`11`を`UNDEFINED_BROADCAST_CLASS`、`00`で未知のidentifierを`UNSUPPORTED_BROADCAST_SYSTEM`としてARIB意味状態に正規化する。現行productが認識する`broadcasting_identifier`はBSデジタル=`0b000010`、地上デジタルテレビ=`0b000011`、広帯域CSデジタル=`0b000100`とし、認識済み値はtyped `broadcastSystem = ISDB_S_BS / ISDB_T / ISDB_S_110CS`へ正規化してraw値と併せて返す。未知値ではtyped broadcast systemを生成しない。本crateはONIDから放送方式または期待identifierを推定せず、現在の選局候補との一致判定も所有しない。選局候補との適合はTISがtyped `broadcastSystem`と`ScanCandidate.kind`から判定する。SMD欠落または構文不正は再取得可能な意味状態`UNDETERMINED_SMD`として診断し、永久的な`UNSUPPORTED`には確定しない。

SMDの判定対象は既存のtable-instance完成・version・寿命規則で有効とされたNITとし、SMD専用の`PENDING`状態や別のversion切替状態機械を設けない。

本crateは上記SMD意味状態、typed `broadcastSystem`、その根拠となるraw値・構文診断を`ServiceSemanticFacts`へ出力する。SMD意味状態をAndroid channel登録、EPG公開、ライブ再生可否のbooleanへ変換せず、選局候補のdelivery systemも意味状態へ混入させない。`UNDETERMINED_SMD`は再取得によって正常なSMDを得た時点で意味状態を再評価し、SMD適合を肯定する根拠には使わない。typed `broadcastSystem`と現在の選局候補との適合を含め、SMD事実を他のPMT/PCR/service type/codec/CAS事実と組み合わせて製品policyを決める責務はTISが所有する。

## EIT 時刻状態と event identity

EIT event の `start_time` と `duration` は、ARIB が各フィールドのall-1を未定義値として規定していることと、本製品の誤相関・誤削除防止ポリシーを分離して次の状態に正規化する。ARIB本文から、両フィールドが同時にall-1の場合に`event_id`自体の識別子としての意味が失われることまでは導出しない。

- `DEFINED`: `start_time` と `duration` がともに具体的で構文的に有効。`original_network_id / transport_stream_id / service_id / event_id` を stable identity として扱う。
- `UNDEFINED_TIME`: `start_time=0xFFFFFFFFFF` または `duration=0xFFFFFF` の片方だけが all-1。raw `event_id` はARIB fieldとして保持し、同じ4要素を継続用stable identityとして使用できる。TvProviderへの投影可否は `../ARIB_SI_EPG_TvProvider投影方針.md` を正とする。
- `BOTH_TIMING_UNDEFINED`: `start_time=0xFFFFFFFFFF` かつ `duration=0xFFFFFF`。raw `event_id` はARIB fieldとして診断・raw意味objectに保持する。ARIBが`event_id`を無意味と規定したものとは扱わないが、canonical provider-dataのpersistent stable key、`ProgramKeyV1`、valid-event-set、後続具体eventとの自動相関へは昇格させない。TvProvider上の削除・相関policyは投影/TIS設計を正とする。
- `MALFORMED_TIMING`: 上記未定義値ではなく、BCDその他の構文規則に違反する。正常eventへ昇格せず診断に保持する。

`EitEventDiagnostic.event_identity`と通常bulkの`programKey` / `stableIdentity`は、この同じ時刻状態判定を共有し、`DEFINED` / `UNDEFINED_TIME`以外ではnullとする。raw event_id・service識別子・記述子診断を保持するためにstable keyを生成してはならない。

eventの`descriptors_loop_length`がsection内の残量を超える場合は、CRC手前までの受信済みbytesだけを共通descriptor parserへ渡し、完全に読める先行descriptorのtyped factを保持する。宣言長と受信済みloop全bytesは`EventDescriptors.truncated_loop`へ保持し、通常bulkの`descriptors.diagnostics.truncatedDescriptorLoop`へ`declaredLength / rawBytesHex / parseStatus=TruncatedDescriptor`として透過する。診断prefixは全bytesの代用ではない。event loopは未完成のままとし、公開・削除安全なsectionへ昇格させない。これは通常snapshotの診断情報であり、保存可能なProgramのprovider-data schemaを拡張するものではない。

## section 更新

MPEG-2 PSI / ARIB SIのlong-form section headerにある`section_length`は12 bit固定として、parser内部の単一`parse_section_header(section)`で`0x0fff` maskを適用する。bit幅を呼び出し側引数にせず、0や別幅をlegacy互換として受理しない。宣言長、buffer境界、CRCの検査は同じheader結果を使う。

PAT/PMT/SDT/NIT/BAT/EIT の version 更新では collector 全体を捨てない。table 単位、section 単位、サービス 単位で差分更新する。

EIT は同じ表の新版全sectionが完成して消えた event を削除候補として表現する。ただし上位へstable identityとして提供できるのは `DEFINED` または `UNDEFINED_TIME` のeventに限り、`BOTH_TIMING_UNDEFINED` はvalid event identity setへ含めない。完成版のstable event setが空の場合も、サービスキー、空のvalid event identity setと完成instance状態をJNI/TISへ返す。更新・削除区間はTISの`EpgPublicationPolicy`が放送factから算出し、Rust側で時刻や公開区間を捏造しない。どのsnapshotをTvProvider削除へ使用できるかは `../tis/DESIGN_JA.md` のpublication policyを正とする。

EIT event fixed フィールド、start_time BCD、duration BCD、descriptor_loop_length が不正な event を含む section は、既存 event 削除用の authoritative valid-event-set として扱わない。不正 event は Programs から消すのではなく、既存正常 event を保持したまま診断情報に記録する。

開始時刻、終了時刻、duration、番組名、説明文の変更は、同一 stable identity の event 更新として扱う。開始時刻は stable identity に含めない。


## 診断 API

TvProvider に自然に入らない descriptor は構造化した内部データとして `internal_provider_data` に保存し、診断 API にも出す。EIT event ごとの診断文字列には、content、component、音声コンポーネント、視聴年齢制限、series、イベントグループ、linkage、未知 descriptor の数と主要値を含める。

provider-data JSON v1 は `provider-data / 診断情報 Rust SSOT` 節の `ProgramProviderDataV1` を唯一の正式 schema とする。少なくとも `series`、`eventGroups`、`linkage`、`freeCaMode`、`ratings`、`genres`、`extendedItems`、`components`、`diagnostics` を最上位フィールドとして保持する。番組identityは`programKey`だけ、時刻は`timing.startUtcMillis + durationMillis`だけを正本とし、重複する`serviceKey`、`endUtcMillis`、`audioLanguages`はcanonical保存しない。音声言語は`components.audio[].language / secondLanguage`に保持する。`eventGroups` は `event_group_descriptor` をdescriptor単位で保持する。各要素はraw `groupType`、共通の`events[] { serviceId, eventId }`、`groupType=0x4/0x5`でだけ存在する`otherNetworkEvents[] { originalNetworkId, transportStreamId, serviceId, eventId }`、それ以外のgroup typeで残余byteを保持する`privateDataHex`、`parseStatus`を持つ。`kind`のように`groupType`から導出できる値はcanonical保存しない。通常の`series`は構文的に有効な記述子が一意な場合だけ出力する。複数件を先頭1件へ縮約せず、通常値はnullとする。bulk snapshotでは全series候補を `seriesCandidates[]` の構造化factとして渡し、Kotlin JNI decode境界で `List<AribSeries>` へ変換する。`seriesCandidatesCanonicalJson` はprovider-data透過保存用のopaque canonical文字列としてだけ保持し、TvProvider投影判断のためにKotlin側で再parseしてはならない。builderは同じ`SeriesV1`型で全件を検証し、`seriesDescriptorFacts`というrawProviderDataExtensions項目へ保存する。通常値と複数候補の同時指定は拒否する。記述子の対応するID・話数・その他の値を保持し、標準列の選択規則は投影方針だけで定める。

`series` は series_id、repeat_label、program_pattern、expire_date、episode_number、last_episode_number、series_name を保持する。


## 構造化変換対象 descriptor

short_event、extended_event、content、component、audio_component、parental_rating、series、event_group、linkage を現行仕様で構造化変換する。未知 descriptor は破棄せず診断に保持する。

ARIB descriptor は `descriptor_length`、descriptor 内部 length、loop 単位、fragment sequence が妥当な場合だけ正常フィールドとして採用する。length 不整合、余剰 byte、fragment 欠落、`descriptor_number` 重複、`last_descriptor_number` 不一致、必須フィールド不足は不正 descriptor とし、番組名、short text、長形式イベント本文、コンテンツジャンル、component、音声コンポーネント、series、event_group、linkage の正常フィールドには採用しない。`extended_event_descriptor` の `descriptor_number` 重複、欠落、`last_descriptor_number` 一致は同一eventかつ同一`ISO_639_language_code`のdescriptor set内で判定し、異なるlanguage set間の同一番号を重複とみなさない。不正 descriptor は parser を停止させず、`DescriptorDiagnosticV1` に tag、offset、declaredLength、actualRemainingLength、parseStatus、rawPrefixHex、section scope を保持する。

## API 境界の固定

PMT section filterのbootstrapに限り、PATで観測したPMT PID集合を意味objectへ昇格させず取得する狭いcontrol snapshotを例外境界として認める。Rust側の正規入口は `ServiceDiscoveryCollector::pmt_pids_for_section_filters()`、JNI入口は `nativeSnapshotPmtPidsForSectionFilters()` とし、同一collectorの現在状態から重複除去済みPID集合だけを返す。この境界はONID / TSID / SID、公開可能service identity、registration / publishability、CA判断、PMT解析完了を確定せず、PMT filterを開くためだけに使用する。PAT由来PIDをstable service factへ読み替えず、JNI/lock失敗を空集合へ丸めない。service semantic factの意味はRustの`ServiceSemanticFacts`を正本とし、`BulkSnapshotDto`と`SiCollectionSnapshotDto`のいずれから取得しても同じprojection結果でなければならない。

Kotlin/JNI のサービス意味境界は、channel registrationやplayback policyを確定済みのsnapshotではなく、service / transport単位の`ServiceSemanticFacts`を含むtyped snapshotとする。完全参照では`BulkSnapshotDto`、有限collection参照では`SiCollectionSnapshotDto`を使用し、どちらもONID / TSID / SID、ARIB `service_type`、PMT/PCRの存在・構文状態、ES/component一覧とcodec signaling、CA descriptor / free_CA_mode、CA descriptor等から導出した`requiresCas`、SMD意味状態、欠落・不正理由を同じ意味factとして返す。`registration_ready_snapshot()`、`clear_live_playback_supported_snapshot()`、`publishability_by_service`のようにAndroid/TIS/product policyをRust側で確定する公開境界は設計しない。TISは`ServiceSemanticFacts`から`requiresCas`を受け取り、current product capabilityと組み合わせて`channelRegistrationReady`、`epgPublishable`、`clearLivePlaybackSupported`、`unsupportedCas`を算出し、その判断をchannel登録、Programs公開、視聴セッションへ一貫して使用する。

反復参照するSI collection factsには、同じcollector stateから`SiCollectionSnapshotDto`を原子的に構築する狭いtyped JNI境界を使用する。同DTOはdiscovery stage、table requirements、transport semantic facts、EIT instance、service semantic facts、parser diagnosticsだけを含み、Program公開用event本文・event descriptor、CAT詳細、malformed CA詳細を複製しない。これはTISのchannel登録その他のproduct policyをRustへ持ち込む境界ではなく、放送・解析factの有限projectionである。full `BulkSnapshotDto`と共有するfactは同じprojection helperから構築し、意味生成を二重実装しない。EIT完成判定に必要なinstance事実は省略しない。

PAT は ONID を持たないため、`(transport_stream_id, service_id) -> pmt_pid` をそのまま公開可能サービス識別子として扱わない。SDT/NIT/BAT 等で ONID が一意に解決できた場合だけ `(original_network_id, transport_stream_id, service_id, pmt_pid)` へ昇格し、ONID が曖昧な場合は意味objectへの昇格を抑止または欠落診断に留める。

EIT event の stable key は `DEFINED` または `UNDEFINED_TIME` の場合だけ `original_network_id / transport_stream_id / service_id / event_id` とし、開始時刻は表示・更新用フィールドとして別に扱う。`BOTH_TIMING_UNDEFINED` はARIB上の`event_id` field自体を否定せず、誤相関・誤削除を避ける本製品ポリシーとしてpersistent stable keyを割り当てず、bulk snapshot DTO から `ProgramProviderDataV1.programKey` を必要とする公開対象へ昇格させない。TIS/TvProvider は `event_id + start_time` に依存した stable key を作らず、`BOTH_TIMING_UNDEFINED` の raw event_id だけからstable keyを作らない。旧 indexed JNI getterである `nativeGetEventStableIdentity()` は提供しない。

開始時刻変更によって TvProvider row を削除・再作成する場合でも、TIS / arib_si_engine_rs の stable identity は変更しない。`event_id + start_time` は表示・検索・provider row 再作成補助には使ってよいが、event identity の SSOT にしてはならない。

記述子診断は bulk snapshot DTO と `ProgramProviderDataV1.diagnostics.descriptorDiagnostics[]` で渡し、TIS が provider-data として保存できる構造化factを提供する。旧 indexed JNI getter である `nativeGetEventDiagnosticDescriptorJson()` は提供しない。TvProvider標準列、LONG_DESCRIPTION、一般UI本文へどのfactを投影するかは `ARIB_SI_EPG_TvProvider投影方針.md` を唯一の正本とし、本crateはその列選択・表示整形を定義しない。provider-dataへ保持するschemaは本書の各descriptor契約を正とする。

自前 ARIB 文字列 decoder は字幕以外の SI/EPG 文字列だけを対象にする。未対応 escape、切り詰め escape、切り詰め漢字、置換文字数は診断要約として観測できる。字幕は `libaribcaption` の責務である。

### 文字 decoder 固定方針

自前 ARIB 文字列 decoder の設計対象範囲は、mirakc が EPG / サービスモデル構築で扱う範囲に合わせる。すなわち、字幕本文レンダリングではなく、サービス名、番組名、短形式イベント記述、長形式イベント記述、各種 SI/EPG descriptor のテキストフィールドを安定して文字列化する範囲を対象にする。

この範囲を超える字幕/文字スーパーPES、caption management/statement data、字幕本文、DRCS/外字レンダリング、厳密な組版制御は恒久的に `arib_si_engine_rs` の対象外である。有限なmanagement/timing構造factのruntime抽出はTIS caption Rust JNI boundary、全文字decode/renderは`libaribcaption`の責務とする。未対応 escape / 未対応文字は `panic` ではなく診断情報と置換文字へ変換する。これは本crateの設計方針として固定する。

## mirakc 相当の ARIB 文字列範囲

自前 decoder は mirakc-arib が EPG / サービスモデル構築で文字列化している範囲に限定する。対象は SDT サービス descriptor のサービス名、EIT short_event の番組名 / text、EIT extended_event の item description / item text、component descriptor、音声コンポーネントdescriptor、series descriptor の text/name である。

地上波の `short_event_descriptor` は [TR-B14 第4編 表31-52](https://www.arib.or.jp/english/html/overview/doc/8-TR-B14v6_5-4p5-E1.pdf#page=334) に従い、番組名を96バイトかつ標準サイズ40文字分、概要を192バイトかつ標準サイズ80文字分まで復号する。各欄の境界は宣言長で検査する。文字幅は復号中の指示状態に従い、標準サイズを2、MSZを1として数える。1つの図形符号が複数のUnicodeスカラーに対応しても1文字として扱う。異常の種類を問わず、表示する置換文字には現在の文字幅を適用する。上限を超える部分は表示・文字診断に含めない。上限で切れる未完の制御列は診断せず、上限内で完結した不正な制御列は診断する。地上・衛星の映像コンポーネント説明は16バイト・標準8文字分、音声の種類名は区切りを含め33バイト・標準16文字分までとする。音声の2つ目のAPR以降は復号しない。シリーズ記述子は8バイトの固定部を検査し、名称は地上で48バイト、衛星で40バイトかつ標準20文字分までとする。名称がなければ短形式の番組名を使う。SDTのサービス名は地上・衛星とも20バイト以内を採用する。事業者名は衛星で20バイト以内を採用し、地上では内容を無視する。SDT actualのサービス名・事業者名と診断をotherの受信・版更新から保護する。地上NITのネットワーク名は第1ループだけから採用する。BATは名称・診断と所属をブーケIDごとに保持し、版が変わったIDだけを失効する。代表名には空でない名称を持つ所属ブーケのうち最小IDを使う。PATのONIDは現在TSのSDT actualと対象網のNIT actualで得た所属を優先する。actualの候補がない場合は現行SDT-other・NIT・BATで補完し、候補の競合や版更新で所属が変わった場合は対応を再評価する。短形式の不正な言語欄は診断し、他に有効な候補がない場合は復号できた文字列を日本語として公開する。映像説明の言語欄が不正でも境界が確定した本文を復号し、同一コンポーネントの正常な候補がなければ日本語の補完候補とする。長形式では不正な言語欄の断片を正常な日本語の番号列と分け、日本語の番号列がなく不正な言語欄が一種類の場合に補完する。補完できても送出言語は不明のため、別言語の掲載終了は確定しない。長形式の項目がない記述子はその言語を不完全とし、受信上限内に空白しか残らない項目は公開しない。SDTでは、サービス名の末尾が記述子の末尾と一致することを確認してから名称と種別の受信値を採用する。NITのTS名とリモコンキーは、名前が宣言範囲内にあり、1〜3件の伝送種別と各サービス一覧が記述子内に収まる場合に採用する。TS情報が不正でも、境界が確定した後続のサービス一覧は処理する。音声記述子は第2言語まで含めた固定欄の長さを検査したうえで、名称の開始位置を決める。映像・音声記述子の固定値が受信規定外なら、その記述子だけを診断して後続の正常な値を使う。二言語音声の固定部不足はEITセクションの構造異常として公開候補から外す。短形式・長形式に適用する基準は共通の記述子パーサーが送出元ONIDから選ぶ。

種別は現在のPATが示すTSとONIDに適用できる完成済み表から決める。NITとSDTの同版矛盾や外枠の不整合を確定値に使わない。NITの正しい一覧に対象局がいない場合はSDTで復活させず、種別が未確定の掲載局だけSDTで補完する。地上では有効なサービス一覧が欠落または不正の場合も種別を保留し、正常に受信したTS属性は保持する。地上NITの第2ループは先頭TS項だけを採用する。SDT-otherは他TSの補完に使う。公開する局のSMD・名称・キー・部分受信は種別の検索に使う適用可能な完成NITと同じ表から選ぶ。現在TSの局が完成SDT actualに不在なら登録を保留する。同じ版の送出フラグが矛盾した局はEITの非送出を確定しない。BS・110度CSではp/fとscheduleの送出ビットを比較し、地上専用の層別ビットは確定を妨げない。同じ表・版・局で規定内の種別が食い違った場合、その表の種別は未確定とする。部分受信記述子による局判定は地上波でのみ使う。既知の衛星ONID、衛星を示すシステム管理記述子、衛星配送記述子のいずれかがあるTSの部分受信指定は採用しない。完成表の同版内でSMDが衛星を示す場合は網全体に、衛星配送記述子がある場合は対象TSに適用し、先に受信した部分受信指定も失効させる。部分受信欄への記載と、現行のサービス一覧への掲載は独立して判断する。種別検査には、地上の [TR-B14 6.5-E1 表30-4-3-3・30-4-3-4](https://www.arib.or.jp/english/html/overview/doc/8-TR-B14v6_5-4p5-E1.pdf#page=281) と [表31-33](https://www.arib.or.jp/english/html/overview/doc/8-TR-B14v6_5-4p5-E1.pdf#page=317)、衛星の [TR-B15 4.6-E1 表31-16・31-17](https://www.arib.or.jp/english/html/overview/doc/8-TR-B15v4_6-2p4-E1.pdf#page=248) と [表31-56](https://www.arib.or.jp/english/html/overview/doc/8-TR-B15v4_6-2p4-E1.pdf#page=278) を照合する。両媒体の共通値は `0x01`、`0x02`、`0xA1`〜`0xA4`、`0xAA`、`0xC0` とする。`0xA8` は表31-16に記載のある衛星の受信済みデータとの互換のため受ける。完成NITのSMDとTSの配送記述子で衛星が判明するまで `0xA8` の候補を保持し、地上では公開せず共通種別の一致判定にも使わない。SDTの名称・復号診断も同じ媒体判定を使う。媒体確認前の衛星用の名称は現行SDTに属する候補として保持し、適用可能な完成NITで衛星と確定した場合に公開する。掲出の受信表にない値の互換許容は設けない。現行日本語原文との版差は未確認。

`extended_event_descriptor` は同一event内で `ISO_639_language_code` ごとに独立したdescriptor setとして扱う。各language setについてだけ、全fragmentの`last_descriptor_number`が一致し、`descriptor_number`が0から`last_descriptor_number`まで重複なく連続して揃うことをcomplete条件とする。異なるlanguage set間で同じ`descriptor_number`が存在しても重複とみなさず、一方のlanguage setの欠番・重複・`last_descriptor_number`不一致によって、独立してcompleteな別language setをinvalidにしない。completeなlanguage setは`descriptor_number`順に処理する。[TR-B15 第4編 表32-3・§32.1.2.1.1–3](https://www.arib.or.jp/english/html/overview/doc/8-TR-B15v4_6-2p4-E1.pdf#page=337) と [TR-B14 第4編 表31-89および直後の運用規定](https://www.arib.or.jp/english/html/overview/doc/8-TR-B14v6_5-4p5-E1.pdf#page=368) に従い、1記述子に1項目、同じ項目は連番2記述子までとする。項目名は16バイト・標準8文字分、`item_char` は記述子ごとにBS・110度CSが200バイト、地上が220バイトまでを復号に使う。本文は地上では連結後の合計200文字分、BS・110度CSでは記述子ごとに100文字分、連結後200文字分までとする。衛星では記述子境界で文字幅の残りだけを更新する。表示上限を超えた符号も次の符号位置と指示・呼出状態を確定するために読み、表示や診断には含めない。BS・110度CSはEITの送出元の`original_network_id`で識別する。2番目の記述子で`item_description_length == 0`を受けた場合は、上限内の`item_char`をバイト単位で連結し、指示・呼出状態を継承した1つの文字列として復号する。上限で切れた未完の符号は省き、実際に途切れた符号は厳密復号エラーにする。続きが正常なバイト境界で始まる場合は、既存の指示・呼出状態で復号を続ける。失敗した符号の開始が属する記述子の番号と受信バイトを診断に残す。欄・符号の位置は記述子ループ先頭、文字復号診断の相対位置は連結本文先頭を基準とする。別項目・別言語は所定の初期状態から復号する。未使用欄`text_char`は長さと記述子境界だけを検査する。項目や番号列の異常で言語が判明している場合はその言語の不完全記録を残し、正常な別言語・別番組の公開を維持する。記述子のバイト境界やセクションの破損は従来の構造異常として扱う。字幕/文字スーパーPES、caption management/statement data、字幕本文、DRCS/外字レンダリング、組版制御、BMLは本crateの対象外であり、caption runtime境界は`../tis/DESIGN_JA.md`を正とする。


## ARIB 文字列 decoder 入力境界と TvProvider 連携境界

ARIB SI/EPG文字デコードの仕様固定に使う入力形態は、実波 TS ファイルを必須形式にせず、descriptor byte array / section builder を主入力とする。対象は SDT サービス名、EIT short_event、extended_event fragment、長形式イベント項目、component、audio_component、series、従来8単位符号のunsupported escape、truncated text、replacement 診断である。APR / SP / MSZ / NSZは正常系回帰試験に含め、APRの改行、SPの空白、MSZ→NSZの文字サイズ状態遷移、およびMSZ適用対象外入力のstrict/lossy境界を確認する。XCSの回帰試験では、割当済みの `2e 21` に続く代替を読み飛ばして「俱人」とし、未割当の `24 7c` に続く代替を置換復号で「ALT人」とする。後者は診断1件、replacement_count=0で、厳密復号はエラーとする。代替列を含む入力と同じ本文を直書きした入力で、APRと表示幅の打ち切りも照合する。切り詰めまたは構文不正のCSI/XCSはstrict APIで失敗し、lossy APIではoffset・理由付き診断と置換になることを確認する。extended_eventについては、言語別complete set、通常fieldの初期化、連続するdescriptorで`item_description_length == 0`となる規定継続時の状態継承と2バイト文字・ESCの分割、継続条件外でstateを持ち越さないこと、継続元のない長さ0の項目を正常項目へ採用せず、言語と記述子番号を診断に残すことを入力契約と試験対象に含める。別coding systemの入力試験を追加する場合は、対象放送方式のSI運用profileが当該fieldについてそのcoding systemを許可・signalingすることを先に設計契約へ固定し、汎用STD-B24 capabilityだけを根拠に試験対象へ加えない。

Rust descriptorモデルからKotlin/TvProviderへ渡す通常境界は、`ProgramProviderDataV1` とTvProvider投影に必要な構造化DTOだけにする。series候補はRustのbulk snapshotからJNI construction境界で`List<AribSeries>`として直接構築し、TvProvider writerはそのtyped factだけを投影判断へ使用する。provider-data保存用のcanonical JSON文字列を標準列投影の入力として再解釈しない。Rust snapshotからJVM typed objectを構築できない場合は正常なfactなしへ丸めず、JNI/SI境界のtyped failureとして当該publicationを停止する。Kotlin側に候補fieldの第二validatorを置かない。旧来の `eventGroupText`、`freeCaText`、`seriesName` のような表示用flatフィールドは通常境界では使わず、放送factは本書のprovider-data schemaに従って構造化する。title / description / long descriptionその他の標準列や一般UI本文への最終投影は `ARIB_SI_EPG_TvProvider投影方針.md` をSSOTとし、本crateでは具体列への採否を再掲しない。

設計書は現行仕様中心にし、過去の経緯は CHANGELOG.md に分離する。


## Android レーティングドメイン境界

`arib_si_engine_rs` はARIB `parental_rating_descriptor` の構造化解析結果だけをSSOTとする。Android ratingへの値写像とTvProvider列投影は `ARIB_SI_EPG_TvProvider投影方針.md`、現在番組のblockingへそのratingを使用するruntime処理は `../tis/DESIGN_JA.md` を正とする。

Rust 側に `com.android.tv` や `ISDB_<age>` の Android domain 決定文字列を持ち込んではならない。Rust は `country_code`, `raw_rating_byte`, `parse_status`, `raw_descriptor_bytes` を保持し、年齢値やAndroid ratingを別stateとして保存せず投影時に導出する。

## provider-data / 診断情報 Rust SSOT

### provider-data 受け渡し境界（推奨案A）

TIS が JNI へ渡す JSON は、保存形式ではなく Rust serde 型へ値を渡すための受け渡し用形式である。受け渡し用形式の型、必須項目、欠落時の扱い、旧形式拒否、値域検査は Rust 側の serde 型を正とする。

Rust provider-data builder は、受け渡し用 JSON を serde 型へ読み込み、必須項目、型、値域、旧形式混入を検査する。検査に通った入力だけから、保存用 JSON、識別子、切り詰め診断を生成する。

Program requestの変換・検証で不変条件に違反した場合は、既存の `PROGRAM_REQUEST_INVALID` と失敗envelopeを維持し、`errorMessage` の末尾へ最初に失敗した条件の固定識別子を追加する。正規JSONの変換エラーと変換後の意味検証を対象にし、検証条件は保存データの検証と共通のRust実装に置く。シリーズ候補の意味検証にも同じシリーズ条件の識別子を使う。入力値や放送本文・生データを識別子に含めない。入力受理条件、保存形式、保存済みBLOBに固有の失敗、Kotlinへの戻り値構造は変更しない。

保存用 JSON の schema、正規化、識別子抽出、サイズ上限処理は Rust が単独で所有する。TIS は保存用 JSON を直接生成してはならない。ただしこの所有は保存表現の機械的SSOTに限り、TIS/product policyの算出責務を意味しない。

受け渡し用形式の schema 名は `maleicacid.tv.programRequest` / `maleicacid.tv.channelRequest` とし、保存用 schema 名 `maleicacid.tv.program` / `maleicacid.tv.channel` と分離する。

受け渡し用形式と保存用形式は別物である。受け渡し用形式を `Programs.COLUMN_INTERNAL_PROVIDER_DATA` / `Channels.COLUMN_INTERNAL_PROVIDER_DATA` に保存してはならない。

required field 欠落時に `0`、`false`、`jpn`、`UNKNOWN`、空文字で補完して provider-data を成立させてはならない。r50 以前の `;` 区切り形式、旧 flat provider-data、旧 provider-data 断片は受け渡し用形式としても保存用形式としても拒否する。

`DescriptorDiagnosticV1` は Rust が生成した正規 JSON を正とする。TIS から戻ってくる場合も、TIS が項目単位で再構築した JSON ではなく、Rust が生成した正規 JSON を透過保持したものだけを受ける。

`arib_si_engine_rs` は SI/EIT 意味解析に加えて、TvProvider `internal_provider_data` JSON v1 の構造SSOTを持つ。実装上は `provider_data` module に Rust `serde` struct を置き、JSON canonical encode、正規化、安定キー抽出をこの module に閉じる。

Programs / Channels のprovider-dataには、放送由来の意味事実だけを保存する。CASについて保存してよいのはCA descriptor/free_CA_mode等から導出した「CASを要する信号が存在するか」とその根拠・parse状態であり、`unsupportedCas`、`clearLivePlaybackSupported`、`channelRegistrationReady`、`epgPublishable`、`publishStateSource`のような現在の製品能力・TIF判断を保存しない。保存済みprovider-dataをcurrent policyのfallback sourceにしない。現在のchannel登録、EPG公開、CAS対応、ライブ再生可否はTISがcurrent `ServiceSemanticFacts`とcurrent product capabilityから決定する。

CAS根拠は独立したtop-level `casFacts` containerへ保存し、既存closed `cas` DTOのfieldを増やさない。Rustの `CasFactsV1` とそのvalidationをProgram/Channel共通の形式正本とし、PMT PID、`OK / PMT_UNRESOLVED / CA_UNRESOLVED`の解析状態、SDT由来free_CA_mode、program/ES scopeごとのCA system ID・CA PID・ES PID・raw descriptorを保持する。`requiresCas`は前述のES単位の実効CA判定を正とし、raw CA descriptorの有無とは同一視しない。保存形式には全ESの一覧がないため、保存側はPROGRAM指定が全ESで上書きされているかを再計算せず、算出済みの意味factを保持する。形式検証では、`requiresCas=true`なのに非0x1FFFのCA PIDが一つもない場合、および`requiresCas=false`なのにES scopeに非0x1FFFのCA PIDがある場合を拒否する。PROGRAM ECMが全ESの非スクランブル指定で無効になった場合やESが存在しない場合は、raw記述子を残したまま`requiresCas=false`を保存できる。free_CA_modeだけからCAS方式や実スクランブル状態を推測しない。Program provider-dataでは旧保存値の`casFacts`欠落/nullをnormalizeして救済しない。Channel旧保存値のdecodeについてだけ、Channel更新互換契約に従って根拠が無い場合の`casFacts=null`を許し、根拠や解析成功を捏造しない。現行Channelとp/f actual（0x4e）のProgram build requestでは、`casFactsCanonicalJson`の欠落・nullを拒否する。登録済み局のp/f other（0x4f）とschedule actual/other（0x50–0x6f）は対象サービスのPMTより先に届く場合がある。これらのProgram build requestで根拠が欠落またはnullかつ`requiresCas=false`なら、`parseStatus=PMT_UNRESOLVED`、PMT PID・SDT free_CA_modeはnull、記述子は空で保存する。受信したCAS根拠を優先し、不正JSON、書式不正、根拠とrequiresCasの矛盾、および根拠なしの`requiresCas=true`はtyped failureにする。この放送fact containerはRustのServiceSemanticFactsからcanonical JSONとして生成し、Kotlinは同じ文字列をpublication requestへ透過保持する。現在の登録・公開・再生判断はcurrent snapshotを使い、保存済みcasFactsをfallbackへ使わない。CAS事実は32 KiB切詰め時の保護対象である。

provider-data 全体は canonical UTF-8で16 KiBを目安上限、32 KiBを絶対上限とする。絶対上限を超える場合は、各操作後にcanonical encodeし直してサイズを測りながら、`diagnostics.rawProviderDataExtensions`、`diagnostics.descriptorFacts.unknownDescriptors`、`diagnostics.descriptorFacts.parentalRatingDescriptors`、`diagnostics.descriptorDiagnostics`、`extendedItems`の順に配列末尾から要素を除く。次に`extendedTexts[].text`、`shortEvents[].text / title`、`diagnostics.parserDiagnostics[].message`、`genres[].aribName`、`series.name`、`linkage[].privateDataPrefixHex`、`components.video[].sourceDescriptor / profileLevel / aspect / scan / resolution`、`components.audio[].sourceDescriptor / samplingInfo / channelConfiguration`の順に長文を短縮する。各配列は末尾要素から、同一要素内は記載フィールド順とする。1回の短縮は現在のcanonical byte超過量だけ末尾を除き、UTF-8 scalar境界まで切り下げる。parser messageは少なくとも1 scalar、hex prefixは偶数桁を保持する。各操作後に切詰め診断を含めて再encodeし、上限内になった時点で終了する。`shortEvents` / `extendedTexts`の言語候補そのものを削除して1言語へ縮約しない。それでも32 KiB以下にならない場合はprovider-data生成を失敗させ、識別子、時刻、CAS意味事実、レーティングraw値を欠落させた結果を保存しない。切り詰めた結果には`PROVIDER_DATA_TRUNCATED`、種類別dropped count、短縮前後のbyte数を必ず保存する。この診断自体を加えた後にも再度32 KiB以下であることを検証する。

TIS Kotlin は provider-data schema を定義しない。TIS は Rust JNI が返す JSON bytes を `Programs.COLUMN_INTERNAL_PROVIDER_DATA` へ保存し、標準列用の値だけを `ARIB_SI_EPG_TvProvider投影方針.md` に従って `ContentValues` へ詰める。

### Rust struct SSOT

少なくとも以下の struct を Rust 側で定義し、Kotlin 側に同名 schema を二重定義しない。

```rust
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramProviderDataV1 {
    pub schema: String,                  // "maleicacid.tv.program"
    pub schema_version: u32,             // 1
    pub program_key: ProgramKeyV1,
    pub timing: ProgramTimingV1,
    pub source: ProgramSourceV1,
    pub cas: CasSemanticStateV1,
    pub cas_facts: Option<CasFactsV1>,
    pub ratings: Vec<RatingV1>,
    pub genres: Vec<GenreV1>,
    pub series: Option<SeriesV1>,
    pub event_groups: Vec<EventGroupV1>,
    pub linkage: Vec<LinkageV1>,
    pub free_ca_mode: Option<FreeCaModeV1>,
    pub short_events: Vec<ShortEventV1>,
    pub extended_texts: Vec<ExtendedTextV1>,
    pub extended_items: Vec<ExtendedItemV1>,
    pub components: ComponentsV1,
    pub diagnostics: DiagnosticsV1,
}

#[derive(Serialize, Deserialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ProgramKeyV1 {
    pub kind: String,
    pub original_network_id: u16,
    pub transport_stream_id: u16,
    pub service_id: u16,
    pub event_id: u16,
}
```

`ProgramKeyV1.kind` は `arib-event-v1` とする。`ProgramKeyV1` に start/end/duration を入れてはならない。

`ProgramTimingV1` は `startUtcMillis` と `durationMillis` だけをcanonical保存し、終了時刻はchecked additionで導出する。現行Program保存形式に`endUtcMillis`を重複保持しない。旧形式の`endUtcMillis`をmigration入力として受理しない。

### JSON 表現規則

JSON は正規表現ではなく、Rust `serde` / Rust validation / Kotlin JSON parser によって読み書き・検証する。`ProgramProviderDataV1` の canonical JSON では、任意の単一オブジェクトは値が無い場合 `null`、繰り返し要素は空の場合 `[]`、常設containerは空でもオブジェクトとして出力する。具体的には、`series`、`freeCaMode` は未取得時 `null`、`ratings`、`genres`、`eventGroups`、`linkage`、`shortEvents`、`extendedTexts`、`extendedItems` は未取得時 `[]`、`components` は常にオブジェクトとし、内部の `video`、`audio`、`subtitle`、`data` は空でも `[]` とする。runtimeで選択したmain `audio` / `video`要約をtop-levelへ保存しない。

Rust serde型とvalidationはcanonical出力を検証し、`shortEvents`と`extendedTexts`を必須配列とする。現行Program保存形式では両配列を必ず出力し、欠落を空配列として補完しない。旧入力のschema不適合を正規化成功へ変換する互換処理を設けない。必須識別子や未知nested値も補完しない。

未知のtop-level keyを読み込んだ場合は、無言で破棄せず`diagnostics.rawProviderDataExtensions[]`へ正規化する。version 1のnested DTOはclosedとし、未知nested keyはschema不一致として拒否する。これによりbuilder requestはstrict DTOへ1回だけdeserializeでき、`Value`走査による第二validatorを持たない。nested構造を拡張する場合はschema versionを更新する。`JSONObject` の手書き構築や文字列連結によるcanonical JSON生成を禁止する。

`series` は series_id、repeat_label、program_pattern、expire_date_valid、expire_date、episode_number、last_episode_number、series_name、parse_status を保持する。series name は番組表 title を置換する値ではない。

`eventGroups` は `event_group_descriptor` の構造保存先である。`groupType`はraw 4-bit値を保持し、先頭の`event_count` loopは`events[]`として`serviceId` / `eventId`だけを保存する。`groupType=0x4/0x5`の追加loopだけを`otherNetworkEvents[]`としてONID / TSID / serviceId / eventId付きで保存し、この場合`privateDataHex`は空とする。それ以外のgroup typeでは`otherNetworkEvents`を空にして残余byteを`privateDataHex`へ保存する。`shared` / `relay` / `movement`のような派生`kind`は`groupType`からruntimeで必要時に導出し、canonical JSONへ重複保存しない。

`linkage` は `linkage_descriptor` の transport_stream_id、original_network_id、service_id、linkage_type、private_data_prefix、parse_status を保持する。現行仕様では標準列、一般 UI、予約追従へ接続しない。

`freeCaMode` は EIT `free_CA_mode` の raw 値、scrambled 投影用 boolean、parse_status を保持する。CAS権利状態、カード状態、CAS HAL状態と混同しない。

PMT / 音声コンポーネントdescriptor から取得できるISO639言語は、対応する`components.audio[]`要素の`language`と`secondLanguage`だけに保持する。標準列向けの言語一覧はこの構造から投影し、top-levelへ複製しない。取得不能時に推測値を入れない。

`genres` はARIB content descriptorのlevel1、level2、user_nibble、ARIB表示名、parse_statusだけを保持する。Android genreへの写像は `ARIB_SI_EPG_TvProvider投影方針.md` を正とし、その投影結果やunmapped理由を本crateのprovider-dataへ保存しない。

`ratings` はparental_rating_descriptorのcountry_code、raw_rating_byte、parse_statusだけを保持する。Android ratingへの導出・未対応値の扱いは `ARIB_SI_EPG_TvProvider投影方針.md` を正とし、`supported`や`mappedTvContentRating`等の投影結果をprovider-dataへ保存しない。

`components.video[]` は ES PID、stream_type、component_tag、component_type、codec signaling、解像度、走査方式、aspect、profile / level、根拠 descriptor を ES/component単位で保持する。`components.audio[]` は ES PID、stream_type、component_tag、component_type、codec signaling、primary/secondary ISO639 language、channel configuration、sampling info、根拠 descriptor を ES/component単位で保持する。EIT の component descriptor 事実に対応する PMT component_tag が無い場合も descriptor 事実は保持し、PMT からだけ確定できる ES PID / stream_type / codec は `null` とする。PAT 等の sentinel PIDや推測値を入れない。`components.subtitle[]` は ES PID、component_tag、data_component_id、PMT Data Component Descriptorから得たDMF/Timing/service-kind fact、parse_statusを保持し、Android/TIS runtimeの`trackId`を保持しない。caption management data由来ISO639 languageはPES runtime factであり、本crateがgeneric PMT ISO639 descriptorから代用・捏造してprovider-dataへ保存しない。現行v1の`components.subtitle[].language`は互換用の予約欄として必須の`null`だけを受理し、文字列入力をbuilder・key抽出の共通validationで拒否する。PES runtimeで得たlanguage setを永続provider-dataへ戻す場合は別の明示的なpublication input契約を先に設計する。`components.data[]` はデータcomponentのメタデータを保持するが、BML / data broadcast実行状態やUI状態は保持しない。

codec metadataの認識はライブviewable / playable対応宣言を意味しない。`ProgramProviderDataV1.components.video[]` / `components.audio[]` にrelease固有またはruntime capability判定の `r51PlaybackSupported` / `liveViewableClaim` を保存せず、再生可否とtrack選択はTIS runtimeの製品policyとdecoder capability判定に閉じる。

現在の公開可否・再生能力・登録可否の診断はTISの実行中診断に閉じ、永続化しない。現行Program保存形式の`diagnostics.publishDiagnostics`は必須空配列とし、builder requestの非空配列を拒否する。旧releaseの非空値を読取り正規化やkey抽出で受理しない。放送構文の診断は既存のdescriptor/parser診断の型に従う。

### DescriptorDiagnosticV1

Descriptor診断情報は Rust が生成し、Kotlin はその JSONオブジェクトを別 schema に変換してはならない。`DescriptorDiagnosticV1` は `ProgramProviderDataV1.diagnostics.descriptorDiagnostics[]` の要素 schema であり、provider-data 全体の schema ではない。TvProvider `internal_provider_data` 全体の唯一の schema は `ProgramProviderDataV1` とする。

```rust
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DescriptorDiagnosticV1 {
    pub schema: String,
    pub schema_version: u32,
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub scope: SectionScopeV1,
    pub descriptor: DescriptorScopeV1,
    pub message: String,
}
```

`SectionScopeV1` は PID、table_id、table_id_extension、version、section_number、ONID、TSID、service_id、event_id を持てる構造とする。unknown numeric を `-1` へ潰さず、`Option`、`null`、または key omission とする。version 1のnested DTO閉鎖規則を適用し、Rust serde型で未知keyを拒否する（`deny_unknown_fields`）。未知scope keyをtop-level extensionへ移動したり黙って破棄したりしない。将来scopeを拡張する場合はschema versionを更新する。

`DescriptorScopeV1` は tag、name、offset、declared_length、actual_remaining_length、parse_status、raw_prefix_hex を持つ。`raw_prefix_hex` は最大64 bytes相当までとする。Rust serde型では tag、offset、declaredLength、actualRemainingLength、parseStatus、rawPrefixHex を必須最小フィールドとする。name は未知 descriptor で決定できないため任意フィールドとし、parseStatus は診断分類の根拠であるため必須フィールドとする。

### canonical JSON

canonical JSON は Rust `serde_json` で生成し、struct フィールド順序と`BTreeMap`により出力順序を固定する。これは保存bytesの決定性、32 KiB上限制御、回帰試験データとのbyte比較のために必要である。TvProviderへの書込み抑止はTISが最終保存値を既存行と比較して判定し、provider-dataはbytesで比較する。Rustでは同一内容判定用のSHA-256値を生成・返却・保存しない。provider-dataの暗号学的署名、MAC、真正性、送信者認証、改ざん防止も要件としない。

### Runtime identity / collection generation の枯渇契約

parserの `sections_seen` はingest順序と表の取得開始を識別するruntime identityであり、`saturating_add`による最大値固定やwrap/reuseを行わない。checked incrementに失敗した時点で当該parserをidentity-exhaustedへ不可逆にfenceし、collection semantic facts / broadcast clockを破棄して以後のingestを `STATUS_INTERNAL_ERROR` とする。snapshot取得は空collectionを返さず `NativeSiException(reason=IDENTITY_EXHAUSTED)` として失敗する。

JNI parser handleはprocess-local live object identityである。handle空間の末尾に達した場合は正数空間を巡回してよいが、registry内のlive handleとの衝突検査を必須とし、既存parserを上書きしない。空きhandleを得られない場合はcreateを失敗させる。parser handle、collection generation、ingest sequenceの再利用可否を相互に混同しない。

### JNI boundary

#### 実行失敗と正常な空値の区別

文字列を返すJNI入口では、放送上の事実の欠落・有効な空文字と、JNIや解析器の実行失敗を区別する。provider-dataの構築の失敗は、`ProviderDataResult`の失敗形式で表す。それ以外のスナップショット取得、キー抽出、チャンネル情報の復号、ARIB文字列の復号、コーデック構成解析の実行失敗は、`NativeSiException`を送出する。正常なスナップショットは本書のスキーマに従う。キー欠落を表す空文字、空の文字入力に対する正常結果、コーデック解析の`Pending / Invalid / Ready`は、JNIの実行失敗とは区別する。

`NativeSiException`は表示用メッセージと独立した`NativeSiFailureReason`を持つ。失敗理由は次表の識別子に対応し、表示用メッセージを分類に使用しない。

| reason | 対象 |
|---|---|
| `MODULE_ABNORMAL` | 汚染検出後のSIモジュール利用 |
| `REGISTRY_POISONED` | 解析器登録表のロック汚染 |
| `PARSER_POISONED` | 解析器状態のロック汚染 |
| `INVALID_HANDLE` | 存在しない解析器handle |
| `IDENTITY_EXHAUSTED` | parserのcollection generationまたはingest sequenceが枯渇し、当該parserをfail-closedにした状態 |
| `JNI_INPUT` | Java文字列・配列の取得や変換の失敗 |
| `JNI_OUTPUT` | Java結果の生成失敗、例外なしの不正なnull戻り値 |

SI内部のロックを保持した状態で、Java VMへの結果生成・例外送出を行わない。ロック汚染はモジュール異常状態と汚染回数へ反映し、正常な空のスナップショットへ置き換えない。具体的なロック取得・解放順序とJNI補助関数の使用規則は、`CODE_CONVENTION.md`を正とする。

Java VMが例外を保持している場合（メモリー不足など）は、その例外を消去・置換しない。例外の構築自体に失敗した場合も正常な空値を返さない。例外を伴わないnull戻り値は`JNI_OUTPUT`の失敗として扱い、正常値として受理しない。例外構築の失敗理由は元の失敗と併記する。Kotlin側の宣言と受取補助関数の使用規則は、`../tis/CODE_CONVENTION.md`を正とする。

入力配列の長さ上限超過とコーデック構文不正は`Invalid`、JNI配列取得失敗は`JNI_INPUT`とする。provider-dataの内容不正・キー不在は、本書の各APIで定義する結果として表す。JNI変換に失敗した入力を空配列として解析しない。

Rust は少なくとも以下の JNI API 相当を提供する。

```text
buildProgramProviderData(requestJson, existing: bytes?) -> ProviderDataResult
extractProgramKey(rawBytes) -> ProgramKeyResult?
buildChannelProviderData(inputJson) -> ProviderDataResult
decodeChannelProviderData(rawBytes) -> ChannelProviderDataResult?
```

Program key抽出は現行形式に適合する保存値を対象とする。旧release schemaのmigration、互換decode、field補完をこのAPIへ追加してはならない。形式不適合行を置き換える条件は `../tis/DESIGN_JA.md` のEIT公開契約を正とする。

`decodeChannelProviderData()` は UTF-8、JSON、schema を Rust 側で検証し、canonical bytes、schema version、型付き `ServiceKey`、型付き `ChannelTune`、放送由来の`requiresCas`を返す。現行のString JNI surfaceではこれらを単一JSON result envelopeで返し、TAB区切り・hexという第二wire protocolを設けない。Kotlinが解釈するのはこのresult envelopeだけで、保存済みchannel provider-dataの検証・修復・canonical化はRustに閉じる。`ChannelTune` は `deliverySystem`、`frequencyHz`、`streamIdType`、`streamId`、`physicalChannel`、`satelliteBand`、`remoteControlKeyId` を持ち、`inputId`、表示名、backend名、driver名、driver固有slotを含めない。TV input ownershipはTvProvider channel rowのrequired `TvContract.Channels.COLUMN_INPUT_ID`をSSOTとし、Kotlin/TISはprovider-data decode前にrowのinputIdがcurrent TIS inputIdと一致することを検証する。

`inputJson` は Rust builder への入力 DTO であり、TvProvider 保存 schema ではない。Rustは最終provider-data bytes、schema version、切り詰め結果、診断件数を返す。`ProviderDataResult`に`signature`または`contentDigest`フィールドを設けない。

`ProviderDataResult`のJNI result envelopeは次のclosed field集合を正本とする。`bytes`はJNI上ではcanonical JSON UTF-8を保持するJSON stringであり、Kotlin facadeが`ByteArray`へ変換する。

```text
ProviderDataResult {
  success: Boolean,
  bytes: String,
  schemaVersion: Int,
  truncated: Boolean,
  diagnosticsDroppedCount: Int,
  descriptionMerge?: ProgramDescriptionFacts,
  errorCode: String,
  errorMessage: String
}
```

要求の `updateOnlyExtended` が真の詳細だけの後着更新では、今回受信した言語の拡張本文・項目を置き換え、受信していない言語は既存BLOBから保持する。`providerDataDetailDrops` は詳細が不足している言語を示す。空の内訳は過去の更新で失われた内容が残っていることを示し、件数・バイト数は今回の切り詰めからだけ記録する。旧v1の集計は標準列を保持できる場合に限り保持判断に用いる。

要求の `retainMissingShortEvents` が真で短形式候補を未受信の場合は、同一放送回の既存BLOBの短形式候補を元の順で保持する。この指定はTISが既存の番組名・概要列を維持する部分更新で行う。

拡張記述子番号は一つの言語内の断片連結に使う。同じ放送回でも版をまたぐ項目の同一性は保証されないため、番組更新の原子単位は一言語の完全な詳細集合とする。受信が不完全ならその言語の直前の集合を保持し、初回に限り取得済みの正常な下位候補を利用できる。不明な言語が残る観測は言語一覧を確定できないため、未掲載の更新には使わない。同じ観測に含まれる完全な既知言語は、既存の言語別更新条件で採用する。

| 確定点 | 条件 | 更新契約 |
|---|---|---|
| SI受理 | 同一放送回・送出系列の拡張表。同時受信または分割受信 | 各収集でEIT解析器がサブテーブルの版を受理する。掲載周期は版番号とは独立に比較する |
| 記述子解析 | 欠落・重複・文字復号失敗・不明な言語 | Rustが不完全な言語、または言語を特定できない不完全性を型付きの事実として返す |
| Android公開・観測の対応付け | 公開する番組行と同じ放送回を受信 | TISが番組行を選び、詳細記述子の全候補と安全な表完成の証拠を渡す。番組を含まない空表は、受信した基本表と詳細表の掲載初日を照合できる場合だけ対象放送回の観測に含める |
| Rustの候補選択・統合 | 同一系列で言語の掲載を確認 | その言語の確定事実と候補の掲載周期を照合し、採用する本文と項目を一括置換する。新周期でも部分表の欠落や復号不能は、既存の確定事実を上書きしない |
| Rustの候補選択・統合 | 同系列の正常な完全表で言語または対象放送回の未掲載を確認 | 最後の確定事実より古くない観測で旧集合を削除する。基本表由来の詳細は、今回の候補と保存済みの値の双方に同じ未掲載の判断を適用する。未受信や表示候補の不採用では削除しない |
| 永続化 | 基本のみ・詳細のみ・同時更新・旧v1 | 同じ放送回の更新結果をBLOBと標準列に共通して使う。出所不明の旧行でも、不完全な言語は維持し、他の完全な言語は更新する |

TvProviderへの公開が収集をまたぐ場合、5 bit版番号、Filter読み取り順、解析順から放送内容の新旧を推定しない。同一放送回・送出系列では、言語ごとに最後に確定した掲載または未掲載を基準にする。表示中の詳細の出所が他系列に移っても、到着した系列自身の確定事実で旧周期の候補を除外する。比較可能な周期でより新しい正常な観測が遅着した場合も反映する。同じ周期の部分表は既存の確定情報を覆さない。独立収集から届く同周期の完全表は受理でき、一時的な表示の差は次の正常な完全取得で収束させる。この方針は番組の詳細に適用する。p/fの番組行優先、部分収集時の番組行の削除禁止、視聴制限の判定は既存の公開規則に従う。

採用済み詳細の言語別送出元と、完全表で確認した送出系列の掲載周期・取り下げ対象外の言語を既存v1の `scheduleDetailSources` に保存する。PIDとtable_idは送出系列の照合に、section番号は掲載周期の算出に使う。言語別送出元はp/f再送で取得済み詳細を保ち、同系列の明示的な取り下げだけを反映するために必要となる。系列別の記録には観測済みまたは復号不能で未掲載と断定できない言語を保存し、初回が空集合や他言語だけでも旧周期・部分表・p/fの再送による再掲載を防ぐ。復号不能だった言語に限り、最後に掲載または未掲載を確定した掲載周期を系列別の記録に添える。その言語を正常に判断できる完全表を受けたら、系列別の通常の記録に戻る。記録の寿命は同じ放送回のキャッシュ行と一致し、収集順の採番や版番号は保持しない。BLOBから全項目を省いた言語も、言語別の欠落診断を使って取り下げの対象に含める。v1の短形式が示す表示言語も同じ判断を適用し、未掲載が確定した場合は標準列だけに残った旧詳細を引き継がない。本文群と項目群をそれぞれ既知の拡張scheduleの掲載周期順に並べ、同順位または拡張scheduleの出所がない言語同士は言語コード順に並べる。短形式の言語は引き続き優先する。同じ言語内の項目順は維持する。公開済みbaseのv1行は行の送出元が示す一つの放送イベントとして再利用する。未公開の中間版が異なる出所の詳細を混在させた行に対する復元は適用しない。

番組の詳細がある場合や既存行の詳細を統合した場合、`descriptionMerge` は現在の表示言語候補、切詰め前の拡張本文・項目と補足を返す。同じ表示言語の更新が確定せず、保存BLOBに不足がある場合は、既存の長文列全体を維持するよう通知する。対象言語の訂正・取り下げまたは表示言語の変更が確定した時点で、構造化事実から長文列を再生成する。 公開済み旧v1では短形式の言語を優先し、短形式がなければ本文の日本語優先（次いで先頭本文）、本文がなければ先頭項目の選択を使う。本文が空でも切詰め前の言語を示せる。旧v1の集計診断から項目欠落の言語は断定できず、旧表示と同じ言語を未更新のまま使う場合は、項目・本文の一部が保存済みでも旧列全体を保持する。表示言語が変わる場合や同言語の正常な訂正・取り下げが確定した場合は構造化事実から再生成する。32 KiB境界で詳細が全欠落し、後着入力にも詳細や言語選択がない場合は、帰属不明の欠落として旧列を正常取得までそのまま保持する。旧列の文字列から意味や補足を復元しない。

build成功時は`success=true`、`bytes`を非空canonical JSON、`schemaVersion`を対象schema version、`truncated`と`diagnosticsDroppedCount`を実処理結果、`errorCode/errorMessage`を空文字とする。UTF-8/JSON/schema/値域/32 KiB上限などの失敗時は`success=false`、`bytes=""`、`truncated=false`、`diagnosticsDroppedCount=0`とし、安定した非空`errorCode`と診断用の非空`errorMessage`を返す。失敗を`{}`、成功形の空bytes、panic、JNI nullへ丸めない。Kotlinは`success=false`を保存可能データとして扱わず、`errorCode/errorMessage`をprovider書込み失敗診断へ渡す。field追加・削除・意味変更はJNI契約変更としてRust/Kotlin/設計を同時更新する。

`rawBytes` は任意バイナリではなく、既存 TvProvider に保存済みの JSON v1 UTF-8 バイト列を指す。JNI 呼び出し元は provider-data を `String` 化して渡してはならず、保存済み BLOB バイト列をそのまま渡す。互換上 TvProvider が文字列として返す場合も、呼び出し元は UTF-8 バイト列へ戻すだけに限定し、provider-data JSON を Kotlin 側で解釈・再構築しない。

Rust は `rawBytes` が invalid UTF-8 または malformed JSON の場合、通常実行経路では panic せず、key 抽出失敗またはchannel decode失敗へ落とす。provider-data bytesだけのdigest APIは設けない。TvProviderへの書込み抑止の正本は [TIS設計](../tis/DESIGN_JA.md) とし、Rust builderの責務はcanonical bytesの生成までとする。

### current-program 診断情報

TvProvider row idやprocess内のquery結果に依存する現在番組選択の診断情報は、`ProgramProviderDataV1`へ保存せず、provider-data identityとcanonical bytesの入力にも使わない。TISの状態保持方針は`../tis/DESIGN_JA.md`の「未使用の診断状態と試験専用関数」を正とする。Rust provider-data schema と JNI に `diagnostics.currentProgram` および `appendCurrentProgramDiagnostics()` を設けない。

### ChannelProviderDataV1

MMT/TLVのv2導入前のChannel provider-data の正形式は JSON v1 のみとし、schema は `maleicacid.tv.channel` / `schemaVersion=1` とする。型、保存項目、JSON field名、未知field受理可否、値域、cross-field不変条件はRustの `ChannelProviderDataV1` と関連serde型・validationを唯一の正本とし、`inputId`、表示名、TIS/product policyをprovider-dataへ重複定義しない。r50以前の `;` 区切りkey-value形式、旧flat provider-data、旧provider-data断片は読み取り互換入力としても残さない。Channel provider-data の top-level envelope は `schema="maleicacid.tv.channel"`, `schemaVersion=1`, `serviceKey`, `tune`, `cas`, `diagnostics` を持つ JSON v1 とする。`cas`は放送信号から導出した`requiresCas`等の意味事実だけを保持し、`unsupportedCas` / `clearLivePlaybackSupported`を持たない。`diagnostics`に`channelRegistrationReady` / `epgPublishable` / `publishStateSource`を保存しない。`tune` は `deliverySystem`、`frequencyHz`、`streamId`、`streamIdType`、`physicalChannel`、`satelliteBand`、`remoteControlKeyId` を持つ。`displayName`はprovider-dataへ保存せず、旧形式の互換入力としても受理しない。`inputId`は保存せず、TvProvider rowの`Channels.COLUMN_INPUT_ID`を唯一のSSOTとする。backend名、driver名、px4相対slot等のbackend固有値は永続channel tune identityへ保存しない。CS110 は `streamIdType="NONE"` とし、`streamId` は null とする。

### 旧 event field / indexed JNI の廃止

`arib_si_engine_rs` の SI event DTO は旧 `canonicalGenres` フィールドを出力しない。Rust parser は Android canonical genre を決定しないため、`nativeGetEventCanonicalGenre()`、`nativeGetEventCanonicalGenresJson()` は互換シンボルとしても残さない。provider-dataにも canonical genre 投影結果を保持しない。

`nativeGetEventCount()` と `nativeGetEvent*` indexed JNI getter 群は廃止する。EIT event の通常境界は、同一product buildで同時更新されるRust所有`BulkSnapshotDto`からcodegen生成Kotlin `BulkSnapshotDto` / nested DTOをJNIで直接構築し、`GeneratedSiSnapshotMapper.toDomainSnapshot()`でTIS側`NativeSiSnapshot`へ機械的に投影するtyped境界と、provider-data builder API のみとする。runtime境界をJSON文字列のversioned wire protocolとして固定せず、片側差し替え互換のためのJNIシンボル、旧DTO decoder、空配列返却、空文字返却、未使用Kotlin private external宣言をリリース物へ残してはならない。

### Rust serde SSOT / 回帰試験データ

現行仕様では provider-data の型、JSON field名、必須性、nullable条件、未知field受理可否、値域、cross-field不変条件、canonical encode、正規化、保存上限を Rust serde struct と Rust validation 実装だけで定義する。JSON Schemaファイルを別正本として保持しない。`arib_si_engine_rs/testdata/` と `tis/tests/assets/` のJSONは規範定義ではなく回帰試験ベクトルであり、Rustのtyped parse/build/key抽出/channel decode結果へ従う。Rust側とTIS側に同じfixtureを置く場合は、試験入力の同一性を保つためbyte一致を確認するが、fixture自体を正本とはしない。

### 現行実装との関係

文書上の正式schemaは本節を正とする。既存実装にflat JSON生成、`eventGroupText`、`freeCaText`、`seriesName`、`canonicalGenres`、indexed JNI getter、TIS runtime `trackId`、product capability field、selected main-track summaryなどの旧境界が残っている場合、それは実装未達であり完成済み仕様として扱わない。旧境界は互換経路として残さず削除する。本節は文書・schema・回帰試験データの整合を固定する。`provider_data.rs` は serde_json ベースの ProgramProviderDataV1 / ChannelProviderDataV1 構造を通常経路とし、canonical JSON生成と安定キー抽出をこの境界へ閉じる。既存のprovider-data `signature`フィールド/API、SHA-256計算、JSON断片のraw流用、flat event DTO、indexed JNI getterも実装未達として扱い、リリース物へ残してはならない。

## event_group_descriptor の provider-data 契約

`event_group_descriptor` はdescriptor単位に構造化変換し、provider-data JSON の `eventGroups` に保存する。各descriptorはraw `groupType`、先頭の `event_count` loopを表す `events[] { serviceId, eventId }`、`groupType=0x4/0x5` の追加loopを表す `otherNetworkEvents[] { originalNetworkId, transportStreamId, serviceId, eventId }`、その他のgroup typeの残余byteを表す `privateDataHex`、`parseStatus` を保持する。`groupType=0x4/0x5` では残余を8-byte単位のother-network entryとして完全に解釈できる場合だけ受理し `privateDataHex` は空、それ以外のgroup typeでは `otherNetworkEvents` は空とし残余byteを `privateDataHex` に損失なく保持する。現在transportのONID / TSIDを `events[]` に補完してはならず、存在しないONID / TSIDを0やnullで擬似的な同一item shapeへ押し込まない。`kind`は保存せず必要時に`groupType`から導出する。UI利用・予約追従その他のproduct policyはTIS/製品設計を正とし、本crateでは利用範囲を定義しない。

## series_descriptor の provider-data と標準列連携

`series_descriptor` は構造化変換し、`series_id`、episode number、last episode number、repeat label、program pattern、expire date、series name等の放送factをprovider-data JSONのseries構造へ保持する。どのfactをAndroid標準列へ投影するか、title等へ代用できるかは `ARIB_SI_EPG_TvProvider投影方針.md` を正とし、本crateでは定義しない。

## free_CA_mode / 音声言語 / 視聴年齢制限の構造化契約

EIT `free_CA_mode` の規範対象は、地上デジタルについて現行日本語TR-B14 6.13、BS/広帯域CSについて現行日本語TR-B15 8.9のうち製品scopeに適用されるCA運用規定とする。現時点の検証証拠は、ARIB公式英訳TR-B14 6.7-E1 Fascicle 5のconditional-access運用における`Non-scramble/Scramble`およびfree/pay判定の節と、ARIB公式英訳TR-B15 4.6-E1のCA運用における`Non-Scramble/Scramble`および`Free Program/Pay Program`の節である。これら取得可能な英訳では、`free_CA_mode`は無料/有料区分の判定に用い、componentの実スクランブル状態はTS packet headerの`transport_scrambling_control`で判定する別軸としている。この意味分離を本製品でも採用し、CAS権利状態、カード状態、CAS HAL状態とも混同しない。TIS は AOSP 契約に従う TvProvider 投影を `ARIB_SI_EPG_TvProvider投影方針.md` に従って行うが、`free_CA_mode` 単独から実 descramble の要否またはライブ再生可否を導出しない。なお現行日本語TR-B14 6.13 / TR-B15 8.9本文は本レビュー環境で未取得であり、上記英訳版から現行日本語原文までの当該規定差分は未証明なので、この英訳確認だけをもって6.13 / 8.9への完全適合確認済みとは扱わない。音声 ISO639 language は PMT / 音声コンポーネントdescriptor 等から取得できる値だけを保持し、取得不能時に推測しない。視聴年齢制限はARIB raw値とparse状態を意味データとして保持し、Androidへの対応可否・写像結果はTISに閉じる。

### TDT/TOT broadcast clock fact

PID `0x0014` の TDT (`table_id=0x70`) と TOT (`table_id=0x73`) は、いずれもSTD-B10のJST date/time fieldを同じtyped broadcast clock fact (`tableId / MJD / millisOfDay`)へ正規化してTISへ渡す。TDTは`section_length=5`のshort section、TOTはJST_time・descriptor loop・CRC_32を含むshort sectionとして構文を検証し、TOTはCRC_32一致後だけfactを更新する。local time offset descriptorはJST clock factそのものと混同せず、Timing=10のclock authorityに必要な現在JST date/timeだけをこのfactへ含める。受信monotonic時刻との相関、clock continuity/discontinuity generation、STM deadlineはTISのpresentation policyであり、本crateへ持ち込まない。

## PSI/SIのTable ID規則と意味解釈の責務

Tuner HALは汎用的なMPEG-TS sectionの伝送処理（ペイロード抽出、sectionの区切り、宣言長の検査、任意のCRC検査、フィルター照合、queueまたはFMQへの配送、伝送診断）だけを担当する。PAT、CAT、PMT、NIT、SDT、BAT、EIT、TDT、TOT、BIT、NBIT、LDT、CDT、PCAT、SDTT、AIT、AMTを含む表固有の意味解析、正規化、複数sectionの集約、意味オブジェクトの生成は`arib_si_engine_rs`とTISが担当し、Tuner HALへ戻さない。

TSの伝送構文、`table_id`別のsection長上限、CRCとraw配送条件、公開フィルター状態は`../TUNER_HAL_DESIGN_JA.md`の「セクションフィルターの条件幅とsection長上限」を正とする。本crateは、それらの条件を満たして上位から入力されたsectionについてだけ、次表の意味解釈を担当する。予約済み、未割り当て、私用、外部所有の`table_id`を型付き意味オブジェクトとして推測しない。

### 意味解釈の責務
| 対象 | 主なtable ID | 意味解釈の責務 | Tuner HALの処理 | 配送規則 | 禁止事項 | 理由 |
|---|---|---|---|---|---|---|
| すべてのPSI/SI | PAT 0x00、CAT 0x01、PMT 0x02、NIT 0x40/0x41、SDT 0x42/0x46、BAT 0x4A、EIT 0x4E-0x6F、TDT 0x70、TOT 0x73、BIT 0xC4、AMT 0xFE、私用・将来用ID | TISまたはTuner HALより上位の要求元 | 汎用sectionフィルターの照合、外形処理、宣言長・CRC処理、メタデータとバイト列の配送だけ | 条件に一致する完全なsectionは、要求元の有効な経路へすべて配送する。条件に一致しないsectionだけを配送対象外とし、`table_id`を理由に無言で破棄しない | 表ごとの意味解析・正規化・オブジェクト生成、EPG・時刻・アプリケーションDBの更新、特定の`table_id`に対する固定破棄、HAL内の意味別振り分け | AOSP Tuner HALのsection APIは、PSI/SI表ごとの意味APIではなく、汎用のsection転送を公開しているため |


### EIT分類・component metadata・CAS signaling fact の責務境界

- EITの分類はARIB/DVB SI上のtable identityだけを表し、`present/following actual`、`present/following other`、`schedule actual`、`schedule other`として保持する。製品release名や製品ごとの収集範囲をSI engineの型へ埋め込まない。
- ESの`component_tag`、`component_type`、`data_component_id`、language等はdescriptorから観測できた場合だけ値を持つ。descriptor不在は`null`/`None`であり、0、0x0008、`und`等の実在値を欠損表現として捏造しない。
- CASについては、PMT CA descriptorの解決完了、CA descriptorの存在、SDT/EIT `free_CA_mode`を独立したbroadcast factとして保持する。これらをSI engine内部で単一の製品policy状態へ畳み込まない。


### codec capability・欠損値・CA cross-check・section整合性

MPEG-4音声profileの追加認識値は[ISO/IEC 14496-3:2005 Amd.2 Table 1.12](https://cdn.standards.iteh.ai/samples/43026/aeba7c20bf6840adb0879f6ded05058c/ISO-IEC-14496-3-2005-Amd-2-2006.pdf)、[2009 Amd.4 Table 1.14](https://cdn.standards.iteh.ai/samples/63022/36daade44b0240feade0f9639666ebe5/ISO-IEC-14496-3-2009-Amd-4-2013.pdf)、通常記述子は[H.222.0 (2014) Amd.4 Table 2-72](https://www.itu.int/rec/dologin_pub.asp?id=T-REC-H.222.0-201607-S%21Amd4%21PDF-E&lang=e&type=items)を根拠とする。AAC/HE-AAC/HE-AAC-v2の階層的な複数profile表示は併存でき、最も具体的な認識名と原値列を保持する。ASC共通先頭部AOT=2単独では後続SBR/PSの不存在を証明しないため、外側profile不明時のcodec名はAACとする。ALSとAACの矛盾した同時指定は未解決にする。

SI収集のactual TSは現在collectionで受理したPATのTSIDを基準にする。SDT actual / NIT actual / PMTの必須scopeはそのTSへ限定し、観測した他TSをSDT actualやPMTの必須対象にしない。profileが要求するSDT-otherは、NIT・SDT等から観測した他TS集合について評価する。必要な他TSをまだ観測していない場合も未完成を返す。NIT-otherは他networkの表であるため、現在TSを含むことを要求せず、少なくとも1 instanceを受信し、観測した全instanceが完成・無矛盾であることを要求する。未観測networkを含む全国の表の完全収集を意味しない。collectionの固定対象・期限はTISの操作契約で扱う。

profileが必須とするSDT-other / NIT-otherは、BS/CS110の**collection全体の完成条件**として従来どおり保持する。一方、`ServiceSemanticFacts.missing_components`は現在サービスを登録可能とするために必要な**actual transport/serviceの未完成条件**であり、他TSのSDT-otherと他networkのNIT-otherの未受信をそのサービスの欠落理由へ複写しない。PAT、現在TSのNIT actual / SDT actual、当該サービスのPMTは引き続き個別登録の必要条件とする。`DiscoveryCollectionState.table_requirements`のrequired/completeと、そこから算出するcollection full-completeを緩和しない。これによりprofile補完テーブルが未完成でも、独立に確定した現在TSのサービスだけを部分登録できる。

PMTの構文解析済み事実とsection instance完成は別条件とし、必要表の完成には両方を要求する。同一版の矛盾を検出した場合は旧PMTのES・CA事実も退役し、同じ版の再送で復帰させない。新しい受理可能な版で再解析・完成するまで未完成を保つ。

PMT ESのAVC video descriptor、MPEG-4 audio descriptor、MPEG-4 audio extension descriptorは`CodecDescriptorFacts`に集約し、通常のES snapshotで渡す。AVCはprofile_idc・constraint flags・level_idc、音声は通常記述子のprofile値・拡張記述子のprofile値列・ASC原bytes・ASC共通先頭部を別々に保持する。同じtagの矛盾、長さ不正、予約bit不正、0xff指定時の拡張記述子欠落を正常profileへ昇格しない。ASC共通先頭部の解釈はcodec固有config全体の検証を意味しない。未知のMPEG-4音声をAACと推測しない。

`codec_signaling`はASC内とADTS内のPCEを同一の純粋構文処理で読む。SI収集stateを作らない独立JNI entryで、有限なADTS startup入力と任意のPMT ASCから`Pending` / `Invalid` / `Ready(AacAdtsConfiguration)`を返す。JNI transport は `codec_probe_dto.rs` の `AacConfigurationProbeDto` / `AacAdtsConfigurationDto` / `AacProbeStatusDto` をRust側SSOTとし、SI snapshotと同じhost-only serde-reflection / serde-generate経路で生成したKotlin bindingを直接構築する。codec probeの結果をJSON文字列、`JSONObject`、dynamic field-name lookupへ変換しない。これはcodec構成metadataの解析であり、TS/PES demux、AU再構成、decoder選択、再生可否policyは担当しない。ARIBで用いるLC coreのPCEについて、profile・sampling frequencyの一致、要素参照の重複禁止、CC数0、mono/stereo mixdown不使用を検証する。channel_configuration=0はPCEのSCE/CPE/LFEからchannel countを求め、欠落を1chへ昇格しない。帯域内PCEからASCへ移す場合はPCE fieldとcomment原bytesを保ち、byte alignmentだけASCの起点に合わせる。根拠は[ISO/IEC 14496-3:2009 Table 4.2とADTS節](https://csclub.uwaterloo.ca/~pbarfuss/ISO14496-3-2009.pdf)、[ARIB STD-B32 3.11-E1 Part 2 5.2.3 / 6.2.3](https://www.arib.or.jp/english/html/overview/doc/6-STD-B32v3_11-2p3-E1.pdf)とする。

根拠は[STD-B10 5.13-E1 6.2.47/50/51](https://www.arib.or.jp/english/html/overview/doc/6-STD-B10v5_13-E1.pdf)、[H.222.0 (2006) Amendment 1 Table 2-71・2.6.72/73](https://www.itu.int/rec/dologin_pub.asp?id=T-REC-H.222.0-200701-S%21Amd1%21PDF-E&lang=e&type=items)、[STD-B32 3.11-E1 Part 2 Chapter 6/7・Description 3](https://www.arib.or.jp/english/html/overview/doc/6-STD-B32v3_11-2p3-E1.pdf)とする。通常記述子の0x5aはHE-AAC、拡張記述子の0x5aはALS L2であり、数値体系を混同しない。ALSの拡張profileは0x3c/0x5a/0x5b/0x5cを認識する。これは取得済み英訳の根拠であり、現行日本語版との全条項差を解消したという宣言ではない。

provider-dataの既存`profileLevel`へ名前付きの放送値、`sourceDescriptor`へ`PMT:`に続けた対象記述子のTLV全体の小文字hexを渡す。音声ASCの原bytesもそのTLVに含める。EITと統合する場合はPMT根拠を捨てず、`;EIT:`と既存のEIT根拠名を追記する。PMT根拠のない旧EIT表現は維持する。長さ制限は共通provider-dataの規則だけを適用する。

この`sourceDescriptor`は診断表示用のopaqueな文字列であり、`;`を区切りとして再parseするwire protocolではない。codec選択・decoder構成・PMT/EIT照合には`ServiceSemanticFacts.elementaryStreams[].codecFacts`と型付きEIT事実（componentTag等）を使い、この文字列から放送事実を復元しない。PMTのTLV hexとEIT根拠名を一方向に整形して既存の診断欄へ保存するだけなので、別のsource配列schemaやescape/parserは導入しない。AOSPの`COLUMN_INTERNAL_PROVIDER_DATA`はTIS内部BLOBであり、この表記はARIB規定のdescriptor構文とは別の診断表現である。

- `stream_type`やdescriptorから導出できるcodec名は放送事実として保持する。SI engineはHEVC等を製品releaseの再生可否へ変換せず、codec capability判定はTIS/MediaCodec側のpolicyとする。
- optional descriptor値が存在しない場合は合法的absenceとして`null`を保持し、syntax破損による取得不能とはtyped diagnosticで区別する。
- `free_CA_mode`はCA descriptorの代用品ではない。PMT解析完了後に`free_CA_mode=1`なのにCA descriptorを観測できない場合はbroadcast fact間の不整合として診断し、`requires_cas`をSI flagだけで上書きしない。
- 同一table versionで`last_section_number`が変化した場合、または`section_number > last_section_number`の場合、そのversionをcompleteと判定しない。EIT scheduleのsegment gapはEIT固有storeで扱い、この一般section trackerの連番complete判定をEITへ流用しない。

## MMT/TLV SI意味解析

製品有効化条件は ../開発規則.md を正とする。HALが配送した完全TLV-SI section、PA/CAの完成元message、M2内包sectionをTISから受け、構文・意味解析する。TLV/IP/MMTP packet framing、fragment/aggregation再組立て、AV時刻配送はHALに属し、本crateに複製しない。PA raw readの区切りは元message宣言長のみで、HALが既に完成させたmessageを架空MMTP packetへ戻さない。B60 1.14-E1を調査証拠とし、現行日本語版との差分は未証明。

### transport-tagged identityとTLV-SI

既存TSは MpegTs {originalNetworkId, transportStreamId}、TLVは Tlv {originalNetworkId, tlvStreamId} をtransport型とし、サービスkeyはtransport型とserviceIdを含む。TLVでPAT/PMT/PCR PID、TSIDを生成しない。ServiceSemanticFactsの外形はtransport-neutralとし、TS固有の状態はMpegTs、MPT/package/asset状態はTlvで保持する。TLV-NIT/AMTからネットワーク/transport/service/tuningとIP flowを抽出し、適用表のCRC・section/version・current/nextを検証し、未完成表を確定snapshotへ混ぜない。

### PA・PLT・MPT・M2

B60 7.2.3.1 / 7.3.3.2 Fig.7-2, Table 7-11に従い、root PA(pid 0x0000)の全table listのid/version/lengthと元tableを照合し、PLTから完全なpackage ID bytesとPAのMMT_general_location_infoの対応を型付き事実として返す。locationは同一flowとIPv4/IPv6 src/dst/port+packet_idを区別し、参照先のflow/pidを失わない。受信したPAが間接購読先のpackageと一致することを確認し、MPTのpackage ID、asset ID/type、location、clock relation、descriptorを抽出する。サービスIDとの相関は適用規格のpackage ID下位16-bitとTLV-SIの対応に従い、長さ不正/矛盾/重複を推測補正しない。確定PLTの追加・変更・削除を既存snapshot更新で返し、TISが対応購読を差分更新する。部分/破損PLTで既存項目を削除しない。PLTの8-bit package件数・table長・既存保存上限を検証し、循環参照や同一locationを再帰的に無制限購読しない。同時PA購読枠と期限はHAL/TIS正本に従い、取得済み確定事実を保持して次のpackageへ進む。

MPTは同一package/同一世代のcomplete tableまたは規格で完全性を判定できるsubset集合に限定し、PA listに示すversion/lengthと一致しないtableを混ぜない。完全性を証明できないsubsetは確定serviceに昇格しない。asset type hev1/hvc1/mp4a等、MH-HEVC descriptor、MH-MPEG-4 audio extension descriptor（ASC_flag/ASC_size/ASCの元bytesと構文検証結果）、CA情報を放送由来事実として返す。codec/profile/解像度の事実をAndroid再生可能性へ変換しない。M2内包sectionは元の実table ID/version/section/syntax/CRCを検証し、MH-EIT/MH-SDT/MH-TOT/CAT(MH)などの意味を抽出する。CA message/CAT(MH)はCA事実のみを返す。

### parser failure・名前空間・更新寿命

既存SIの状態所有者内でTLV-SIはsource generation、transport型、table_id/実table extension、version、sectionを区別する。MMT-SIはこれらに加えて元の購読location（検証済みflow/pidに対応するTISのsource/filter identity）、PLT/MPTの完全package ID、表の実service/table extension、message/tableの種別、versionとsection/subsetを区別する。root PLTやpackage未確定PAはその購読元に属する独立instanceとし、packageを推測付与しない。同じ数値のpacket_id/table ID/version/sectionで別flow/package/serviceを合成しない。MH-EIT等のservice全体の確定意味情報は完全なinstanceからのみ既存transport-taggedサービスkeyへ統合する。keyの一意性が成立しない入力は正常snapshotにしない。

length/CRC/fragment欠落/version混在/矛盾は正常snapshotに採用せず既存診断へ出す。完全versionの撤回・更新だけで対象instanceを置換し、旧generation/失効購読の到着を排除する。clock・codec事実もasset変更前後で混ぜない。別flow同pid、別package同version/section、PLT変更/消滅、MPT subset未完、source世代変更、未知descriptorを対照試験する。独立key registryやAndroid policyは設けない。

### provider-data v2

TLV stream IDをv1 `serviceKey.transportStreamId`へ流用しないため、MMT/TLV実装と同時にchannel/program provider-dataを **v2** へ移行する。v2のservice identityは次のcanonical shapeを持つ。

```json
{
  "originalNetworkId": 1,
  "serviceId": 101,
  "transport": { "kind": "TLV", "tlvStreamId": 7 }
}
```

TSの場合は `transport = { "kind": "MPEG_TS", "transportStreamId": ... }` とする。program stable keyはこのservice identityへ `eventId` を加える。`kind`と対応しないIDを同居させず、TLVでTSID、TSでTLV stream IDを補完しない。

Channelのreaderは既存v1を読み取って `MPEG_TS` identityへ正規化できなければならない。writerはv2導入commit以後、新規/更新rowをv2でcanonical encodeする。既存Channelは読み出しただけで全件を書き換えず、通常のchannel update transactionでv2へ移行する。Programsの旧schema行は `../開発規則.md` の番組表更新不変条件に従い、互換decode・正規化・migrationを行わず、受信したSI/EITに基づく通常の公開で確定した更新・削除区間内で置き換える。schemaVersionだけを2へ上げてv1 shapeを残すことは禁止する。具体的な保存型とvalidationはRust serde structとRust実装だけを正本とし、実装PRで同時に更新する。JSON SchemaファイルやKotlin側に第二schema定義を作らない。runtimeのSI snapshotも同一buildのRust所有型とcodegen生成bindingを同時に更新し、保存schemaのversionをJNI互換protocolへ流用しない。
