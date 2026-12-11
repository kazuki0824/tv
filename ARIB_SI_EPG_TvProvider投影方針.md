# ARIB SI/EPG TvProvider投影方針

## 1. 目的

この文書は、`arib_si_engine_rs` が抽出したARIB SI/EPG情報を Android `TvProvider` の標準列と `internal_provider_data` にどう投影するかを固定する。

この文書では、EDCBとEPGStationから補完できた範囲を TvProvider 標準列への投影として固定する。現行仕様で標準列へ自然対応できる値だけを部分投影し、自然対応できない情報は TvProvider 標準列や一般ユーザー向け UI 本文へ投影しない。`internal_provider_data` の schema、key 名、正規化、保存上限、診断情報 schema は `arib_si_engine_rs` のRust serde型・Rust validationと `arib_si_engine_rs/DESIGN_JA.md` を正とし、本書では再定義しない。

## 2. 基本原則

```text
UIに表示させる情報:
  TvProvider標準列へ入れる。

UIに表示させたいが専用標準列がない情報:
  人間向けに整形して Programs.COLUMN_LONG_DESCRIPTION へ入れる。
  完全な構造は internal_provider_data に保存する。

TIS内部だけが使う情報:
  TvProvider の internal_provider_data に置く。

現行仕様でTvProvider標準列へ非投影または部分投影にする情報:
  自然対応できる一部の値だけを標準列へ投影する。
  自然対応できない値は標準列や一般ユーザー向け UI 本文へ投影しない。
  完全な構造は JSON v1 internal_provider_data へ構造化保存する。
```

`internal_provider_data` は、本TISが内部で使う私的データであり、システムTVアプリや他アプリが解釈する前提にしない。保存形式は JSON v1 とし、具体 schema、正規化、安定キー抽出、保存上限は `arib_si_engine_rs` の Rust provider-data serde構造体を SSOT とする。

TvProvider 標準列へ投影する ARIB descriptor 由来値は、Rust parser が構文的に有効な descriptor / event と判定したものに限る。不正 descriptor、fragment 欠落、length 不整合、不正 EIT event 由来の値を title / description / genre / audio / レーティング / long description の正常フィールドとして投影してはならない。これらは JSON v1 診断情報にのみ保持する。

### Channels.COLUMN_TYPE の投影境界

`TvContract.Channels.COLUMN_TYPE` は必須かつ作成後変更不能の放送方式フィールドとして、channel insert時に必ず設定する。値は受信したサービスの正規化済みdelivery systemから決定し、周波数帯、scan候補の由来、backend名、driver名、`service_type`、stream selectorの有無から推測しない。

現行productの写像は次に固定する。

| 正規化済みdelivery system | `Channels.COLUMN_TYPE` | 備考 |
|---|---|---|
| ISDB-T / NIT Partial Reception DescriptorにSID列挙あり | `TvContract.Channels.TYPE_1SEG` | 部分受信サービスと放送SIで確定したserviceだけ。service_type=0xC0単独では判定しない |
| ISDB-T / 上記以外 | `TvContract.Channels.TYPE_ISDB_T` | 地上UHFだけでなく、CATV帯の候補から受信した場合でも実際のtransportがISDB-TならISDB-Tとする |
| ISDB-S | `TvContract.Channels.TYPE_ISDB_S` | BSとCS110を含む |
| ISDB-C | 投影しない | ISDB-C delivery systemは本productの恒久非対応対象とする。CATV周波数帯を走査したという理由だけで`TYPE_ISDB_C`へ写像せず、実transportがISDB-Cならchannel登録対象にしない |

`Channels.COLUMN_SERVICE_TYPE`はARIB STD-B10の`service_type`と同じcodingを保持する別軸であり、`Channels.COLUMN_TYPE`の代用にしない。AOSP `TvContract.Channels`は基礎放送規格に`service_type`が定義されている場合、その規格と同じcodingを使うことを要求しているため、ARIBサービスをAndroid generic `SERVICE_TYPE_AUDIO_VIDEO` / `SERVICE_TYPE_AUDIO` / `SERVICE_TYPE_OTHER`へ意味変換しない。`COLUMN_SERVICE_TYPE`はTEXT列なので、本TISのcanonical保存表現はARIB raw 8-bit値の符号なし10進文字列とし、例えば`0x01`は`"1"`、`0x02`は`"2"`として保存する。channel登録・live viewableとしてどのARIB `service_type`を製品対応するかはTISの製品policyであり、この列のcodingとは分離する。正規化済みdelivery systemを一意に決定できないサービスは、`TYPE_OTHER`や周波数帯由来の値へ丸めずchannel登録可能としない。`COLUMN_TYPE`は新規channel登録時に投影し、既存channelの通常updateには含めない。既存rowの更新と寿命は`tis/DESIGN_JA.md`のsetup/rescan契約を正とする。

`Channels.COLUMN_BROWSABLE`はsystem application向けの可視性列である。通常channelのsetup初期登録では`browsable=0 / COLUMN_INTERNAL_PROVIDER_FLAG1=1`をTIS privateな「初期可視性pending」投影とし、NIT Partial Reception Descriptorで部分受信と確定した`TYPE_1SEG`は`browsable=0 / flag1=0`としてpending対象にしない。`flag1=0`は初期可視性pendingではないことを表し、既存確定rowの可視性を再scanの投影だけで変更してはならない。`ACCESS_ALL_EPG_DATA`のproduct付与条件は`tis/INTEGRATION.md`を正とする。

`COLUMN_BROWSABLE` / `COLUMN_INTERNAL_PROVIDER_FLAG1`の列値意味と`COLUMN_TYPE`の投影は本書を唯一の正本とする。setup terminalに応じたpending rowのcommit/rollback、process終了後の回収、可視化commit失敗時のterminal変換などのruntime state transitionは`tis/DESIGN_JA.md`を正とし、本書では`COMPLETED`等からの遷移を再定義しない。

### EIT時刻のTvProvider投影境界

EIT `start_time` / `duration` の構文、未定義sentinel、時刻状態、stable identityへの昇格可否は `arib_si_engine_rs/DESIGN_JA.md` の「EIT 時刻状態と event identity」を唯一の正本とする。本書では `DEFINED` / `UNDEFINED_TIME` / `BOTH_TIMING_UNDEFINED` / `MALFORMED_TIMING` の生成条件や相関規則を再定義しない。

TvProvider投影では、正本が具体時刻を確定したeventだけを `Programs` rowの開始・終了時刻へ反映する。時刻未定または不正なeventから0秒、固定番組長その他の架空値を生成せず、それらだけを理由に既存の正常な `Programs` rowを削除しない。具体時刻は正本がJSTのMJD + BCDから導出した値をUTCのUnix epoch millisecondへ変換して使用し、端末の既定time zone、夏時間設定、現在のlocaleを混ぜない。

provider-dataのtiming field集合、必須性、正規化は `arib_si_engine_rs/DESIGN_JA.md` のcanonical schemaを正とし、本書では再掲しない。

## 3. 設計として固定する投影

EDCBとEPGStationの参照から補完できたため、次を設計として固定する。

| ARIB由来データ | TvProvider標準列への投影 | internal_provider_dataへの保存 | 固定理由 |
|---|---|---|---|
| 番組名 | 選択した1言語の `event_name_char` を `Programs.COLUMN_TITLE` へ投影する。受信番組名が空なら架空の番組名を生成せず `NULL` とする。 | 言語タグ付き `shortEvents[]` 候補を保持し、標準列へ選択した同一文字列だけを重複保存しない | Android標準列は1値であり、ARIBは異なる言語の `short_event_descriptor` を複数許可するため |
| 短形式イベント本文 | 番組名と同じ選択言語の `short_event_descriptor.text_char` を `Programs.COLUMN_SHORT_DESCRIPTION` へ投影する | 言語タグ付き `shortEvents[]` 候補を保持し、選択済み文字列だけを別fieldへ重複保存しない | 概要は専用標準列へ出し、異なる言語の本文を連結しないため |
| 長形式イベント本文 | 選択言語と同じ `extended_event_descriptor` の連続descriptorだけを再構成し `Programs.COLUMN_LONG_DESCRIPTION` へ投影する | 言語タグ付き `extendedTexts[]` と `extendedItems[]` を保持し、選択済み平坦化文字列だけを重複保存しない | ARIBは言語ごとに独立した `extended_event_descriptor` 集合を許可するため |
| extended_event の項目説明 / item_text | `Programs.COLUMN_LONG_DESCRIPTION` に `【項目名】本文` として平坦化 | 長形式イベント項目リストを構造保持 | EPGStationの `extended` は平坦化文字列、元構造は `rawExtended` 相当 |
| component_descriptor の text | `Programs.COLUMN_LONG_DESCRIPTION` に `映像: ...` として補足 | コンポーネント構造を保持 | EDCB系UIでは映像情報として表示される |
| audio_component_descriptor の text | `Programs.COLUMN_LONG_DESCRIPTION` に `音声: ...` として補足 | 音声コンポーネント構造を保持 | EDCB系UIでは音声情報として表示される |
| audio language | 有効な `audio_component_descriptor` の primary / second ISO 639 language を Android が受理する ISO 639-1 または ISO 639-2/T 表現へ正規化し、重複を除いた comma-separated 値として `Programs.COLUMN_AUDIO_LANGUAGE` へ格納する。候補がなければ `NULL` とする。 | primary / second languageを含む音声コンポーネント構造を保持 | Android標準列が複数言語をcomma-separated形式で保持するため |
| コンテンツジャンル 大分類 / 中分類 | `arib_si_engine_rs` がARIB分類値とARIB表示名を出力し、TIS がその表示名を `Programs.COLUMN_BROADCAST_GENRE` へ `TvContract.Programs.Genres.encode(...)` 形式で格納する | 元ARIB分類、大分類、中分類、表示文字列を保持 | Android TvProvider には放送規格由来ジャンル用の `COLUMN_BROADCAST_GENRE` があり、ARIB分類を直接 canonical genre と混同しないため |
| Android canonical genre | 本文「ARIB分類から Android canonical genre への明示写像表」に一致する分類だけを TIS が `Programs.COLUMN_CANONICAL_GENRE` へ `TvContract.Programs.Genres.encode(...)` 形式で格納する。写像不能分類は直接設定しない。 | provider-dataには写像元のARIB分類だけを保持する。TISが直接設定したcanonical genre、写像不能理由、TvProvider読み出し後の値はruntime投影・診断であり、`arib_si_engine_rs`のSI event DTOまたはprovider-dataへ保存しない。 | canonical genre は Android 定義済み値の列であるため、TIS が明示写像できる分類だけを設定し、推測写像と投影結果の二重保存を禁止するため |
| コンテンツジャンルUI補足 | `Programs.COLUMN_LONG_DESCRIPTION` に `ジャンル: ...` として補足 | 元ARIB分類を保持 | 準正式案でUI向け補足として固定 |
| event_group_descriptor | 標準列や一般 UI 本文へは出さず、完全構造は `arib_si_engine_rs/DESIGN_JA.md` のcanonical provider-data schemaへ保存する。本書ではJSON key、nested field、正規化規則を列挙しない。 | provider-data側の構造・補完禁止・canonical encodeは同設計正本を参照する | Android標準列に自然対応しないARIB-native構造であり、投影判断と保存schemaを分離するため |
| parental_rating_descriptor | `TvContentRating` に変換できる範囲を `Programs.COLUMN_CONTENT_RATING` へ `TvContentRating.flattenToString()` 形式で格納する | country_code、レーティング値、未対応値、元記述子を保持 | Android TIF の視聴制限は `COLUMN_CONTENT_RATING` と `TvInputService.Session` の content block 通知に接続するため |
| freeCA / isFree | AOSP契約に従い `free_CA_mode` を `Programs.COLUMN_SCRAMBLED` へ投影し、必要に応じて `Programs.COLUMN_LONG_DESCRIPTION` に `放送種別: 無料放送/有料放送` として補足する。ただしARIB上の `free_CA_mode` は無料/有料区分であり、TS component の実スクランブル状態そのものを示さない。 | free_ca_modeを保持 | ARIB TR-B14 / TR-B15 が SDT/EIT の `free_CA_mode` を無料/有料判定に用いるため。実スクランブル状態は `transport_scrambling_control` 等の別情報で判定し、この値と混同しない。 |
| event_id | `Programs.COLUMN_EVENT_ID` | イベントキーとして保持する | Android標準列がある |
| サービス名 | `Channels.COLUMN_DISPLAY_NAME` | service identity / tune情報とは別に同一表示名を重複保存しない | Android標準列がチャンネル表示名の正本であり、private dataへの同値複製を避けるため |
| service_id | `Channels.COLUMN_SERVICE_ID` | サービスキーとして保持する | Android標準列がある |
| transport_stream_id | `Channels.COLUMN_TRANSPORT_STREAM_ID` | サービスキーとして保持する | Android標準列がある |
| original_network_id | `Channels.COLUMN_ORIGINAL_NETWORK_ID` | サービスキーとして保持する | Android標準列がある |
| service_type | `Channels.COLUMN_SERVICE_TYPE` にARIB raw 8-bit codingの符号なし10進文字列を格納する | 同一raw値をprivate dataへ重複保存しない | AOSPがunderlying broadcast standardとしてARIB STD-B10のcoding維持を要求し、標準列自体がその値の正本になるため |

## 4. 表示文の固定形式

`Programs.COLUMN_LONG_DESCRIPTION` は、`COLUMN_SHORT_DESCRIPTION` を超える追加情報だけを次の順で構成する。追加情報が1件もない場合は `COLUMN_LONG_DESCRIPTION` を設定せず、短形式イベント本文を機械的に複製しない。

```text
1. 長形式イベント本文
2. extended_event item list
3. component_descriptor の text
4. audio_component_descriptor の text
5. コンテンツジャンルUI補足
6. freeCA / isFree UI補足
```

各要素の整形は次で固定する。

```text
長形式イベント項目:
  【<項目説明>】<item_text>

項目説明が空の場合:
  <item_text>

component_descriptor の text:
  映像: <text>

audio_component_descriptor の text:
  音声: <text>

コンテンツジャンルUI補足:
  ジャンル: <text>


freeCA / isFree UI補足:
  放送種別: <無料放送または有料放送>
```

空文字列は出力しない。空セクションの見出しも出力しない。セクション間は改行1つで結合する。

## 5. 現行仕様で標準列非投影または部分投影にするもの

以下は、Android TvProvider の標準列または一般ユーザー向け UI 本文へ機械的に全量投影してはならない情報である。自然対応できる一部の値だけを標準列へ投影し、それ以外は `internal_provider_data` の JSON v1 schema と Rust provider-data serde構造体に従って構造化保存する。

| データ・判断 | 現行仕様の扱い | 境界を設ける理由 |
|---|---|---|
| series_descriptor series_name | JSON v1 `internal_provider_data` の series 構造に保存する。`COLUMN_TITLE` や `COLUMN_EPISODE_TITLE` へ機械的に入れない。 | EIT `event_name_char` の番組表表示名を壊さないため |
| series episode/count / series id | 構文的に有効なseries記述子が1件だけの場合、その`series_id`を`COLUMN_SERIES_ID`へ出す。複数の有効なseries記述子から複数の`series_id`が得られる場合は、重複を除きdescriptor順を維持してcomma-separatedで`COLUMN_MULTI_SERIES_ID`へ出し、`COLUMN_SERIES_ID`は設定しない。話数列は単一seriesの場合だけ投影し、複数seriesの異なるepisode値から代表値を選ばない。`episode_number=1..4095` は10進文字列として `COLUMN_EPISODE_DISPLAY_NUMBER` へ出し、`0` は話数未定義として列を設定しない。`last_episode_number` は通常の `Programs` に自然対応する標準列がないため標準列へ出さない。完全なseries事実の保存形式は `arib_si_engine_rs/DESIGN_JA.md` のcanonical provider-data schemaを正とする。 | AOSP `COLUMN_MULTI_SERIES_ID` が複数series ID用の標準列を提供しているため、複数IDを私的データだけへ退避せず標準列へ損失なく投影する。話数はseriesごとに異なり得るため複数series時に推測で単一値へ縮約しない。 |
| linkage_descriptor | 標準列・一般 UI 本文へは投影しない。保存する完全構造、診断prefix、保存上限は `arib_si_engine_rs/DESIGN_JA.md` のcanonical provider-data schemaを正とし、本書ではfield集合を再掲しない。 | Android標準列に自然対応せず、投影判断とARIB-native保存schemaを分離するため |
| event_group_descriptor | 標準列・一般 UI 本文へは投影しない。完全構造の保存形式は `arib_si_engine_rs/DESIGN_JA.md` のcanonical provider-data schemaを正とし、本書ではfield集合を再掲しない。 | Android標準列に自然対応しないARIB-native構造であるため |
| multi-lingual event text の候補列 | `short_event_descriptor` はdescriptor順で最初に受理した言語を標準 `TITLE` / `SHORT_DESCRIPTION` の選択言語とし、同じ言語の `extended_event_descriptor` / extended itemだけを `LONG_DESCRIPTION` へ使う。short候補がない場合はextended候補、さらにない場合はextended itemの先頭言語を選択する。異なる言語を1文字列へ連結しない。候補列は `shortEvents[] / extendedTexts[] / extendedItems[]` として JSON v1 `internal_provider_data` に保存する。 | Android標準title/descriptionは単一表示値である一方、ARIBは異なる言語のshort/extended descriptorを複数許可するため |
| 復号診断 | JSON v1 `diagnostics.parserDiagnostics` または `diagnostics.descriptorDiagnostics` に保存し、標準列へは出さない。 | 一般ユーザー向けUI情報ではないため |
| 公開可否診断 | 現在のTIS実行中診断へ保持し、provider-data・標準列へ保存しない。 | 放送事実と現在の製品判断を分離するため |
| 元記述子バイト列 | JSON v1 診断情報の `rawPrefixHex` または descriptor 構造に上限内で保存し、標準列へは出さない。 | UI表示情報ではなく、標準列を肥大化させるため |

`LONG_DESCRIPTION`標準列には本書の順序で組み立てた追加本文の全長を投影し、独自の文字数・byte上限による切詰めを行わない。provider-data BLOBの32 KiB上限を標準列へ適用しない。 既存BLOBに表示言語の詳細が不足し、部分更新でその言語の訂正が確定しない間は旧長文列全体を維持する。補足はその言語または表示言語が更新された時点で本文と一緒に再生成する。TvProvider書込みが拒否された場合は既存の書込み失敗・再試行処理へ渡す。

この表は「現行仕様で標準列非投影または部分投影にするもの」の一覧である。`internal_provider_data` の schema 名、JSON key 名、BLOB サイズ上限、診断情報キー名、provider-data内部の長文切り詰め方針は `arib_si_engine_rs/DESIGN_JA.md` と schema ファイル側で固定し、この表に含めてはならない。

### optional列のContentValues操作契約

Programsのoptional標準列は、値の有無と更新snapshotのauthorityから次の3操作へ一意に写像する。

| 操作 | `ContentValues`表現 | insert時 | update時 |
|---|---|---|---|
| `SET(value)` | keyと非null valueを格納 | valueを保存 | 旧値をvalueへ置換 |
| `CLEAR` | keyを`putNull()` | SQL `NULL`を保存 | 旧値をSQL `NULL`へ消去 |
| `KEEP` | key自体を格納しない | provider既定値、通常はSQL `NULL` | 旧値を変更しない |

完成し矛盾のないauthoritative EIT snapshotから得たoptional値が存在すれば`SET`、値が存在しないことまで確定した場合は`CLEAR`とする。不完全、矛盾、timeout partialなど値の不存在を確定できないsnapshotでは、既存行の正常値を破壊しないよう`KEEP`とする。同じ`ContentValues`をinsertへ使う場合、`KEEP`は過去値が存在しないため未設定/SQL `NULL`となる。required列とcanonical `internal_provider_data`はこのoptional列契約の対象外である。

この一般則はtitle/description、video寸法、audio language、broadcast/canonical genre、content rating、scrambled、series id、multi-series id、episode display numberへ適用する。例として`episode_number=0`は未定義sentinelなので、authoritative updateでは話数列を`CLEAR`、非authoritative updateでは`KEEP`、insertでは未設定とする。複数seriesで単一series投影を確定的に禁止できるauthoritative snapshotはseries関連列を`CLEAR`するが、不完全snapshotだけを根拠に旧series値を消去しない。deletion authorityとoptional列のclear authorityは同じ完成snapshotから導出し、列ごとの独立した推測規則を設けない。

## 6. 実装契約

現行の実装契約は次とする。

```text
Programs.COLUMN_TITLE:
  番組名

Programs.COLUMN_SHORT_DESCRIPTION:
  短形式イベント本文を先頭から短縮したもの

Programs.COLUMN_LONG_DESCRIPTION:
  長形式イベント本文
  extended_event item listを平坦化したもの
  component_descriptor の text
  audio_component_descriptor の text
  コンテンツジャンルUI補足
  freeCA / isFree UI補足
  上記の追加情報がすべて空なら列を設定しない

Programs.COLUMN_AUDIO_LANGUAGE:
  有効な audio_component_descriptor の primary / second ISO 639 language を Android が受理する ISO 639-1 または ISO 639-2/T 表現へ正規化し、重複を除いて comma-separated で格納する。候補がなければ列を設定しない。

Programs.COLUMN_BROADCAST_GENRE:
  ARIB content_descriptor の大分類 / 中分類を、放送規格由来ジャンル文字列として `TvContract.Programs.Genres.encode(...)` 形式で格納する。
  値はARIB由来であることが分かる表示文字列または内部正規名にし、Android canonical genre と混同しない。
  元の大分類 / 中分類 / 元値 / 表示文字列は `internal_provider_data` に保持する。

Programs.COLUMN_CANONICAL_GENRE:
  現行仕様では、本文「ARIB分類から Android canonical genre への明示写像表」に一致する分類だけを TIS が 主投影として直接設定する。
  写像後の値だけを `TvContract.Programs.Genres.encode(...)` 形式で `ContentValues` に設定する。
  写像不能な ARIB 分類、reserved、extension、others、user_nibble 由来分類を、TIS が推測で canonical genre に入れてはならない。
  Android TvProvider が `Programs.COLUMN_BROADCAST_GENRE` から canonical genre を内部補完する場合があるため、TIS が直接設定した値と TvProvider 読み出し後の値は 診断情報で区別する。

Programs.COLUMN_CONTENT_RATING:
  `country_code=JPN` の parental_rating_descriptor について、raw値の意味を保って `TvContentRating` へ写像する。
  ARIB STD-B10 の共通範囲 `rating=0x01..0x0F` は `age=rating+3` として AOSP system-defined `com.android.tv / ISDB / ISDB_4..ISDB_18` へ変換する。ARIB TR-B15 対象のBS/CSでは運用規定に従い `0x10..0x11` も同式で `ISDB_19..ISDB_20` へ変換する。
  明示的に受信した JPN `rating=0x12..0xFF` は年齢へ推測変換せず、product rating provider が定義する `com.maleicacid.tv.ratings / ARIB_EXCEPTIONAL / BROADCASTER_DEFINED` へ変換し、その `flattenToString()` を標準列へ格納する。raw値自体は `internal_provider_data` に保持する。
  `rating=0x00` と未対応 country_code はAndroid ratingを捏造せず標準列へ入れず、`internal_provider_data` と診断に保持する。ARIB TR-B14 で parental_rating_descriptor を運用しない地上デジタルでは、この descriptor から `TvContentRating` を生成しない。
  複数のレーティングを持つ場合は Android TvProvider のコンテンツレーティング形式に従って複数保持する。ライブセッション側の `TvContentRating.UNRATED` は、TvProvider current Program と latest EIT の双方から現在コンテンツに適用可能なratingが得られない場合だけのfallbackとし、明示的な `0x12..0xFF` の代替値にしない。

Programs.COLUMN_LONG_DESCRIPTION のUI補足:
  ジャンル: ...
  放送種別: 無料放送/有料放送
  イベントグループは LONG_DESCRIPTION に出さない

Programs.COLUMN_INTERNAL_PROVIDER_DATA:
  SI engine正本が生成したcanonical JSON v1 UTF-8 bytesを保存する。schema、nested key、canonical encode、正規化、安定キー抽出は `arib_si_engine_rs` のRust serde型・Rust validationと `arib_si_engine_rs/DESIGN_JA.md` を唯一の正本とし、本書では再定義しない。
  TvProvider標準列への投影結果、TISのcurrent product policy、runtime診断をprovider-data schemaへ逆流させない。最終保存値の比較による書込み抑止とruntime診断は `tis/DESIGN_JA.md` を正とする。

Channels.COLUMN_TYPE:
  channel insert時の種別は、本書のdelivery system対応表に従う。部分受信の放送factも同表に従って適用する。
  周波数帯、backend、driver、service_typeから推測せず、作成後に更新しない。
```

## 7. 投影確認観点

投影仕様の確認観点は次とする。本節は実行手順、atest名、成果物名、完了判定の正本ではない。

```text
1. 短形式イベント本文だけを持つ番組は `COLUMN_SHORT_DESCRIPTION` に出て `COLUMN_LONG_DESCRIPTION` を設定しない。長形式イベント項目などの追加情報がある場合だけ、その追加情報が `【項目名】本文` 等の固定形式で LONG_DESCRIPTION に出る。
2. component text が `映像: ...` として LONG_DESCRIPTION に出る。
3. 音声コンポーネント本文が `音声: ...` として LONG_DESCRIPTION に出る。
4. genre補足が `ジャンル: ...` として LONG_DESCRIPTION に出る。
5. ARIB content_descriptor は `Programs.COLUMN_BROADCAST_GENRE` に入り、元ARIB分類が `internal_provider_data` に残る。
6. 明示写像表に一致するARIB分類では、TIS が `ContentValues` に `Programs.COLUMN_CANONICAL_GENRE` を直接設定することを確認する。写像不能分類では直接設定しないことを確認する。
7. イベントグループ が LONG_DESCRIPTION に出ず、provider-data JSON `eventGroups` に保存される。
8. freeCA が `Programs.COLUMN_SCRAMBLED` と provider-data JSON に反映され、UI補足を出す場合は `放送種別: ...` として LONG_DESCRIPTION に出る。この値は無料/有料区分であり、TS component の実スクランブル状態とは別軸である。
9. `country_code=JPN` の parental_rating_descriptor は、STD-B10 の `0x01..0x0F` を `age=rating+3` で `ISDB_4..ISDB_18` へ変換し、TR-B15対象のBS/CSでは `0x10..0x11` も `ISDB_19..ISDB_20` へ変換して `Programs.COLUMN_CONTENT_RATING` に `TvContentRating.flattenToString()` 形式で出る。
10. `rating=0x00` と未対応 country_code はAndroid ratingを捏造せず `COLUMN_CONTENT_RATING` に出さない。明示的なJPN `0x12..0xFF` は `com.maleicacid.tv.ratings / ARIB_EXCEPTIONAL / BROADCASTER_DEFINED` として `COLUMN_CONTENT_RATING` に出し、raw値と元記述子を `internal_provider_data` に残す。TR-B14対象の地上デジタルでは parental_rating_descriptor から rating を生成しない。
11. `episode_number=1..4095` は `COLUMN_EPISODE_DISPLAY_NUMBER` へ出て、`0` は列を設定しない。`last_episode_number` は `0` を含め標準列へ出ず、JSON v1 internal_provider_data の series 構造に残る。
12. `series_name` は `COLUMN_TITLE` / `COLUMN_EPISODE_TITLE` / `LONG_DESCRIPTION` へ機械的に出ず、JSON v1 internal_provider_data の series 構造に残る。
13. 診断情報は標準列へ出ず、JSON v1 internal_provider_data の 診断情報 構造に残る。
14. EIT timingの未定義値・不正値・stable identity・後続eventとの相関可否は `arib_si_engine_rs/DESIGN_JA.md` を正とする。本書では、同正本が投影可能とした具体時刻だけをUTC epoch millisとして標準列へ反映し、投影不能timingから架空の開始・終了時刻や既存Program削除根拠を作らない。
15. channel insertの`COLUMN_TYPE`が本書のdelivery system対応表と一致し、ISDB-Tの部分受信サービスだけが`TYPE_1SEG`となる。CATV帯という理由だけで`TYPE_ISDB_C`へ変わらず、ISDB-Cとdelivery system不明時はchannel登録しない。
```

## 8. 今後の固定方法

この文書で標準列投影対象外とした項目を標準列へ投影対象として追加する場合は、次を満たすこと。

```text
1. どの標準列へ入れるかを明記する。
2. 一般ユーザー向けUIに表示させる理由を明記する。
3. provider-dataの構造変更が必要な場合は、`arib_si_engine_rs/DESIGN_JA.md` と同crateのRust serde構造体・validationを更新し、本書では完全構造を再定義しない。testdataは回帰試験ベクトルとして必要に応じて更新する。
4. 標準列への投影結果を確認し、provider-data変更を伴う場合はSI engine正本側のRust型・validation・encode・testでも整合を確認する。
5. この文書を更新し、開発規則.mdのリリース物ルールに反しないことを確認する。
```

## 9. internal_provider_data 参照方針

`internal_provider_data` の具体 schema、正規化、安定キー抽出、保存上限、診断情報 schema は `arib_si_engine_rs` のRust serde型・Rust validationと `arib_si_engine_rs/DESIGN_JA.md` を正とする。本書は TvProvider 標準列への投影規則、一般ユーザー向け本文への補足出力規則、標準列非投影または部分投影の境界だけを固定する。

標準列へ自然対応しない完全構造は適用するcanonical schemaの `internal_provider_data` に保存する。MMT/TLVのv2導入条件はSI正本を参照する。ただし、そのフィールド定義、正規化、切り詰め、診断情報の詳細を本書で再定義してはならない。

## 10. 不正 descriptor / EIT 投影規則

- v2導入前の新規 provider-data 書き込みでは `arib_si_engine_rs` の `ProgramProviderDataV1` を provider-data 全体の唯一の schema とする。導入後のschemaはSI正本のv2とする。descriptor 診断情報 schema v1 は `diagnostics.descriptorDiagnostics[]` 配下の要素 schema であり、provider-data 全体の schema ではない。
- extended-event item は `description/text` として書き込む。`key/value` と `itemDescription/itemText` の旧入力形式は受け付けない。
- 不正な short / extended / content / audio_component / event_group descriptor は、通常の title、description、長形式イベント項目、genre、audio、event-group フィールドとして部分投影してはならない。
- EIT timingの未定義値・不正値・stable identity・valid-event-setの意味は `arib_si_engine_rs/DESIGN_JA.md` を正とする。本書では、その正本で投影可能とされた具体時刻だけを標準列へ反映し、投影不能なtimingを架空値や既存Program削除の根拠へ変換しない。


## ARIB分類から Android canonical genre への明示写像表

TIS は次の表に一致する分類だけを `Programs.COLUMN_CANONICAL_GENRE` へ直接設定する。複数の content descriptor がある場合は、写像結果を重複なしで統合して `TvContract.Programs.Genres.encode(...)` に渡す。空集合の場合は列を設定しない。

| ARIB分類 | Android canonical genre | 扱い |
|---|---|---|
| `0x0` ニュース・報道 | `NEWS` | 大分類だけで設定可 |
| `0x1` スポーツ | `SPORTS` | 大分類だけで設定可 |
| `0x3` ドラマ | `DRAMA` | 大分類だけで設定可 |
| `0x4` 音楽 | `MUSIC` | 大分類だけで設定可 |
| `0x5` バラエティ | `ENTERTAINMENT` | 大分類で設定可。中分類に応じて追加 genre を付ける |
| `0x5/0x3` お笑い・コメディ | `ENTERTAINMENT`, `COMEDY` | 中分類で追加 |
| `0x5/0x4` 音楽バラエティ | `ENTERTAINMENT`, `MUSIC` | 中分類で追加 |
| `0x5/0x5` 旅バラエティ | `ENTERTAINMENT`, `TRAVEL` | 中分類で追加 |
| `0x5/0x6` 料理バラエティ | `ENTERTAINMENT`, `LIFE_STYLE` | 中分類で追加 |
| `0x6` 映画 | `MOVIES` | 大分類だけで設定可 |
| `0x7` アニメ・特撮 | `ENTERTAINMENT` | `FAMILY_KIDS` へは推測しない |
| `0x8/0x2` 自然・動物・環境 | `ANIMAL_WILDLIFE` | 中分類で設定 |
| `0x8/0x3` 宇宙・科学・医学 | `TECH_SCIENCE` | 中分類で設定 |
| `0x8/0x4` 文化・伝統文化 | `ARTS` | 中分類で設定 |
| `0x8/0x5` 文学・文芸 | `ARTS` | 中分類で設定 |
| `0x8/0x6` スポーツ | `SPORTS` | 中分類で設定 |
| `0x9` 劇場・公演 | `ARTS` | 大分類で設定可 |
| `0x9/0x1` ミュージカル | `ARTS`, `MUSIC` | 中分類で追加 |
| `0x9/0x3` 落語・演芸 | `ARTS`, `COMEDY` | 中分類で追加 |
| `0xA/0x1` 園芸・ペット・手芸 | `LIFE_STYLE` | 中分類で設定 |
| `0xA/0x6` コンピュータ・テレビゲーム | `GAMING` | 中分類で設定 |
| `0xA/0x7` 会話・語学 | `EDUCATION` | 中分類で設定 |
| `0xA/0x8` 幼児・小学生 | `EDUCATION`, `FAMILY_KIDS` | 中分類で設定 |
| `0xA/0x9` 中学生・高校生 | `EDUCATION` | 中分類で設定 |
| `0xA/0xA` 大学生・受験 | `EDUCATION` | 中分類で設定 |
| `0xA/0xB` 生涯教育・資格 | `EDUCATION` | 中分類で設定 |
| `0xA/0xC` 教育問題 | `EDUCATION` | 中分類で設定 |

次の分類は `COLUMN_CANONICAL_GENRE` へ設定しない。`COLUMN_BROADCAST_GENRE` と provider-data JSON に保持する。

- `0x2/0x0`、`0x2/0x6`、`0x2/0x7` のようにニュース、生活、娯楽、番組案内の境界が曖昧なもの。
- `0x8/0x0`、`0x8/0x1`、`0x8/0x7`、`0x8/0x8` のように documentary / travel / arts / news の境界が曖昧なもの。
- `0xA/0x0`、`0xA/0x2`、`0xA/0x3`、`0xA/0x4`、`0xA/0x5` のように Android canonical genre へ一意に落ちない趣味・娯楽項目。
- `0xB` 福祉、`0xC` / `0xD` reserved、`0xE` 拡張、`0xF` その他。
- `user_nibble` 由来の放送事業者定義分類。

## TvProvider 自然対応項目の追加固定

| ARIB / PMT 要素 | 投影先 | 投影成立条件 |
|---|---|---|
| EIT `free_CA_mode` | TvProvider scrambled 判定、provider-data JSON | AOSP契約に従い `free_CA_mode` をそのまま投影する。`1` はARIB運用上の有料、`0` は無料を表し、TS component の実スクランブル状態とは別軸である。 |
| 音声 ISO639 language | TvProvider audio language メタデータ、provider-data JSON | PMT / descriptor から取得可能な言語だけ設定し、取得不能時に推測しない。 |
| 視聴年齢制限 | `COLUMN_CONTENT_RATING`、provider-data JSON、診断情報 | 既存レーティングドメイン と整合する値だけ設定し、reserved / malformed / domain不明は 診断情報に留める。 |
| event_group_descriptor | canonical provider-data | 標準列・一般 UI 本文へは投影しない。保存schemaは `arib_si_engine_rs/DESIGN_JA.md` を正とする。 |

### MMT/TLV transport identity の TvProvider 投影境界

高度衛星の正規delivery system ISDB-S3はTvContract.Channels.TYPE_ISDB_S3へ投影する。高度地上frontend/標準typeの採用条件は開発規則.mdを正とし、損失なく表現できる契約が確定した後の有効化時に対応する。ISDBTやTYPE_OTHERへ推測投影しない。

SI正本のprovider-data v2をchannel/programのcanonical schemaとする。TLV service stable keyは (Tlv{originalNetworkId,tlvStreamId},serviceId) とし、MpegTs{originalNetworkId,transportStreamId} とtagを含めて比較する。同一inputId内でも数値tupleだけでTS/TLVを同一視しない。標準ONID/SIDは規格上の対応fieldが確認できる場合に実値を投影する。COLUMN_TRANSPORT_STREAM_IDはTvContractがMPEG-TSだけを対象とするためTLV stream IDを絶対に設定しない。insertでは未指定、updateでは旧TSID残値を消去する。対象TvProviderのschemaがNULLを許せばNULL、AOSP TvProviderのINTEGER NOT NULL DEFAULT 0契約では0へ戻す（DB上の未設定defaultでありTLVのTSIDではない）。TLVの照合・再生にこの列を使用しない。対象platformで実schemaとinsert/update読戻しを確認し、異なる場合は投影契約を有効化判定前に確定する。

channel upsertは既存inputIdとSI正本が正規化したtagged service keyで同一性を判断する。旧channel v1はTSとして読み、同一TSの通常更新でv2へ移し、rowの_ID、既存programのCHANNEL_ID、ユーザー設定を保持する。TLVとTSが同じ数値でも別row、異なるdelivery systemへ既存rowを改変してprogramを付け替えない。TLVの旧TSID残値が存在してもtagged keyで同一性が確認できるrowだけ通常更新で消去する。tagが不明/invalidの行を推測流用せず既存不正row処理へ接続する。programは同一のchannel _IDとtagged service key/event_idで関連付け、TS/TLV別の更新区間を維持する。旧program schemaは互換decode/migrationせず既存の正常受信で確定した更新・削除区間内の通常公開で置換する。全件書き換えや第二の永続identity台帳は追加しない。

標準列の番組名、説明、ジャンル、rating等は同じ意味が得られたとき既存投影を再利用する。asset/location、MMTP packet_id、IP、MPU番号を表示目的で標準列へ捏造投影しない。TS v1読取→v2通常更新で_ID維持、TS/TLV同一数値tupleの別行、TLV標準TSIDのdefault/旧値消去、program linkage、更新失敗・部分受信・世代跨ぎを対照試験する。
