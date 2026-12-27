# 2026-12-27 EIT現版の採用順を型付きDTOで保持

- 既存の入力順を版の採用・再取得時に記録し、同版反復・追加section・旧版拒否で更新しない。現版の入力順と取得順を別の事実としてJNIへ渡す。
- Rustの版交替・同版・旧版拒否・矛盾の試験に識別子の期待値を追加した。

# 2026-12-27 別TSのPAT改版でPMT証拠を退役しない

- 改版対象TSだけの派生情報を失効し、他TSと継続するSID・PIDのPMT tracker・CA診断を保持する。容量見積りも既存の同じ参照集合で判定。

# 2026-12-27 早期再生のactual所属網競合を保留する（#344）

- 既存のactual所属判定を使い、単一PATでも別SIDが異なる網に属する場合はSDT未完成の早期再生を許可しない。単一網、other補完、受信順と新版による回復をCRC付きRust・JNI試験で検査する。製品Soongビルド・実機は未確認。

# 2026-12-27 PAT改版後の同版PMTを再取得する

- PAT改版で失効した意味factだけを現PATに対応する同一完成PMTの再送から再構築する。PMT trackerの版・同版矛盾の証拠と通常反復の重複抑止は維持する。実CRC付きPAT/PMTで旧版、同一再送、矛盾、新版回復を照合する。同じTSのPAT改版で失効した取得済み対応だけを再送の復元対象とし、別TSへの波及、未取得TSの改版、対応消失後の再追加を対照する。
- VTS host adapterも製品と同じ診断付きsection受理入口を呼び、診断結果を要求しない単体試験用の短縮入口は試験時だけコンパイルする。

# 2026-12-26 ライブ制御用snapshotのEIT抽出

- 現局のEITと全局のactual p/fを同じ受信版から抽出し、他局scheduleのeventをJNI変換しない。他局scheduleの保持、全量snapshot、サービス・CA意味事実は変更しない。選択範囲をRust試験で検査する。

# 2026-12-26 SI snapshotの同期範囲と放送時刻取得を縮小する

- 既存mutex内で同一時点の所有値を確定後、DTOとJNI objectの構築を同期範囲外で行う。全量snapshot内の重複collector state取得を除去する。完成PMT照合と登録snapshotを同一transactionにし、時計専用入口は既存DTOだけを返す。実JNIの関連試験を追加。製品Soong・実機は未確認。

# 2026-12-26 早期再生のPAT帰属、NIT未完成診断と構造検査を是正

- 現collectionのPATのTSIDが一意の場合だけSDT未完成での早期開始根拠を渡す。完成NITのservice_type未解決をNIT欠落と区別する。NIT構造検査は既存のdescriptor loop検査の結果を診断と版採用で共用する。
- CRC付きの複数PATと単一PAT、有効種別と未解決種別、異常NITから同版再送の回復を別条件で検査する。製品Soongビルド・実機は未確認。

# 2026-12-24 NITの第1ループとTS項を同じ完成表で集約（#296）

- 同じNITのSMD・ネットワーク名を既存の網別表に保持し、対象TSが別sectionにある場合も完成表から反映する。別表・別網・旧版から補完せず、同版の矛盾は未確定とする。
- 完成表の地上SMDをTS項の採用範囲にも適用し、未完成時に仮受理した余分なTS項を既存trackerの証拠から再評価する。CRC付きの両受信順・新版・別網・重複・矛盾・衛星の名称優先と媒体別TS項採用のRust試験を追加する。製品Soongビルド、atest、実機は未確認。
- 衛星ONIDまたは完成表の確定SMDをTS項の名称採用条件とする。同じ記述子ループと別sectionの名称を同じ規則で比較し、矛盾のないTS項の名称を優先する。矛盾時は第1ループの確定名称に戻し、復号診断は保持する。CRC付きの両受信順・同一名・異なる名・復号異常・新版と地上の対照を試験する。
- 分割NITのSMD診断試験を外枠長不正から正常TLV内の長さ不足SMDへ変更する。同版に正常SMDと長さ不足SMDが併存する場合は正常確定ではなく競合を期待する。外枠長不正は独立した解析・集約試験で確認する。
- 地上NITで除外したTSに現行BATの局所属がある場合はsnapshotでTS・局対応を構成し、NIT属性は復活させない。BAT・SDTの先着・後着、同版再取得、新版、BAT退役を確認する。
- 完成NITのSMDが競合した場合は既知衛星ONIDまたは対象TSの衛星配送記述子がなければ衛星専用種別とSDT名称・復号診断を公開しない。部分受信抑止用の衛星観測は維持する。CRC付きの受信順、独立根拠、診断、新版回復を検査する。
- #323のONID・TSIDによる必須表判定を再利用し、BATだけに載る別網の同一TSIDの局（同一SID・別SID）をPAT/NIT/SDT/PMTの前後と各間に受信しても、現在TSの収集完了を維持することを検査する。
- 地上NIT再評価時のTS退役は既存SDT観測範囲に基づき、局のない新版sectionの先着・後着ともSDT-other完成まで待つことを検査する。
- 局のない正常SDTを初受信した場合もTS観測を保持する。actual/otherの初受信と新版、NIT再評価前後、旧版・同一再送・構文不正を検査する。

# 2026-12-23 現在TSの必須表をONIDとTSIDの組で限定（#302）

- 既存のPAT→PMT所属解決を使って現在TSを特定し、同じTSIDの別網SDT-otherの追加・改版・削除でも現在TSの完成を取り消さない。actual所属未確定・競合時は保留し、補完だけで別網に所属するPAT programもPMT未完成とする。他TSのNIT/SDT補完・媒体別必須条件を維持する。
- CRC付き地上/BS/110度CSのSIで受信順、別網改版、actual不足・競合と回復、未解決PAT programを検査する。製品Soongビルド、atest、実機は未確認。

# 2026-12-23 登録済み局の早期再生とNITの構文検査

- NIT actualの現行完成表に属するSMD・種別・部分受信を既存の `nit_members` と `project_current_si` から使い、追加の所有状態を設けない。SDT actualのみ未完成の条件を `TableComponent` から導出しJNI・DTOに渡す。SDT actualが完成済みで対象局が不在なら早期再生しない。
- 第1ループと各TS記述子ループを既存の構文検査で照合し、異常な節を版受理前に除外する。同版の正常再送、別網・other・版更新、地上の先頭TS項をCRC付き試験で確認する。製品Soongビルド、実機確認は未実施。


# CATのsection番号を放送規格に合わせる

- CATはsection_numberとlast_section_numberがともに0の場合だけ受理し、不正な番号を持つ新版で旧有効版を失効させない。旧試験の複数section CATからCA PIDを合成する期待値を撤回し、section番号・最終番号の各不正（0/1、1/0、1/1）では旧PIDを維持し、0/0の正常な新版でのみ置換する期待値へ変更した。
- 製品Soongビルド、atest、実機は未確認。

# 2026-12-20 NITのTS情報記述子で伝送種別とサービス一覧を検査

- TR-B14 表30-4-3-13に従い、`ts_information_entries_fit` で伝送種別ごとのサービス一覧を検査し、名前と全一覧が収まる場合にTS名とリモコンキーIDを公開する。採用できない場合も後続のサービス一覧を読む。
- 設計書に公開条件を反映。CRC付きNITで名前長超過・一覧の切断時の名称、キー、診断、後続SIDと、正常な2件・3件の伝送種別を検査する。JNI正常系のTS情報に1件の伝送種別とサービスを加える。製品Soongビルド、atest、実機検証は未実施。

# 2026-12-20 EIT映像・音声記述子の固定欄を検査

- ストリームの固定値が規定外の場合は当該記述子だけを診断付きで除外して、後続の正常値を公開する。二言語音声の固定部不足ではEITセクションを `safe_sections` から外す。
- `DESIGN_JA.md` に両者の公開境界を記載し、地上・BSのCRC付きEITを使って後続記述子の採用と公開可否を確認する。製品Soongビルド、atest、実機検証は未実施。

# 2026-12-20 シリーズ記述子の放送パターンと有効期限フラグを修正

- ARIB STD-B10のビット配置に合わせ、放送パターンをビット3〜1から、有効期限フラグをビット0から取得する。
- `0x25 → (2, true)` と `0x24 → (2, false)` で有効フラグ単独の差を確認し、`0x2a → (5, false)` で放送パターンを変えた場合も検査する。製品Soongビルド、atest、実機検証は未実施。

# 2026-12-20 NITとSDTのサービス種別を現行版から決める

- NITとSDT actual／otherの種別を受信表ごとに保持し、版が変わった表の値だけを失効させる。有効なNITの種別を優先し、未確定ならSDTを使う。
- 地上と衛星の規定外の種別を採用せず、逆順・同版再送・新版の不正をCRC付き入力で検査する。
- レビュー対応。媒体別 `valid_service_type` に加え、公開snapshotは完成した同一networkのNITとPATで選ぶSDTから種別を採用する。NITの一覧に不在ならSDTで復活させない。部分受信欄だけに残った局も、サービス一覧への掲載とは扱わない。記述子の端数、TS・サービスループの不成立、同版矛盾は確定値に含めない。NIT由来の局属性は種別と同じ完成表から取得し、SDT後着時も引き継ぐ。完成SDT actualに不在の局にはSDT欠落を返し、送出フラグが矛盾した局のEITを退役させない。受信順と正常な新版で対照を確認する。同じ表の種別候補が矛盾した場合は有効な別表で補完し、既知の衛星ONID、衛星を示すシステム管理記述子、または衛星配送記述子があるTSでは部分受信指定を無視する。
- 設計書に有効な表と採用順、失効の条件を追記。CRC付きNITで未完成・矛盾・別ネットワーク・一覧の不在と復帰、SDT-otherの適用範囲と版更新、衛星NIT単独の種別を検査する。製品Soongビルド、atest、実機は未確認。
- 再レビュー対応。NITの同版内で後着した衛星SMDまたは衛星配送を反映し、対象の部分受信と所属を失効させる。CRC付きの2セクションで到着順を反転し、地上の対照、種別、PATのPMTフィルター準備、新版での回復を検査する。
- 再レビュー対応。衛星互換の種別は適用可能な完成NITの媒体情報を受けて評価し、地上波の種別選択には混ぜない。BS・110度CSのSDTではp/f・schedule送出の一致に地上用の層別ビットを使わない。CRC付きNIT・SDTで媒体・版・受信順と地上の対照を検査する。
- #301の修正。衛星互換のSDT名称と復号診断を保持し、適用可能な完成NITで衛星と確認した場合に公開する。BS・110度CSと地上の対照をNIT／SDTの両受信順と版更新で検査する。
- NITのTS収録は現行版の既存 `transport_facts` から確認し、収録TSの別集合を廃止する。外枠は保持前に割当なしで検査し、表の完成は既存tracker、一覧の有無は `listed_transports` で確認する。
- PATとPMTの所属を解決する際、actualがなければNIT-otherをSDT-other・BATと同じ補完候補に含める。CRC付き入力で両順の競合、actualの優先と失効後の保留、解析済みPMTとPCRの帰属を検査する。
- 再レビュー対応。地上NITの第2ループは先頭TS項だけを採用する。有効なサービス一覧が欠落または不正なら、正常なTS属性を保持し、SDTでの種別補完を保留する。CRC付きの欠落・端数・掲載済み種別未確定・後続TS項と、衛星の複数TSを検査する。
- 明示的な地上入力ではSMDが欠落・短縮・未知でも、有効なNIT一覧に掲載されない局の種別をSDTで補完しない。NIT・SDTの受信順と掲載済みで種別未確定の場合を対照にする。
- ONID直後の予約バイトが欠けた全長14バイトのSDTは所属・版・完成とEIT制御を更新しない。同版・同番号の正常な再送でEITの停止・再開を初めて反映することをcoreとJNIで検査する。

# 2026-12-20 SI/EPGの漢字面指定を修正（#287）

- 衛星の長形式では、全角XCS代替が残り幅に収まらない場合の文字診断を、単独の記述子でも継続付きと同じ条件で省く。収まる半角代替とGL・GR・SS2を検査する。
- 衛星の長形式では表示幅を使い切った位置でその記述子の診断プレビューを打ち切り、後続の制御は継続先の呼出状態に反映する。通常CSIと幅を消費する文字を単独・継続で比較する。
- 地上の現行NITは網ID・TSID・ONIDが一致する所属だけを採用し、同じ条件で改版失効の対象を決める。明示した地上プロファイルの照合条件をリセット後も保持する。正規局と別網のNITを先着・後着させ、別網改版の前後とリセット後にPMT・SMDが維持されることを検査する。
- 再レビュー対応。衛星の長形式でXCS代替を元の文字が始まる記述子の残幅内で評価し、範囲外の代替を診断から除く。未掲載を確定できないEITでも、掲載と復号を確認した言語の周期は保存する。地上NIT actualはTSと網の識別子が一致する場合だけ所属の根拠とし、PMTフィルターのPIDはPATだけから採る。
- 復号・公開経路。JIS互換漢字第1面・第2面の指定を復号し、各文字列フィールドの初期G0を第1面とする。旧JIS指定は割当ビット列で第1面の共有表を制限し、追加記号は専用の表を使う。MSZの2バイト英数字と空白を半角にし、1バイト英数字の円記号とチルダを復号する。
- 短形式イベント。地上波の番組名と概要にバイト上限と標準サイズ換算の文字上限を適用する。元の宣言長で各欄を分離し、超過分を表示と文字診断から除外する。上限で途中までとなったCSIは省き、上限内で終端まで読めた不正なCSIは診断する。文字診断のプレビューも実際に復号した位置で打ち切る。異常の種類を問わず、表示する置換文字にも現在の文字幅を適用する。記述子の受信基準は共通の入口で送出元ONIDから選ぶ。
- 長形式イベント。正当な継続項目を復号前につなぎ、記述子の境界で分割された漢字やESCを復元する。1記述子1項目、同じ項目は連番2記述子とし、各記述子の項目名16バイトと本文200バイト（BS・110度CS）または220バイト（地上）を上限とする。未使用欄の内容を復号せず、長さだけを検査する。項目や番号列の異常は言語に限定して記録し、正常な別言語・別番組は公開できる。番号列の診断には重複・範囲外・終端不一致の記述子、または欠けた番号を記録する。
- 名称と診断。地上・衛星の映像・音声・シリーズ名称に受信上限を適用し、音声は最初のAPRで区切られた2種類までを扱う。シリーズ記述子の固定部、話数、名称開始位置を正し、省略時は短形式名を使う。SDTのサービス名および衛星の事業者名は20バイト以内を採用する。地上の事業者名は復号しない。SDTの版更新時は対象欄、BATの版更新時は対象ブーケの名称・診断だけを失効させ、最小IDの代表名で受信順による変化を防ぐ。SDTのサービス名とNITのTS名の宣言範囲を検査してから復号する。二言語音声では第2言語まで含めた固定欄の長さで名称の開始位置を決め、長さ不足のセクションを公開から除く。
- 長形式の受信上限で未完になった符号だけを省く。衛星で文字上限を超えた符号は区切りと状態を保ったまま表示から除き、地上は連結後の本文に、衛星は各記述子の本文に標準サイズ換算の文字上限を適用する。厳密復号と置換復号は異常符号にも同じ文字上限を使う。継続側の復号エラーは厳密復号が返す符号の開始位置に対応する記述子で診断する。
- JNI境界。常に空だった単数の詳細本文と受信側の詳細本文リストをRust/Kotlinの型とJNI生成バインディングから除く。既存の詳細の保存形式は配列を使う。
- 診断。GL・GR・単発呼出で共通の符号領域検証を行い、1・2バイト文字の未割当や途中切れを記録する。不正な第2バイトは次の入力として再評価し、図形バイトを消費しなかった単発呼出では呼出バイトの位置を記録する。不正なXCSと孤立した終了を診断する。不正な入れ子を含むXCSの終了位置が分かる場合は代替文字列を表示せず、後続を復号する。CSIではパラメータと中間バイトの順を検証し、終端前に別の制御が現れたときはその制御から復号を再開する。未対応のESC指定を終端まで消費し、途中切れでは後続の制御から復号を再開する。
- 表の生成。Project X0213の対応表を入力に `codegen/jis_x0213.rs` でUnicode表を生成する。第1面の全94行を直接参照し、第2面は行索引と割当済み26行だけを格納する。生成時に旧JISの6,879区点の割当を検査する。旧表と未使用の再エクスポートを削除する。生成表だけが更新された場合も既存のコア試験を起動する。
- 設計書。 `DESIGN_JA.md` に生成と参照方法、SIで規定された指定と受信互換の区別、継続記述子、XCSと未対応ESCの処理を記載する。
- 試験。合成EITの `🈑7人の女弁護士#6` と添付の実放送TSの `news23🈑あなたと、あなたの身近な人にとって大切なニュースを` を置換文字なしで復号する。合成EITでMSZから全角への復帰を、添付TSと回帰試験で継続境界の復元を確認する。円記号とチルダ、継続元のない項目、単発呼出の診断位置も検査する。XCSは連結前後の項目で、未対応ESCは短形式番組名と後続制御で検査する。地上波の短形式上限、合成文字・MSZ・置換の文字幅、番組名と概要が長い場合のEIT長、各漢字面の呼出経路、長形式の上限での符号切断、記述子番号付き診断、シリーズ固定部と名称の受信範囲、XCSの開始と終了の組み合わせを試験する。
- 未確認。報告回の生EIT、製品Soongビルド、実機のLive TV表示。

- レビュー対応。長形式は入力スライスを借用し、空白を除いて空になる項目を保存せず、項目0件の記述子は不完全言語として扱う。短形式の不正な言語欄は診断し、有効な言語候補がない場合の復号結果を番組名・概要・シリーズ名補完に使う。置換の位置・理由を保存用メッセージの先頭に保持する。映像説明と長形式も不正言語欄を診断し、正常な候補とは分けて復号結果を補完する。文字列返却は所有権を移して余分なコピーを除く。
- CSIの予約パラメーターを診断し、長形式のバイト上限内で読めたXCS開始は継続側まで追う。未割当図形の直後は正しいXCS代替表記を置換復号に使う。衛星の表示幅超過の継続判断はループ先頭で行う。
- SDT actualの名称と診断をotherから保護し、地上NITのネットワーク名は第1ループから取得する。BATで空名を選ばず、現行の所属だけをPATのONID解決に使う。フィルター向けPID照会はサービス一覧を構築しない。
- 設計・試験。文字・名称・所属の優先順位を設計書に反映。空項目、不正な言語、保存診断、XCS/CSI、BATの版変更とPAT単独PIDをRustで、シリーズの話数と診断をJNI試験入力で検査する。製品Soongビルド、atest、実機は未確認。
- 再レビュー対応。短形式の不正言語からは内容がある場合だけ補完し、内容を採用できない長形式の不正言語は詳細の取下げに使わない。XCS代替列は親と同じ改行・表示幅で処理する。現行表の所属を失った局は公開・必須PMTから外し、再掲載時に復帰できる。地上・BSのCRC付きEIT、XCSと直書きの対照、BAT・NITの更新を検査する。
- 再レビュー対応。XCSは仮の置換を出す前に親の残り枠で評価し、幅・APRで打ち切った後は後続を表示しない。採用しなかったCSIは診断の上限を広げない。構造が安全な長形式で言語一覧が未確定でも、既知の完成言語だけを更新する。地上・BSの回帰入力で境界と保存結果を照合する。
- XCS代替列の構文は終了まで消費し、文字診断のプレビューは代替列内の表示打ち切り位置で止める。地上のCRC付きEITで番組名と概要の両方を検査する。

- 別網の補完表で現在局のPAT・PMT対応を失わないようにする（#297）。長形式を日本語に補完できても、送出言語が不明な場合は保存済みの他言語を保持する。
- PATに対応するONIDを呼出元で一度だけ解決し、確定した局へPMTを反映する。CRC付きSDTでactualの競合中も両局が見え、両方のPMT PIDと解析が未確定になることを検査する。

# 2026-12-23 番組provider-data入力の不変条件違反を識別

- 番組公開の `PROGRAM_REQUEST_INVALID` に、既存の変換または共通検証における最初の失敗条件を固定識別子として追加する。入力値・番組本文は含めない。保存形式、受理条件、失敗コードを維持する。
- 不正なcanonical JSON、シリーズ有効期限、空の拡張項目、CAS根拠等の入力と正常入力を既存Rust builderの試験で区別する。製品Soongビルド・atest・実機による38件の原因特定は未確認。

# 2026-12-20 選局時に現行のNIT・SDTの完成を記録

- 現行版の完成を既存section trackerの受理結果から取得し、JNIはロック解放後に表ID、版、section番号、SDTのONIDを記録する。初期化時のRustログフィルターを維持する。既存の順不同・再送・版更新と、同一TSIDでONIDが違う完成を確認する。製品Soongビルド、atest、実機ログは未確認。
- SDT識別用の公開関数はSDT actual・otherだけを解析する。CRCが正常なNITを渡してもTSID・ONIDを返さないことをホスト試験で検査する。
- SDTの固定欄をCRC手前までの宣言範囲内で確認する。CRCが正常でも固定欄が足りないSDTは従来の異常応答を返し、完成診断のONIDは未確定とする。
- 短いSDTの版管理はCRC前のONIDで分離し、ONIDが欠けた断片を完成判定に使わない。前版のEITフラグ失効と、同じNITを再送しても完成診断が初回だけになることをホスト試験で確認する。
- SDTの版管理・所属・EIT反映でCRC前の同じONID取得を使い、ログ表示には固定欄全体を要求する。固定欄の短いsectionが同じ版の先着・後着いずれでもEIT送出停止と再開を反映することを検査する。

# 2026-12-19 現在の完全PATから対象サービスのPMT PIDを照会

- PATのsection syntax indicatorが0の入力を採用せず、既存の先行PMT Filterを維持する。
- 分割PATとprogram loopの端数は版交替前に除外し、section syntax indicatorが不正なものと合わせてJNIのINVALID_SECTIONおよびPAT_STRUCTURE_INVALID診断へ反映する。採用するPAT改版で退役するPMTの保持量は上限判定から差し引く。PIDが競合するSIDとNULL PIDでは先行候補を返さず、後続の正常な0/0で復帰することをホスト試験で検査する。
- PAT改版で同一TS・SID・PMT PIDに残る表の版と内容を保持する。解析済みPMTの派生情報が失効した場合だけ、既存のSID・PID対応と解析済み根拠に従い同版同内容の再送で一度復元する。不正PMTの再送、旧版・差16・同版矛盾、PID変更、前進版を区別する。
- `CurrentPatPmtPid` の生成とJNI・Kotlinへの公開、設計書、`complete_pat_identifies_pmt_by_transport_and_service` の対照を更新した。PAT改版で失効したPMTは同版の再送で再取得できる。PMTの改版では所属確定前もPID・SIDで旧CA診断を退役させる。
- 同一TSでのPMT Filter先行取得用に、受理済みの版とTSID・SIDを照合する。未完成や別TS、PIDが別SIDに残る条件は候補なしとし、採用されなかった旧版PATは現在の対応を失効させない。

# 2026-12-09 p/f詳細と拡張表の未掲載を統合（#237）

- 完全な拡張scheduleで確認した未掲載を、現在の候補と保存済みのp/f詳細に共通して適用する。同時公開と分割公開の標準列・BLOBを、p/f再送前に検査する。
- Rustの候補選択で除外済みの不完全言語に対する補償処理を取り除く。
- 保存上限で全項目が省かれた言語も欠落診断から取り下げ対象に含める。拡張本文・項目の言語順を送出元の掲載周期と同順位の言語コードから決め、同時公開・分割公開・同じ表の再送で表示言語とBLOBの順序を揃える。
- v1の短形式が示す表示言語の詳細が完全表で未掲載と確定した場合、標準列にだけ残った旧本文も取り下げる。
- 表示中の詳細が別系列に移っても、旧系列に保存済みの言語別掲載周期で古い完全表を拒否する。詳細候補の優先フラグを廃止する。
- 切り詰めの件数とバイト数は今回の保存処理で発生した分を記録し、過去の欠落は言語別の有無だけを保持する。
- 同周期の部分表による詳細の復活を防ぐ。唯一の欠落言語、保存済みの送出元と順位から決まる表示言語、実際に詳細が欠落し得る旧診断を長文列の保持に使う。複数候補の表示言語を決められず全候補が未更新なら旧列を保持する。旧v1で末尾の別言語だけが切り詰められた場合は表示言語の説明を再生成する。
- 新規の番組公開要求では観測された送出元を使い、出所の補完は旧v1保存行の読込みだけで行う。Rustで複数言語の全項目欠落、同じ表示言語を明示する更新、別言語への変更、旧v1の別言語切詰めを対照にした。JNI変換時の保留例外を呼出元へ返す。
- 完成SDTでEIT非送出を確認すると該当する旧EITを退役させる。次の完成SDTが送出を宣言した後、新しく受信したEITを保持する。
- 地上p/fはH/M/Lの送出停止と再開をPIDごとに扱う。取得開始の入力順をJNIで返し、継続中のp/fと再取得したp/fを区別する。
- 保存上限で省いた項目は残存項目と同じ順位で比較する。保存済み出所のない項目を含め、元の言語を明示する短形式と別言語の訂正で、表示順位が維持された場合に既存の長文を保持する。
- p/fの受信断は当該instanceの取得順だけで識別する。旧v1で切り詰められた別言語の項目を理由に、表示可能な現在言語の説明を旧列で置換しない。
- 旧v1の短形式なし本文は旧実装の日本語優先に従う。更新されていない同言語の項目が保存上限で部分欠落した場合も旧長文を保持する。

# 2026-12-08 番組表の送出層と長い説明の言語（#237）

- PID `0x26` のM-EITを受理し、SDTの局別送出層とsnapshotの送出元PIDを保持する。H/M/Lを同時に受信する場合も送出元別に完成判定し、TISの番組公開に投影する。
- 同じ放送回で短形式のない基本表を受信した場合、既存BLOBにある短形式候補と順序を維持して詳細の表示言語を決める。短形式を受信した場合は新しい候補を使う。保持した短形式の切詰め記録も既存BLOBから引き継ぐ。Rust試験で両方の更新と保存結果を検査する。製品ビルド・実機は未確認。
- 拡張scheduleの送出元を言語別に保持し、同じ放送回のp/f再送で保存済みの詳細本文・項目を維持する。Rust試験で旧BLOB、新版の項目削除、記述子不全時の保持を検査する。
- 確定した同じ収集対象の拡張scheduleで、日送り・版周回・番組の掲載終了を反映する。旧v1の拡張schedule単独行は行の送出元から詳細の出所を引き継ぐ。
- 正常受信した言語の本文と項目を一括置換し、不完全な言語は直前の正常な集合を維持する。版間の項目照合と位置の保存を廃止した。Rust試験で一方の項目本文の破損、正常な他言語の更新、日送りを伴う順序逆転を検査する。
- 長さどおりに受理した未知タグと、切断で記述子の有無を確定できない状態を区別する。Rust試験で正常長および切断された0xfe・0xffを検査する。
- 掲載周期が古い表を退け、同じ周期で新旧を確定できない部分表では既存詳細を保持する。正常に完成した表で言語単位に再構成する。Filterの採番・プロセス内順序・個別の消失フラグ、中間版固有の旧行復元を除去する。別言語の破損、順序が不明な部分表の後着と完全表による収束、公開済みv1の再利用を試験する。
- 完全表で復号不能となった言語は、最後に掲載または未掲載を確定した周期を保持する。取り下げと破損の公開順を入れ替え、旧詳細の再送と正常な再掲載をRustとWriterの試験で検査する。部分表を含む同時取得と分割取得の双方で最後の確定情報を反映し、p/f再送後の標準列と保存BLOBの一致を検査する。Rust回帰試験も製品の記述子候補形式を使う。

# 2026-12-08 字幕入力の退役に使う確定PMTの照合（#236）

- 字幕退役用の登録snapshotを、選局中のサービス・PMT PID・番組番号に一致する確定PMTに限定する。同一PIDの他番組は別々に受理し、PMT section番号が0以外の入力はtrackerを更新せず拒否する。
- 共有PID上の別番組と不正なPMT section番号の対照をホスト試験で検査する。製品ビルド・実機は未確認。
- 完成PMT照合は一致・不一致を通常の戻り値で返す。無効なハンドル、JNI入力不正、内部失敗は原因別の `NativeSiException` とする。ホスト試験でPMTの版・PID・番組の照合と、typed JNIで用いる無効ハンドル・識別子枯渇の失敗区分を確認する。

# 2026-12-06 SDTによる番組表の送出有無の確認

- 現在の完成したSDT actualから、局ごとのp/f・scheduleの送出フラグをtyped snapshotで返す。表の版変更、矛盾、SDT otherを含む試験で未確定と非送出を区別する。
- 同じRust投影を使う全体・収集snapshotのDTO、Kotlin bindingとJNIの構築処理を更新し、送出フラグの未確定条件を設計書に記載した。Rust試験ではSDTの版交代、同版矛盾、他TS表の到着を検証した。
- 実機・VMでの受信と製品ビルドは未実施。

# 2026-12-06 地上波の部分受信サービスの番組情報（#234）

- 地上波の部分受信サービスのp/f actualを受け付け、番組と記述子診断に入力PIDを保持する。H-EITとL-EITで同じサービスの表を受信した場合の完成判定・投影をホスト試験に追加した。

# 2026-12-06 PMT受信前の番組公開の入力契約（#237）

- p/f otherと自他TSのscheduleにおける未取得CAS根拠の保存形式を設計書に明記した。p/f actual、受信済み根拠の破損、根拠を欠くCAS必須番組は引き続き失敗になることを既存のRust境界試験で検査する。

# 2026-12-01 EPG詳細の後着更新で別言語の詳細を保持（#237）

- 受信した言語の本文と項目を置き換え、他の言語の拡張記述子を既存BLOBから引き継ぐ。

# 2026-11-30 descriptor試験の未使用checksumを削除（#116）

- descriptor JSONの試験で実際に検査する値を試験名に記載し、未使用の加算checksumを削除する。Program provider-dataの形式検証と更新後の再利用条件を設計に反映する。
- descriptor試験は主要値とunknown descriptorのtag・hex prefixの検査を維持する。製品ビルドと実機・VMでの統合確認は未実施。

# 2026-11-30 EPGの書込み抑止に関する設計参照を更新（#116）

- 設計書とTvProvider投影方針を、TISが最終保存値を比較する現行契約に追従させた。Rustは既存のcanonical bytes生成を維持する。
- Rust実装の変更はなく、実機・VMの統合確認は未実施。

# 2026-11-29 保存済み番組BLOBの解析をRust JNI境界へ移す（#237）

- 番組provider-data buildの既存JNI入口に保存済みBLOB引数を追加し、RustでUTF-8/JSON/schema検証後に既存の拡張情報統合へ渡す。旧request内の`existing`フィールドを廃止し、Kotlin側の保存JSON再解析と再シリアライズをなくす。
- Rustの既存統合試験を新しい引数へ更新し、保存済みBLOBの正常・不正JSON・不正UTF-8の失敗を検査する。実機・VM・OSフルビルドは未実施。
- 基本・拡張情報の統合結果に型付き`description_merge`を追加した。保存用BLOBの容量調整前に表示用factを取り出し、TISの番組説明組立てに渡す。実JNIとRustの回帰で構造化結果、優先度、本文の保持を検査する。

# 2026-11-16 SI保持境界試験の識別子入力を是正（#116）

- 一般SIの8192識別子をCATの予約領域で生成する試験入力を、SDT-otherのtransport_stream_idを変える構文に置き換える。保持件数が8192、byte量が4MiB未満で新規入力を拒否すること、拒否診断、既存表の反復・版更新、現在サービスの有効SI事実保持を検査する。
- 同じ置換を保持上限近傍の6000入力・38版更新の負荷回帰にも適用する。実放送の識別子割当や代表TSの性能保証とは区別し、製品の保持上限・tracker・公開意味論は変更しない。検証は既存CIで実行する。

# 2026-11-11 テスト専用宣言の公開範囲を縮小

- テスト専用の補助関数・型・メソッド12件から不要なpubを除き、同一モジュールと子テストからの利用に閉じる。処理とテスト条件は変更しない。
- 参照元と宣言の可視性を静的確認し、コンパイルとテストは既存CIへ委ねる。

# 2026-10-31 SI意味値の監査修正

- ARIB文字のGL/GRを呼出し中のG番号で保持し、再指示後も正しい集合を参照する。GL/GRの呼出中・非呼出集合の再指示を実decoderで検査する回帰を追加した。
- 音声componentの予約値からアクセシビリティ属性を確定せず、既存nullable契約に従う。定義済み3値と予約値の回帰を追加した。
- テスト実行はCIに委ねる。実機検証は未実施。

# 2026-10-31 監査で判明した記述不整合の修正

- 保存JSONの検証正本を既存Rust serde/validationへ統一し、削除済みJSON Schema要求を除去。EIT更新・削除区間の算出責務を既存TIS policyへ参照統一した。
- 採用済み契約の変更なし。静的照合のみで、実行テストはCIに委ねる。

# 2026-10-28 現在番組選択の診断状態に関する設計参照を整理（#210）

- TISが削除済みの`CurrentProgramResolutionDiagnostic`を保持するという旧記述を除去し、状態保持方針の正本をTIS設計書へ集約した。現在番組選択の診断情報をprovider-data・identity・canonical bytes・publish fingerprintへ混ぜない契約と、診断用schema/JNI入口を設けない契約は維持する。
- 検証：TISの現行実装・設計とprovider-dataの契約を照合し、`git diff --check`を確認した。文書のみの変更であり、実行テストの追加・再実行は行っていない。

# 2026-10-23 SI JNIロード時の標準logger初期化とJNI TRACE選別（#207）

- `jni_logging`をJNI crateへ接続し、公開`JNI_OnLoad`で`android_logger::init_once`を実行してJNI 1.6を返す。標準`FilterBuilder`の`trace,jni::=debug`で、短縮タグに依存せずJNI内部TRACEだけを整形・書込み前に除外する。最大レベルはTRACE、JNI DEBUG以上・他targetのTRACEは維持する。独自logger、別worker、runtime切替APIは追加しない。
- 製品JNIと既存atest用rust_testに`libandroid_logger`・`liblog_rust`依存を追加し、host CIにもAndroid 15と同じandroid_logger 0.13.3を追加してlockを更新した。
- 同じ設定から標準AndroidLoggerを構築し、jnienv/jvalueの全5レベルと非JNI targetのTRACEを実際にlogへ渡し、formatter到達の有無を検査する試験を追加した。抑止と警告保持をsource文字列検査で代替しない。
- Rust 1.81のhost workspace全196試験とJNI/VTS host adapterのClippy（all-targets、warnings禁止）が成功。host cdylibをJVMのSystem.loadでロードし、JNI_OnLoadのABIと戻り値が受理されることも確認した。Android版liblogへの実書込み・Soong/atest・製品起動時の抑止は未検証。通常設定と調査buildでの解除方法は`../tis/INTEGRATION.md`、初期化の責務は`DESIGN_JA.md`へ記載した。

# 2026-10-23 容量上限近傍の矛盾検出と反復入力の保持量判定（#116）

- 同版同番号の長い矛盾入力を実保持量の増加と誤判定していた処理を修正した。追加payloadを保持しない入力を容量拒否で遮断せず、PMTの旧ES/CA事実・EITの旧完成根拠を既存の不整合処理で失効させる。版置換と新規保持の容量拒否は維持する。
- JNI内の期限処理、保持量予測、版受理・派生fact失効・証拠置換へ同じ入力時刻を渡す。
- 上限近傍のPMT/EIT矛盾回帰2件を追加し、修正前の両試験の失敗と修正後の成功を確認した。CRCと構造が正常な異なる長さのsectionを用い、旧ES/CA失効・旧EIT完成取消・保持量不増・新版回復を確認する。
- 少数保持とSI/EIT各8192表保持で、PAT/PMT/EIT計6000入力・38版更新の回帰兼計測試験を追加した。非増加入力の容量判定と期限前のEIT失効確認で全走査を省き、保持量の第二台帳・worker・queueは追加しない。新規保持・増加時と実際の期限到達時には既存trackerを走査する。
- Rust 1.81 x86_64 hostでworkspace 195試験が成功。release計測コマンドは `cargo test --manifest-path arib_si_engine_rs/host_ci/Cargo.toml --release --lib retention_capacity_repeat_and_version_update_workload --locked -- --nocapture`。各8192表の6000入力は全走査時1,730,260μs、修正後4,847μs、修正後の再測定5,426μs。少数保持の修正後は4,427〜4,560μs。表の初期投入も含む修正後の試験プロセス全体はuser CPU 1.275400秒、system CPU 0.041832秒、実経過1.319581秒であり、6000入力区間だけのCPU時間とは扱わない。
- 数値は同じホストの単発比較で、CIの速度閾値や実機処理時間の保証にしない。Android/Soong・atest/VTS・実機CPU負荷・対象放送全体の上限収容性は未検証。

# 長周期SIの正常反復とEIT受信断の適用範囲（#116）

- 60秒の受信断失効を現在p/f actualだけに限定し、schedule・other・nextの表を時間だけで消さない。公開ARIB TR-B14 3.8-E1のschedule基本繰返し群360秒の例も照合した。60秒を規格共通の寿命とは扱わない。
- 長周期表の同版同内容の反復と未受信sectionの追加で、完成・未完成の旧証拠を消さない。同版でも受信断後に既存section内容が変わった場合は当該表を再同期し、EITの派生event・safe sectionも同時に置換する。入力ごとの版受理・派生fact失効・証拠置換は同じ受信時刻で判定し、処理途中での期限到達による判定不一致を防ぐ。
- 360秒間隔の複数section、完成後の反復、schedule/other/nextの保持、現在p/fだけの失効をhost回帰試験で検証した。追加3試験が修正前に失敗することを確認し、Rust 1.81の修正後workspace全192試験と全targetのClippy（警告をエラー扱い）が成功。4MiB/8192の保持防御値の全対象放送に対する収容性と実機長時間視聴は未検証。

# ライブSIの継続保持と表単位の受信断処理

- JNI parserの60秒周期・累積4MiB/8192 sectionによるSI/EIT/放送時計の全消去と、上限超過後の入力拒否固定を廃止した。
- 一般SI・EIT各ownerの既存trackerから実保持section証拠量を判定する入口を追加した。同版反復・不正入力を累積課金せず、版置換時は旧版を差し引き、保持上限超過時は新規入力だけを拒否する。防御値の数値自体は放送収容性の実測保証ではない。
- EITのtracker重複を一般SI collectorから除き、EitInstancesだけで完成判定・保持・受信断時の退役を行う。一般SIとEITの保持枠を分けた。
- 一般SIは受信断後に対象表の5bit版番号だけを再同期し、他表・時計を保持する。受信断中に同じ版番号へ戻る場合も対象表だけ再取得する。EITの現在p/f actualは表単位の最終採用受信から60秒の不在で退役する。collectionGenerationはEIT受信断時だけ更新し、Kotlinが再取得前の旧削除区間を流用しないようにした。世代枯渇時の異常隔離を維持した。
- full/bounded snapshot、10分相当の期限境界、旧累積上限を超える反復入力、保持byte/section上限、上限後の置換・再受理、不正入力、EIT表単位の退役・再同期、SI表の半周差再取得を実ロジックで検証する回帰試験を追加した。旧全消去を正解とする試験・設計記述を置換した。
- Android/Soong build・atest・実機での長時間視聴は未実施。Codec/MediaSync停滞とBS ECM/EMM失敗の原因解消を意味しない。

# 2026-10-22 CAS実効要否とprovider-data検証の整合

- Program/Channel共通のCAS根拠検証からraw CA記述子の有無との同値条件を除き、全ESの非スクランブル指定でPROGRAM ECMが無効になる場合も意味factとraw根拠を保存する。
- CAS必須でECM候補がない場合、およびCAS不要でESに実ECMがある場合の拒否を維持する。全ESを持たない保存形式で実効CAを再計算しない責務を設計正本へ明記した。保存schema、JNI、Kotlin DTOの追加・変更はない。
- 実際のservice discovery算出からProgram/Channel builder、保存値の再検証まで通す回帰試験を追加した。記述子なし、PROGRAM/ESの0x1FFF、全ES/一部ESの上書き、ES実ECM、ESなし、および矛盾したCAS要否を確認する。
- Rust 1.81.0で旧実装に対する回帰試験の失敗を確認し、修正後のhost workspace全184試験、workspace全targetのClippy（警告をエラー扱い）、変更Rustファイルのrustfmt検査を通過。Android/Soong build、device atest/VTS、実機の初回スキャンは未実施。
# 2026-10-19 SIスナップショットのJNI Listメソッド探索削減

- `jvm_snapshot_generated.rs`の`object_list`と`int_list`で`java/util/ArrayList.add(Object):boolean`のmethod IDを同一リスト構築中に一度だけ解決し、子要素ごとのメソッド探索を避ける。
- `JMethodID`は取得元classローカル参照の有効期間内のみ使用し、`call_method_unchecked`は固定シグネチャと`JValue::Object`だけを渡す。JNI例外は既存の`JNI_OUTPUT`写像のままにする。共有グローバルcache、追加worker、snapshot複製は導入しない。
- Rust JNIのホストCIと型検査は実施対象。Android/Soong実ビルドとJNI性能の定量比較、長時間再生の改善検証は未実施であり、ログ抑制だけで`FindClass`・`GetMethodID`が不要になるとは表明しない。

# 2026-10-09 PR #186 nativeCreate例外生成前のregistryロック解放

- nativeCreateはregistryロック内でhandleまたは既存typed failureだけを確定し、guardを解放した後に共通throw_si_failureからJava例外を生成する。handle枯渇とregistry poisonの両分岐でJVM処理をロック外へ移した。
- 公開戻り値、例外reason、handle割当、poison記録は維持し、新しいowner・wrapper・状態は追加しない。64bit handle空間の実機枯渇やdeadlock再現を根拠にした修正ではない。
- ローカルは差分とRust 1.81整形を確認し、build・試験は既存ARIB SI host CIへ委ねる。Soong/device atest/VTS/実機確認は未実施。

# 2026-10-09 Program normalize未使用APIの削除

- 本番呼出元のないProgram normalizeのKotlin facade・native宣言・JNI export・Rust公開関数を削除し、設計のAPI一覧も揃えた。
- 既存の境界試験は本番Program builder・key抽出・共通validationへ接続し、Program更新時のcleanup・再収集とkey抽出に必要な内部helperを維持した。互換migrationや代替ownerは追加しない。
- ローカルは差分・参照・整形を確認し、buildと試験は既存CIで検証する。Soong/device atest/VTS/実波は未実施。

# Kotlin生成物のEOF整形

- generatorの最終出力を末尾LF一つへ正規化し、全Kotlin生成物へ反映した。DTO schemaとSI契約は不変。再生成整合性は既存CIへ委ねる。

# Partial Reception Descriptorをtyped snapshotへ接続

- 地上デジタルNITのPartial Reception Descriptor (0xFB)を解析し、列挙SIDだけを`ServiceSemanticFacts.partialReception=true`とする。service_type=0xC0単独では推定しない。
- Rust runtime snapshot DTO、JNI object生成、生成Kotlin DTO、Kotlin mapperまで同じtyped factを接続した。
- TISがこのfactをone-seg登録可否と`TYPE_1SEG`投影に利用できるようにした。

# collection registry取得の待機拒否

- Make collection try-snapshot registry acquisition non-blocking while preserving typed poison and invalid-handle failures.
- 既存typed failureと共有snapshot契約を維持する。検証はCIへ委ね、Soong/VTS/実機確認は未実施。

# r51_pr91_review_truncated_loop_and_identity

- event loopがsection残量を超えても、受信境界内の共通descriptor解析と全bytesの診断保持を行う。未受信部分を補完せず、構造不正状態を維持する。
- 時刻状態のstable identity判定を診断とbulk出力で共有。DEFINED/UNDEFINED_TIMEだけがキーを持ち、不正時刻でもraw event_idと記述子事実は残す。実parserからbulk出力までの4状態の回帰試験を追加。
- 検証結果はPRへ記録する。Android/Soong実体build・実機VTSは未実施。

# r51_pr91_review_descriptor_source_text

- provider-dataのsourceDescriptorを一方向の診断表記と明記。codec/descriptorの意味判断は既存の型付き事実を用い、セミコロン文字列を逆解析する第二protocolを設けない。
- Rust実装の変更はない。TIS通常bulkでの除外eventの完全な記述子事実保持と検証結果はTIS変更履歴およびPRに記録する。

# r51_pr91_review_publication_boundaries

- 構造検査に失敗したsectionのeventをProgram候補から除き、診断は通常snapshotに残す。Mapperへ実際の収集profileを渡し、媒体の暗黙固定を除去する。
- 再試行区間全体を現在のauthoritative区間で確認し、現在のキーを使用する。再試行がある場合はfingerprint一致で省略しない。重複した旧retry設計を正本参照へ統一する。
- 回帰試験4件を追加。検証結果はPRに記録する。Android/Soong実体build、device atest、実機VTSは未実施。

# r51_pr91_review_fact_boundary

- EITの公開window/削除判断をRustからKotlinへ移し、共通SectionTrackerを使うcurrent/next別受信事実とcollection世代だけをbulkへ出す。CAS根拠は現行buildで必須、旧保存値normalizeではnullableを維持。countryCode/video.languageのschema境界をRustと共有corpusに揃える。
- 検証: GitHub ActionsでSI host、TIS host（Kotlin 180件）、HAL hostのunit tests/Clippy/型検査、VTS profile検査が成功。production Rustの整形差分も反映した。Android/Soong全体、AIDLサービス実体試験、実機VTSは未実施。

# r51_pr85_stack_provider_result_failure_contract

- JNI `ProviderDataResult`のclosed field集合とsuccess/failure時の値制約を設計正本へ固定した。既存Rust/Kotlin wire形状と一致させ、第二failure protocolは追加していない。
- production codeは変更していない。Rust test、Android/Soong build、device確認は未実行。

# r51_pr85_stack_epg_policy_boundary

- codec共通部品とCAS根拠schemaをAndroidのlibrary/test入力へ登録し、hostのみの入力追加で終わらないよう統合定義を補正する。

- TIS-041/R07のPCE構成をASCとADTSで共通解析し、二重音声のchannel countと元commentを保ったASCを取得する。SI収集stateに依存しない有限JNI probeを追加し、不完全入力と不正構成を区別する。

- MPEG-4音声の拡張profile番号をISO原表で追加照合。階層的AAC profileの併存とASCのcore AOTを区別し、暗黙SBR/PSの不存在を推測しない。

- TIS-015/U-07/N07に関連するactual/otherの必須scopeを修正。他TSのPMTや現在TSのSDT-otherを待ち続ける条件を除去し、NIT-otherは観測全instanceの完成を要求。同一版PMT矛盾では旧ES/CA事実も退役。

- TIS-041/SI-012に関連するcodec記述子の型付き事実を追加。AVC profile/level、MPEG-4音声の別体系profile、ALS、ASC原bytesを通常snapshotとprovider投影へ接続し、不正・未知の音声をAACへ昇格しない。

- 字幕言語をnull予約欄へ限定し、現在の公開判断を保存境界から除外した。Rust/schema/共有境界資料を同時更新。

- TIS向けcollectionに60秒・4MiB・8192入力sectionの上限を設定。容量超過時に事実を破棄して明示的失敗を返し、期限時にprofileを維持して再収集。

- 表scope別の完成・版逆行・同一版矛盾を追跡し、EITの未完成新版による誤削除を防止。通常bulkへinstance状態を追加し、BAT scopeとPartial判定をrequired集合へ統一。

- CAS保存根拠の16進表現を既存CA共通処理へ集約し、core Clippyの警告を解消。

- #87 D12/D03 / SI U-01・TIS-025: TIS向けEPG保存policyをpure EIT解析・サービス解析から独立させ、JNI facadeで組み合わせる。永続identity採用・公開scope・削除判断をproduct_policyに集約する。
- 同一event IDの開始時刻移動で旧区間が欠落しないようunionを修正し、以前の区間から新しい区間までを更新する試験を追加する。Channel登録済みのサービスへ初回Programを作成できるよう設計の前提を統一する。

# r51_pr85_stack_unique_series_projection

- #87 D06/D07 / TIS-053: v1の単一series契約を正式に固定し、複数記述子の先頭を採用しない。通常seriesはnull、全候補は同じRust型で検証して診断拡張へ保存する。TISは候補JSONを透過保持し、系列ID・話数を勝手に関連付けない。

# r51_pr85_stack_cas_evidence

- #87 D10 / SI U-17・SI-007: PMT/CA解析状態とprogram/ESのCA根拠を、Rust所有のcasFacts containerとしてProgram/Channel両方へ保存する。Kotlinにはcanonical JSONを透過保持し、既存cas DTOと旧v1の読込互換を維持する。保存値をcurrent policyの代替元へ使わない。

# r51_pr85_stack_canonical_candidates_and_truncation

- #87 D09/D14 / SI U-15: 多言語候補配列をcanonical出力とSchemaの必須要素にし、旧v1省略形は正規化入力としてのみ受理する。正式型・空配列規則・共通fixtureを同期する。
- 上限超過時は言語候補を削除せず、設計へ列挙した順に本文をUTF-8境界で短縮する。切詰め後の上限、言語保持、繰返し生成と再正規化のbyte決定性を試験する。

# r51_pr85_stack_closed_diagnostic_scope

- #87 D08 / SI U-14: 診断scopeの未知key許可規定を、version 1のnested DTO閉鎖規則に統一する。Rust serde型・JSON Schemaの既存拒否動作と契約を一致させ、未知scope項目を含む共通境界入力をRust/JNI/Kotlin/Schemaの回帰試験へ追加する。
# r51_pr85_review_20260909

- EITの媒体別公開条件をRustの受理経路から除き、TISの公開時判定へ移した。更新区間へ元section番号を渡し、衛星の除外sectionから番組削除を行わない。
- EITの表識別子、版、現用・次表、受信済み・欠落section、構造検査結果、完成・不整合を通常bulk JNIへ追加した。現用と次表を分け、版更新時は前版の受信状態を継承しない。
- 未知記述子のUnsupportedValueと構文破損を区別し、診断を元の分類のまま保持する。構文破損だけが削除を抑止する。
- DiscoveryのPartialを必須TableRequirementStatusの完成有無から導出し、BATの観測済みtransport範囲を任意要件として返す。
- 反例試験を追加。手元にRustコンパイラがなくRust試験は未実施。Android build、atest、CTS/VTS、実波も未実施。

# r51_pr85_diagnostic_language

- SI U-24の残存するEIT・記述子診断本文を日本語へ統一。構造化status・field名は維持し、保存経路と共通fixtureも同時更新する。

- SI U-24: provider-data上限超過結果とVTS hostの入力エラーを日本語へ統一する。CLIの16進入力はASCII検証後に分割し、多byte文字の途中をsliceしてpanicしない。
- VTS hostのCRC検査も既に解析したSectionHeaderを使用する。
- Rust workspace全target試験が成功した（core150、JNI13、VTS host入力境界1）。Android実機試験は未実施。

# r51_pr85_service_semantic_boundary

- SI U-09: 通常bulkのservices/CA/PMT対応表を廃止し、ServiceSemanticFactsへサービス名、Provider名、PMT/PCR値、service-scoped CA descriptorを集約する。CATはサービスに属さない独立fact、transportはmetadataとSDT actual範囲を持つ意味snapshotとして渡す。
- SI U-10/U-11: NIT由来network/TS名・remote keyをJNIへ出し、service/provider/transport名の未取得nullを空文字へ変換しない。
- SI U-13/SI-012の通常codec生成: PMT stream_typeから既存codec名とkindを求める処理をpure coreへ移す。decoderの製品対応判定はTISに残す。ALS等の追加signaling認識はこの変更の対象外。
- Rust workspace全target check、SI core150件、JNI13件、Kotlin本番/試験コンパイルと実JNI host JUnit147件が成功した。SDT更新によるnull/空文字の差とNIT metadataの通常snapshotへの伝達を確認した。Android実機試験は未実施。

# r51_pr85_raw_descriptor_publication

- SI U-03: parental_ratingの長さ不正・切断では正常ratingを部分採用しない。未対応country byteを置換せずdescriptor単位のentries・raw全体・解析状態へ保持し、正常ratingへの昇格を抑止する。通常ratingのparseStatusも元のdescriptor状態から決める。
- SI U-19: parental/unknown descriptor全体の構造化事実をRust生成JSONとしてbulk、Kotlin、provider-dataまで透過保持する。Rust型とJSON Schemaで値域・raw長・構造を検証し、容量上限時には診断として削除数を残す。
- SI-001: event診断要約に各descriptor群の数と主要値を出し、event group/linkage/unknownを件数だけに縮約しない。
- SI core150件、JNI13件、JSON Schema共通corpus16件、実JNIを使うKotlin JUnit145件が成功した。正常・不正長・未対応country・切断を混在させた実EITと80-byte未知descriptorの保存/再正規化を確認した。Android実機試験は未実施。

# r51_pr85_pmt_and_clock_facts

- SI U-08: descriptor loop構文検査をpure coreへ移し、JNIとPMT解析で共有する。不正PMTの部分ES/PCR/CAを正常snapshotへ昇格せず、required PMT完了はPCR有無から独立したPMT構文状態で判定する。
- SI U-12: PMTが構文的に成立してもprogram/ESの不正CA descriptorがあればcaDescriptorsResolvedをfalseとし、原因診断を残す。SI U-06: Data Component Timing=11のraw値を保持し、reserved診断を意味snapshotへ渡す。
- SI U-22/SI-015: TDT/TOT解析をpure coreへ移し、JNI入口で得た共通SectionHeaderを長さ・CRC検証まで共有する。TOTのdescriptor loop構文も検証し、壊れた時計事実を公開しない。
- SI core単体試験149件、JNI単体試験13件が成功した（時計試験3件をJNIからcoreへ移動し、回帰試験5件を追加）。Android実機試験は未実施。

# r51_pr85_provider_boundary_corpus

- SI U-14の既知欄: descriptor診断のmessage文字数、rawPrefixHexの長さ・16進形式、SectionScope識別子の値域を保存境界で検証する。生成側もmessage上限を守る。未知scope keyの設計変更は別のstacked PRで扱う。
- SI-014: 不正UTF-8、JSON破損、必須欄欠落、禁止派生欄、診断上限、識別子・周波数・CS110 selectorの15ケースをRust、実JNIを使用するKotlin、JSON Schemaで共用し、fixtureのbyte一致をCIで検査する。
- SI core単体試験141件、JNI単体試験16件、共通corpusのJSON Schema検証15件、TIS host JUnit144件が成功した。Android実機試験は未実施。

# r51_pr85_descriptor_language_channel_validation

- SI U-25: component/audio componentのISO 639固定欄を3文字のASCII英字として検証する。不正な主・副言語は正常metadataへ昇格せず、元のdescriptor範囲とUnsupportedValue診断を残す。長さ不正とは区別する。
- SI U-18: CS110のstream selectorをNONE/nullへ限定し、TSIDとの組合せをrequest・stored境界とJSON Schemaで拒否する。
- Rust 1.81のSI core単体試験140件、JNI側単体試験16件が成功した。Android実機試験は未実施。

# r51_pr85_convention_reference

- SI U-23: READMEから存在しないmodule固有CODE_CONVENTION.mdへの参照を除き、実在するGLOBAL_CODE_CONVENTION.mdへ接続する。
- 参照先が実在することを確認した。

# r50ef_review_followup_4

- Program provider-dataから派生表示値`freeCaMode.text`とrelease固有component診断を除去し、production builder出力とschema検証fixtureを同じ値へ固定した。
- series descriptorの`expire_date_valid_flag`と16-bit MJDを保持し、canonical `expireDate`をintegerまたはnullとしてRust/Kotlin/schemaで統一した。
- EIT component/audio-component descriptorの映像形式、音声構成、sampling、根拠descriptorとlinkage private-data prefixをbulk transactionへ保持した。
- Android/Soong build、atest、CTS、VTS、実機確認は未実施。本commitのRust/Kotlin host検証はPR checksを正とする。

# r50ef_review_followup_3

- Program provider-dataはTISのpublish境界でtyped requestを組み立て、Rustのclosed Serde DTOが検証してcanonical保存形式へ変換する境界へ戻した。bulk SI transactionをTvProvider保存形式へ結合せず、未publish eventの先行encodeを避ける。
- ARIB content descriptorの2つのuser nibbleを結合した保存値を0..255の1 byteとして扱うschema / validator修正は維持した。
- Android/Soong build、atest、CTS、VTS、実機確認は未実施。本commitのRust/Kotlin host検証はPR checksを正とする。

# r50ef_review_followup_2

- Program provider-dataを、bulk transactionと同じRustのEIT event / service semantic facts / descriptor診断から直接canonical encodeする形へ変更し、Kotlin `programRequest` とJNI再parse経路を削除した。
- ARIB content descriptorの2つのuser nibbleを結合した保存値を0..255の1 byteとしてschemaとvalidatorに固定した。
- Android/Soong build、atest、CTS、VTS、実機確認は未実施。本commitのRust/Kotlin host検証はPR checksを正とする。

# r50ef_review_followup

- bulk snapshotを一回取得したcollector stateから型付きSerde DTO群へ直接投影し、手組みJSONの再parse、read回数`snapshotGeneration`、CAS用service/CA複製、private section保持、discovery stage別readを削除した。
- discovery profileをTISから明示設定し、固定必須tableとprofile別optional tableを`TableRequirementStatus`一集合で表す形へ整理した。
- ARIB SI/EPG文字列のstrict/lossy処理を一つのdecoder coreと`ErrorPolicy`へ統合し、MPEG-2/ARIB SIの`section_length`を内部12-bit固定APIへ変更した。
- parental ratingはARIB raw byte一つだけを保持し、service component DTOはcanonical elementary streamからKotlin投影するためbulk JSONから重複出力しない。
- Android/Soong build、Rust unit test、atest、CTS、VTS、実機確認は未実施。静的差分・schema fixture一致・構文参照検査のみ実施する。

# r50ee98_provider_contract_residual_fix

- `ChannelProviderDataV1` schemaから`inputId` / `backendHint` / `RELATIVE` / `65535` TSIDを除去し、`NONE -> null` / `TSID -> 0..65534`の組合せを機械検証する契約へ修正した。
- `ProgramProviderDataV1` schemaからprocess-local `diagnostics.currentProgram` とrelease/runtime capability値 `r51PlaybackSupported` / `liveViewableClaim` を除去し、同名fieldを明示的に拒否するようにした。
- unsupported codecのprovider-data整合確認データを新schemaへ同期し、`arib_si_engine_rs/DESIGN_JA.md` のservice_type・provider-data責務をTvProvider投影正本と一致させた。
- 実装コード変更なし。JSON構文確認と静的差分確認のみ実施し、Android/Soong build、Rust unit test、atest、CTS、VTS、実機確認は未実施。

# r50ee97_future_wording_and_wallclock_research_fix

- `arib_si_engine_rs/DESIGN_JA.md` の r51/r53 表現を、現行仕様・現行ライブ視聴対応・予約追従接続時の設計正本固定条件へ補正した。
- コード実装変更なし。Android/Soong build、Rust unit test、atest、VTS、実機確認は未実施。

# r50ee96_doc_responsibility_scope_final

- `arib_si_engine_rs/DESIGN_JA.md` の `完了条件` / `単体テスト` / `受け入れ判定` / `期待値テストデータ` 表現を、設計対象範囲、入力境界、schema整合確認データの表現へ補正。
- `arib_si_engine_rs/README_JA.md` の `完了条件` 表現を `設計対象範囲` に補正し、README が完了判定正本に見えないよう整理。
- provider-data schema / canonical encode / 署名 / 保存上限 / 診断schema の正本性は維持し、完了判定やテスト実行手順の正本ではないことが読める構成に整理。
- コード実装変更なし。Android/Soong build、Rust unit test、atest、実機確認は未実施。

# r50dx10

- r50dx10 では TIS 側テストの `TsPid` 型化追随のみを実施し、Rust provider-data 本体の追加変更は行っていない。
- r50dx の provider-data 失敗 result 化と旧 `canonicalGenres` 削除、および r50dx7 の `LivePlaybackSnapshot` 境界の完了条件は維持した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。

# r50dx9

- r50dx9 では TIS フェーズ5のみを実施し、Rust provider-data 本体の追加変更は行っていない。
- r50dx の provider-data 失敗 result 化と旧 `canonicalGenres` 削除、および r50dx7 の `LivePlaybackSnapshot` 境界の完了条件は維持した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。

# r50dx8

- r50dx8 では TIS フェーズ4の資源制御のみを実施し、Rust provider-data 本体の追加変更は行っていない。
- r50dx7 の `LivePlaybackSnapshot` 境界、および r50dx の provider-data 失敗 result 化と旧 `canonicalGenres` 削除の完了条件は維持した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。

# r50dx7

- r50dx6 のフェーズ1・2完了条件を維持し、TIS フェーズ3用に `LivePlaybackSnapshot` を追加した。
- Rust native transaction 由来の bulk snapshot から、ライブ視聴用の service / PMT / CAT / CA metadata / 診断情報を一括取得する Kotlin 境界を追加した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。静的確認のみ実施した。

# r50dx6

- r50dx6 では TIS 側フェーズ2未達の是正のみを実施し、Rust provider-data 本体の追加変更は行っていない。
- r50dx の provider-data 失敗 result 化と旧 `canonicalGenres` 削除の完了条件は維持した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。

# r50dx5

- r50dx5 では TIS 側フェーズ2未達の是正のみを実施し、Rust provider-data 本体の追加変更は行っていない。
- r50dx の provider-data 失敗 result 化と旧 `canonicalGenres` 削除の完了条件は維持した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。

# r50dx4

- r50dx4 では TIS 側フェーズ1・2未達の是正のみを実施し、Rust provider-data 本体の追加変更は行っていない。
- r50dx の provider-data 失敗 result 化と旧 `canonicalGenres` 削除の完了条件は維持した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。

# r50dx3

- r50dx3 では TIS 側フェーズ2未達の是正のみを実施し、Rust provider-data 本体の追加変更は行っていない。
- r50dx / r50dx2 の provider-data 失敗 result 化、旧 `canonicalGenres` 削除、型化済み Kotlin 境界の完了条件は維持した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。

# r50dx2

- r50dx2 では TIS 側フェーズ2未達の是正のみを実施し、Rust provider-data 本体の追加変更は行っていない。
- r50dx の provider-data 失敗 result 化と旧 `canonicalGenres` 削除の完了条件は維持した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。

# r50dx

- Program / Channel provider-data 生成失敗時の `{}` 成功扱いを廃止し、JNI result に `success`、`errorCode`、`errorMessage` を追加した。
- 保存用 Program provider-data schema / serde model / 期待値データから旧 `canonicalGenres` を削除した。
- 不正 provider-data request が失敗 result になり、空 JSON を返さないことを単体試験に追加した。
- Android/Soong build、Rust単体テスト、atest、VTS、CTS、実機確認は未実施。JSON 構文確認と静的差分確認のみ実施した。

# r50dc

- TIS 側テストの provider-data raw bytes 境界追随に合わせ、arib_si_engine_rs 側の設計・実装変更は行っていない。
- Android/Soong build、Rust単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。静的差分確認のみ実施した。

# r50db

- provider-data の既存データ入力境界について、`rawBytes` の意味、invalid UTF-8 / malformed JSON の扱い、署名対象を DESIGN_JA.md に補足固定した。
- Rust provider-data API の normalize / signature / key extraction / current-program diagnostics 入力を `&str` から `&[u8]` へ変更した。
- JNI の該当 provider-data API を `JString` ではなく `JByteArray` 受けに変更し、Kotlin 側の `ByteArray` 境界と一致させた。
- Android/Soong build、Rust単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。静的差分確認のみ実施した。

# r50da

- malformed CA_descriptor の詳細診断を CAS discovery snapshot の一次診断として出力するため、CA_descriptor parser が table / PID / service / ES 文脈、理由、raw prefix を保持するようにした。
- Program provider-data 用の `malformedCaDescriptorCount` summary が EIT descriptor 診断件数を誤用しないよう、CA_descriptor 診断の service summary から渡す境界を追加した。
- audio component の unsupported codec 診断にも `r51PlaybackSupported` / `liveViewableClaim` を出力し、video と同じ provider-data 診断形状に揃えた。
- Android/Soong build、Rust単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。静的差分確認のみ実施した。

# r50cz

- ProviderDataResult の JNI JSON 表現を `bytes` / `signature` / `schemaVersion` / `truncated` / `diagnosticsDroppedCount` へ変更し、安定キー抽出結果を result から分離した。
- ProgramProviderDataV1 の component schema / serde model に unsupported codec 診断 field を追加した。
- ProgramProviderDataV1 diagnostics に `malformedCaDescriptorCount` summary を追加した。

## r50cx
- r50cw 静的再確認で残っていた Program provider-data の nested unknown key 保持未達を修正した。
- 既存 JSON v1 の正規化時に top-level だけでなく、`programKey`、`timing`、`source`、`cas`、`ratings[]`、`genres[]`、`components.*[]`、`diagnostics.*` 等の nested object 由来 unknown key も `diagnostics.rawProviderDataExtensions[]` へ正規化するようにした。
- bulk transaction JSON に `snapshotGeneration`、`ingestSequence`、`parserDiagnostics` を追加し、TIS の用途別 transaction DTO と同一 native state で対応させた。
- Android/Soong build、Rust単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。静的差分確認のみ実施した。

## r50cw
- r51リリース前の設計・実装不一致のうち、Program provider-data の未知キー保持、provider-data 切り詰め診断、extended_event 空項目名の許容、README旧情報の整理を実装した。
- 既存 JSON v1 の top-level unknown key は正規化時に `diagnostics.rawProviderDataExtensions[]` へ移し、新規 canonical 出力で無言破棄しないようにした。
- hard limit 超過時は `PROVIDER_DATA_TRUNCATED` 診断、上限値、dropped count を保存するようにした。
- Android/Soong build、Rust単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。静的差分確認のみ実施した。

## r50cv
- r50cu 推奨案A固定後の未達1〜8に対し、実装側を設計へ合わせた。
- provider-data builder 入力を `maleicacid.tv.programRequest` / `maleicacid.tv.channelRequest` の Rust serde request 型へ分離し、保存用 schema と分けた。
- Rust provider-data API の手書き Value parser と default 合成経路を削除し、serde parse と明示検査へ寄せた。
- DescriptorDiagnosticV1 は TIS typed DTO を廃止し、Rust 生成 canonical JSON の不透明保持境界へ戻した。
- Program stable key は Kotlin 生成ではなく Rust JNI `nativeBuildProgramKey` へ統一した。
- Android/Soong build、Rust 単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。

## r50cu
- 推奨案Aに従い、provider-data の受け渡し境界を DESIGN_JA.md に固定した。
- TIS から JNI へ渡す JSON は保存形式ではなく Rust serde 型への受け渡し用形式であり、型、検査、正規化、署名、識別子抽出は Rust が所有することを明記した。
- 実装修正は行わず、固定後の設計と実装の不一致は別レポートで抽出した。

## r50ct
- r50cs 設計・実装不一致レポートのうち、境界整理対象の TIS provider-data input JSON 手組み問題を除き、デグレ1件と未達6件を設計に合わせて修正した。
- DescriptorDiagnosticV1 は TIS が JSON array を parse / rewrite せず、Rust 由来 canonical JSON を opaque string として Rust provider-data builder へ返す形にした。
- Program provider-data builder の必須 source / cas 検証、freeCaMode / series / audioLanguages / components の欠落値拒否を強化した。
- Android/Soong build、Rust 単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。

## r50cs
- r50cr 設計・実装不一致レポートの10件を、未達とデグレを区別した上で全件修正した。
- Rust bulk event DTO を nested `programKey` / `serviceKey` / `timing` 形へ寄せ、手書き巨大 JSON 境界を `serde_json::json!` 生成へ変更した。
- EIT component/audio_component descriptor だけで ES PID を捏造しないよう `esPid=null` とし、TIS 側で PMT service component と一致した場合だけ provider-data components へ統合するようにした。
- Channel provider-data build / extract は schema と required 欠落を拒否し、program extractedKey は JSON programKey 文字列へ変更した。
- Program provider-data の source/cas root-level fallback と videoFormat fallback を削除した。
- Android/Soong build、Rust単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。

## r50cr
- r50cq 設計・実装不一致レポートの残件1〜7に対応した。
- bulk event DTO の content genre / parental rating 境界を構造化名へ寄せ、旧 `broadcastGenre` 文字列表現と旧 `rating` / `rawRating` field を通常境界から外した。
- DescriptorDiagnosticV1 は Rust 生成 canonical JSON を TIS が透過保持する経路へ戻し、Kotlin 側 field-by-field 再構築によるデグレを解消した。
- provider-data API の programKey 欠落時ゼロ key 生成と、旧 descriptor diagnostic field alias 受け入れを拒否するようにした。
- Android/Soong build、Rust 単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。

## r50cq
- r50cp 設計・実装不一致レポートの残件1〜8に対応した。
- Program provider-data へ DescriptorDiagnosticV1 を保存する経路を復旧し、r50以前の旧 flat provider-data 入力を normalize / extract 系 API から拒否するようにした。
- EIT section 由来 source を bulk event DTO から TIS provider-data へ渡し、DescriptorDiagnosticV1 生成は provider_data.rs の serde struct を使う形へ寄せた。
- 旧 descriptor dump helper を test cfg に閉じ、通常 source の旧診断断片生成経路から外した。
- Android/Soong build、Rust 単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。

## r50cp
- r50co 設計・実装不一致レポートの残件1〜7に対応した。
- Channel provider-data の tune 形を設計どおり `deliverySystem` / `frequencyHz` / `streamId` / `streamIdType` へ統一し、旧 `system` / `streamSelector` 形を schema と実装から削除した。
- provider-data builder の旧 descriptor diagnostic container fallback と、Rust 側の旧 flat event helper / 孤立 `#[no_mangle]` 残骸を削除した。
- Android/Soong build、Rust 単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。

## r50co
- r50cn 後の設計固定に従い、r50 以前の provider-data 互換入力経路を廃止した。
- channel tune 復元 API は JSON v1 だけを受け、`;` 区切り key-value 形式を解析しないようにした。
- Program provider-data の入力 DTO も `programKey` object を使う形へ寄せ、旧 key 文字列入力を通常経路から外した。
- DescriptorScopeV1 の `name` は任意、`parseStatus` は必須であることを DESIGN_JA.md に固定した。
- Android/Soong build、Rust 単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。

## r50cn
- r50cm 設計・実装不一致レポートの残件1〜3に対応した。
- EIT component_descriptor / audio_component_descriptor 由来の構造を provider-data components へ渡し、service components と component_tag で統合するようにした。
- DescriptorDiagnosticV1 の Kotlin rawJson 再投入経路を削除し、型付き DTO から JSON を再構成する境界へ変更した。
- EIT section の version / sectionNumber を DescriptorDiagnosticV1 scope へ保持するようにした。
- Android/Soong build、Rust 単体テスト、Kotlin compile、instrumentationテスト、atest、VTS、CTS、実機確認は未実施。

## r50cm
- r50cl 設計・実装不一致レポートの残件1〜8に対応した。
- program provider-data の genres[] に TIS が直接設定した canonical genre を保持できるようにし、free_CA_mode の raw / parseStatus と DescriptorDiagnosticV1 の scope / parseStatus を設計どおり保持するようにした。
- channel provider-data の上限超過時も CAS 状態を保持するようにした。
- DescriptorDiagnosticV1 schema の parseStatus 必須化と provider-data fixture の canonical genre 反映を行った。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50cl
- r50ck の残件1〜5を静的再確認したうえで、残件6〜9に対応した。
- Rust bulk event JSON の `descriptorDiagnostics` を DescriptorDiagnosticV1 配列に直接し、旧診断コンテナを通常境界から外した。
- event diagnostic summary へ旧 descriptor JSON 全体を埋め込まないようにした。
- TIS 側 provider-data fixture と Rust 側 testdata を byte 単位で一致させた。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50ck
- r50cj 設計・実装不一致レポートの残件1〜5に対応し、ProgramProviderDataV1 の relatedItems / linkage / components / descriptorDiagnostics を型付き serde 構造へ寄せた。
- program provider-data の audio / video metadata に schema required の codec を必ず出すようにし、extendedItems の新規出力名を description / text へ統一した。
- hard-limit 時の program provider-data 切り詰めでも CAS 状態と ratings を保持するようにした。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50ci
- r50ch の優先順位 1〜4 を再確認し、serde / serde_json provider-data、schema required field、unknown key 値付き退避、TIS 側 nested DTO 境界は静的に維持されていることを前提に、優先順位 5〜7 を進めた。
- service bulk JSON に `components` を追加し、PMT 由来 ES メタデータを `video` / `audio` / `subtitle` / `data` の provider-data 構造へ渡せるようにした。
- event bulk JSON の `descriptors.components` に空構造を明示し、TIS 側で service bulk JSON 由来 components を上書きできる境界にした。
- event 以外も含めた旧 indexed helper と未使用 bool helper を削除し、通常境界を bulk snapshot と provider-data JNI API に限定した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50cg
- provider-data 生成・正規化を `serde_json` ベースの ProgramProviderDataV1 / ChannelProviderDataV1 構造経由に変更し、既存 JSON 断片の raw 流用をやめた。
- Channel provider-data を `serviceKey` / `tune` / `cas` / `diagnostics` の nested JSON v1 形へ変更し、schema も同形へ更新した。
- bulk event JSON の通常境界から `freeCaText` / `seriesName` / `diagnosticDescriptorJson` 等の flat field を削除し、`descriptors` 配下の構造化 DTO に寄せた。
- event 以外も含めた旧 indexed JNI getter export を削除し、通常境界を `nativeSnapshotBulkJson()` と provider-data JNI API に限定した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50cf
- provider-data 生成・正規化・現在番組診断追記を、既存 JSON をそのまま返す経路ではなく固定順の JSON v1 再出力経路へ寄せ、署名を再出力後バイト列から計算するようにした。
- Channel provider-data に `schema="maleicacid.tv.channel"` を追加し、`arib_si_engine_rs/schema/channel_provider_data_v1.schema.json` を追加した。
- 未対応視聴年齢制限は記述子診断情報ではなく `ratings[]` と `diagnostics.publishDiagnostics[]` に保持するようにした。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50ce
- provider-data / 診断情報の r51 設計固定として、unknown key の扱い、`diagnostics.currentProgram`、ChannelProviderDataV1、未対応視聴年齢制限の格納先を明記した。
- Android canonical genre の Rust 所有を禁止し、旧 `canonicalGenres` event field と `nativeGetEventCount()` / `nativeGetEvent*` indexed JNI getter 群を廃止境界として固定した。
- 実装追随として、bulk event JSON から Rust 由来の `canonicalGenres` を削除し、旧 indexed event JNI シンボルを削除した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50cb
- WP-13対応として、unsupported codec provider-data テストデータを testdata に追加し、`maleicacid_arib_si_engine_rs_test` の data から参照できるようにした。
- schema、試験データ、provider-data v1 の r51確認対象は、tv直下の作業メモではなく `tis/INTEGRATION.md` の r51 ビルド・試験確認ゲートを正とする。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50ca
- WP-12対応として、HEVC-only サービスの 公開可否診断に `UNSUPPORTED_VIDEO_CODEC` を追加し、codecメタデータ認識と r51 平文ライブ視聴の対応宣言を分離した。
- HEVC-only サービスが `NO_SUPPORTED_VIDEO_ES` だけでなく `UNSUPPORTED_VIDEO_CODEC` を持つことを Rust test source で固定した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bx
- WP-09対応として、EIT更新区間JSONに `deletionAuthoritative` を出力し、TIS側の廃止削除判定へ Rust parser の authoritative 判定を伝搬できるようにした。
- EIT schedule other `0x60..0x6F` が r51 Programs publish/delete 対象の snapshot / 更新区間に入らないことを Rust test source で固定した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50br
- WP-05 対応として、PMT由来ESの `dataComponentId`、字幕判定、スーパーインポーズ判定を JNI / JSON snapshot からTISへ渡せるようにした。
- `arib_si_engine_rs` 本体は字幕本文処理を所有せず、字幕本文は TIS 側の別 Rust JNI 境界で `libaribcaption` C API へ渡す分離を維持した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bq
- WP-04 対応として、未知 descriptor を通常フィールドに混ぜず `DescriptorDiagnosticV1` 形の診断へ出すようにした。
- `event_descriptors_to_json()` の descriptor 診断要素を `schema` / `schemaVersion` / `severity` / `code` / `scope` / `descriptor` / `message` を持つ v1 形へ変更した。
- `event_group_descriptor` の `group_type` 変換を、`0x1=shared`、`0x2/0x4=relay`、`0x3/0x5=movement` とする SSOT に合わせた。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bp
- WP-03 対応として、ARIB content_descriptor から r51 明示写像に一致する canonical genre 配列を出力できるようにした。
- event_group_descriptor を `relatedItems`、linkage_descriptor を `linkage`、series_descriptor を series 構造と episode/count 用値として TIS へ渡せる JSON / JNI 経路を追加した。
- EIT `free_CA_mode` を TvProvider scrambled 投影用 boolean と provider-data `freeCaMode` へ渡せるようにした。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bo
- WP-02 対応として、Program provider-data の新規生成を `ProgramProviderDataV1` の top-level schema へ切り替えた。
- 旧 `programKeyB64` / flat フィールド 形式は新規書き込みから外し、読み取り互換と正規化入力だけに限定した。
- `descriptorDiagnostics` は `ProgramProviderDataV1.diagnostics.descriptorDiagnostics[]` 配下の `DescriptorDiagnosticV1` 要素として生成する形へ変更した。
- provider-data が上限を超える場合も `ProgramProviderDataV1` の必須フィールドを維持した切り詰め JSON を生成するようにした。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bn
- WP-01 対応として、`ProgramProviderDataV1` schema から重複していた `DescriptorDiagnosticV1` 定義を外し、`descriptor_diagnostic_v1.schema.json` への外部参照に統一した。
- `descriptor_diagnostic_v1.schema.json` の `$id` を `program_provider_data_v1.schema.json` からの相対参照と整合する URI に変更した。
- provider-data / 記述子診断情報の検証用JSONが schema 検証を通り、Rust 側と TIS 側の複製が バイト単位で同一であることを確認した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bm6
- r50bm5 の確認サマリ不足を受け、リリース物規則違反の人手観点を追加確認した。
- 本モジュールの実装ロジックは変更していない。Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bm5
- r50bm4 の確認漏れ是正として、リリース物規則違反の再スキャンを実施し、残っていた英語自然文コメントと診断文字列を日本語化した。
- 実装ロジックは変更していない。Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bm4
- r50bm3 の仕様固定内容を再確認し、イベントグループを LONG_DESCRIPTION へ出す旧記述が残っていた箇所を provider-data JSON `relatedItems` 保存方針へ統一した。
- 実装コードは変更していない。Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bm3
- 承認済みスコープ拡大の仕様固定として、canonical genre 投影の入力構造、series / イベントグループ / linkage / free_CA_mode / audio language / 視聴年齢制限の provider-data 契約を更新した。
- 実装コードは変更していない。Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認は未実施。

## r50bm2
- リリース物規則違反の追加是正として、provider-data 投影方針に残っていた英語自然文を日本語の現行仕様文へ置換した。
- 仕様 scope と実装 logic は変更していない。

## r50bm
- リリース物規則違反の是正として、CHANGELOG の重複見出し・途中表題・降順崩れを整理した。
- CHANGELOG 以外に残っていた旧版名、作業番号、修正経緯、英語自然文コメントを現行仕様の日本語表現へ置換した。
- 仕様 scope と実装 logic は変更せず、文書・コメント・履歴整理のみに限定した。

## r50bk12
- TIS 側の r51 設計契約未達修正のみで、arib_si_engine_rs の実装変更はない。
- Android/Soong build、Rust 単体テスト 実行、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bk11
- DescriptorDiagnosticV1 の canonical schema を計画どおり `actualRemainingLength` / `rawPrefixHex` を持つ形に更新し、互換用に `remainingLength` / `rawPrefix` も保持するようにした。
- JSON schema、期待値テストデータ、Rust 単体テストの期待値を新 schema に合わせた。
- Android/Soong build、Rust 単体テスト 実行、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bk10
- r50bk8 completion 版からの追加として、provider-data JSON v1 の golden / deterministic 署名 / 上限超過時の代替処理 の Rust 単体テスト を保持し、TIS 側完了条件の テスト可能な境界 と整合する形にした。
- Rust provider-data API の Android/Soong build、Rust 単体テスト 実行、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bk8-rerelease
- r50bk8 TIS / arib_si_engine_rs 追加修正計画の provider-data / EIT authoritative delete / malformed descriptor 境界に対応した。
- `provider_data.rs` を追加し、Channel/Program provider-data JSON v1 の生成、program/channel key 抽出、SHA-256 署名、current-program 診断情報 追記を native API として公開した。
- `NativeAribSiParser` JNI に provider-data build / 正規化 / 抽出 / 診断情報追記 用 entry point を追加した。
- EIT 更新区間に `deletion_authoritative` を追加し、malformed EIT event または 記述子診断情報を含む 更新区間 を 廃止行削除根拠にしない情報を TIS へ返すようにした。
- malformed descriptor loop を検出した section を parser 全体で即破棄せず、collector へ投入したうえで malformed 状態 を返すように変更した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bj3
- r50bj2 後に残っていた設計未固定事項として、ARIB descriptor の length / loop / fragment sequence 不整合を正常フィールドに採用しないこと、extended_event fragment の欠番・重複・last_descriptor_number 不一致を 診断 扱いにすること、malformed EIT event を旧 event 削除根拠にしないことを DESIGN_JA.md に固定した。
- 実装コードは変更していない。Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bj2
- r50bj の Rust provider-data / 診断情報 SSOT 方針と矛盾しないよう、TvProvider 投影方針文書側の旧未固定記述を整理した。
- 実装コードは変更していない。Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bj
- 設計文書上で provider-data / 記述子診断情報の Rust serde SSOT、canonical JSON、署名、JNI boundary、JSON Schema / 期待値テストデータ 方針を固定した。
- 実装コードは変更していない。Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bi6
- Phase B 完了証跡として、既存の SDT / NIT / BAT scope 実装が ONID+TSID / table-specific scope に閉じていることを静的確認した。
- TIS 側 JNI 本番経路から呼ばれる snapshot を bulk ラッパー 経由にし、count + index 型 getter を AribSiEngine public path から直接呼ばないようにした。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bi4
- parental_rating_descriptor の Rust 側出力が ARIB 構造化データと 診断JSON に留まり、Android `TvContentRating` domain / ISDB レーティング文字列 を持たないことを 挙動テスト で固定した。
- malformed length / truncated 視聴年齢制限descriptor が 診断として記録され、Android レーティング projection 文字列を Rust 側に混入させないことを test で補強した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bi3
- サービス 公開可否診断に `pmt_pid_resolved` / `pmt_parsed` / `ca_state_resolved` / `free_ca_mode_resolved` を追加し、TIS が 現在診断情報の完備を理由文字列だけに依存せず判定できるようにした。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bh
- Replaced persistent/product-path `r51_live_claimable` naming with `clear_live_playback_supported`.
- `channel_registration_ready`、`epg_publishable`、`requires_cas`、`unsupported_cas` をサービス公開可否フィールドとして追加し、`registration_ready_snapshot()` が Rust 側の明示的な準備完了フラグに依存するようにした。
- 平文ライブ視聴対応は、transport / サービスの公開可否、登録準備完了、対応映像、平文またはCA情報なしの状態に依存するようにした。スクランブルサービスはチャンネル/EPG公開可能でも、平文ライブ視聴対応とは扱わない。
- Android/Soong build, Rust 単体テスト, atest, VTS, CTS, and real-device checks were not run in this environment.

## r50bg
- サービス単位の登録可能snapshot を通常 channel registration 用 snapshot として公開し、平文ライブ視聴の対応宣言可能 と scrambled unsupported registration を分離した。
- EIT section 更新後の event set が空になった場合も 更新区間 を保持し、TIS が obsolete Programs delete に使える JNI accessor を追加した。
- `arib_si_engine_rs/DESIGN_JA.md` を r51 の サービス単位の登録可能 方針と empty EIT 更新区間 方針に合わせて改訂した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bf2
- r50bf のロジック未達を是正し、ARIB content_descriptor の 表示名 を `<majorName>/<middleName>` 形式に変更した。
- JNI の broadcast genre トークン は `ARIB(0xM/0xN):<majorName>/<middleName>` を返し、supplement text も同じ分類名を保持するようにした。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bf
- PMT の `PCR_PID=0x1fff` を PCR なしとして正規化し、r51 平文ライブ視聴の対応宣言可能 判定で `NO_PCR_PID` reason を出すようにした。
- PMT parse / descriptor-loop malformed 判定を PAT で確定した PMT PID に限定し、`table_id=0x02` 単独では PMT と見なさないようにした。
- `SectionAssembler` を テスト専用 に閉じ、本番経路の `arib_si_engine_rs` は assembled section payload の 意味解析 だけを担当する境界へ戻した。
- ARIB content_descriptor 由来の broadcast genre トークン を `ARIB(0xM/0xN):<表示名>` 形式で JNI から返す accessor を追加した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50be
- CHANGELOG の見出しを `# CHANGELOG` と `## r50be` 形式に統一した。
- arib_si_engine_rs の実装ロジックは r50bd から変更していない。

## r50bd
- r51向け Direct Boot 境界、TvProvider Programs 更新、サービス単位 CAS、AudioTrack write 診断、PTS代替同期 診断、extended event JSON 解析、TIS product integration を更新。

## r50bc4
- r50bc3 完了判定で指摘された証跡不一致を踏まえ、EIT same-version 差分削除の説明コメントを日本語化し、r51 平文ライブ視聴の対応宣言可否の静的証跡対象を整理した。
- Android/Soong build、Rust 単体テスト、atest、VTS、CTS、実機確認はこの環境では未実施。

## r50bc3
- r51の 平文ライブ視聴の対応宣言可否 を transport 単位の公開可否から分離し、 サービスが PMT/PCR, r51対応映像, `free_ca_mode=false`, and no CA_descriptor が r51 視聴可能スナップショット even NIT など transport 単位の検出が未完了でも.
- transport単位のNIT完了条件が未達でも、サービス単位のr51対応宣言可否を確認する Rust 回帰テストを追加した。
- Android/Soong build, Rust unit tests, atest, VTS, CTS, and real-device checks were not run in this environment.

## r50bb7
- TIS が ARIB の視聴年齢制限情報を Android `TvContentRating` へ投影できるよう、構造化した `parental_rating_descriptor` 要素の JNI アクセサを追加した。

## r50bb4
- 検出用 PMT PID を セクションフィルター制御, r51視聴可能サービススナップショットのフィルタリングから独立して取得できるようにした。.
- スクランブルサービスを平文視聴可能チャンネルとして公開せずに、PMT/CAT の CA情報を診断情報と ECM/EMM フィルター設定に使えるよう、JNI/Kotlin に検出用 CAS サービス情報と CA情報アクセサを追加した。
- PAT由来 PMT PID が r51視聴可能スナップショット公開前にセクションフィルターで利用できることを確認する Rust 回帰テストを追加した。
- Android/Soong build, Rust unit tests, atest, VTS, CTS, and real-device checks were not run in this environment.

## r50bb
- 提供された Soong パッチに従い、`libmaleicacid_arib_si_engine_jni` を `product_available: true` から `product_specific: true` へ変更した。
- Android/Soong build, Rust unit tests, atest, VTS, CTS, and real-device checks were not run in this environment.

## r50ba5
- 平文 MPEG-2/AVC 映像サービスの r51対応宣言可否、および audio-only、data-only、HEVC-only、SDT scrambled、PMT program-CA、video ES-CA サービスの除外を確認する r51 テストを追加した。
- short_event、content、component、event_group、linkage、未知 descriptor の保持、診断JSONを確認する descriptor parser テストを追加した。
- 不正な時間範囲、未定義MJD、descriptor loop overflow 診断情報を確認する EIT テストを追加した。
- version 置換と同一version複数section統合を確認する CAT テストを追加した。
- ARIB 文字列診断 entry フィールドを確認するテストを追加した。

## r50ba4
- Rust test module が Soong `libtest` の product image variant を要求しないよう、`maleicacid_arib_si_engine_rs_test` から `product_available: true` を削除した。
- Rust JNI と Kotlin モデルに、`viewable`、`r51LiveClaimable`、r51除外理由を含む r51公開可否診断フィールドを追加した。
- ARIB文字列の損失許容復号診断情報を、集計カウンターだけではなく offset / code-set / reason / replacement の要素として持つ形式に変更し、要約カウンターも維持した。
- 不正な EIT event descriptor-loop overflow は、parse loop を黙って中断するのではなく event 診断情報として保持するようにした。

## r50ba3
- r51 ARIB SI / TvProvider 投影計画の実装を作り直した。
