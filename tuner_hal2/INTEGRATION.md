# tuner_hal2 product integration

この文書は、`tuner_hal2` を LineageOS 22.1 / Android 15 product image の既定 Tuner HAL service として組み込むためのSSOTである。

## 0. 固定方針

```text
- product default Tuner HAL service は tuner_hal2 だけとする。
- Tuner HAL 公開契約のSSOTはリポジトリ直下の TUNER_HAL_DESIGN_JA.md とする。
- ITuner/default を登録する実体は android.hardware.tv.tuner-service.maleicacid2 だけとする。
- 削除済みの旧 tuner_hal service を product package、VINTF fragment、init rc、PRODUCT_PACKAGES、product integration へ再導入しない。
```

## 1. product makefile

製品の product makefile で次を継承する。

```make
$(call inherit-product, vendor/maleicacid/tv/tuner_hal2/config/product_integration.mk)
```

`config/product_integration.mk` を製品統合の正本とし、`PRODUCT_PACKAGES` / `PRODUCT_COPY_FILES` の一覧は同ファイルを参照する。本節へ同じモジュール一覧を複製しない。Framework再起動時のTRM再登録に必要な `maleicacid_mediatuner_trm_lifecycle_rc` のsystem側配置と検証手順は後段の「mediatunerとTRMのFramework再起動時の登録寿命」を参照する。

旧 `tuner_hal` の `maleicacid.tv.tuner_hal-service` は追加しない。

## 2. BoardConfig / sepolicy

BoardConfig 側で次を取り込む。

```make
include vendor/maleicacid/tv/tuner_hal2/config/BoardConfigVendorSePolicy.mk
```

`BoardConfigVendorSePolicy.mk` は `vendor/maleicacid/tv/tuner_hal2/sepolicy` を既定Tuner HAL用のvendor sepolicyとして追加し、`config/config.fs` を `TARGET_FS_CONFIG_GEN` へ追加する。

AV media filterから`MediaEvent.getLinearBlock()`を通じて`MediaCodec.queueLinearBlock()`へ渡すDMA-BUF FDは、Tuner HALの`hal_tv_tuner_default`ドメインが発行し、AOSP Codec2 software serviceの`mediaswcodec`が受け取る。Android 15のBinder FD変換は受け取る側に送信元domainへの`fd use`権限を要求する。`tuner_hal2/sepolicy/tuner_hal2.te`では`allow mediaswcodec hal_tv_tuner_default:fd use;`に限定して許可し、Codec2への任意のdevice node操作権限やHALからの新規fd公開能力を追加しない。未許可では`avc: denied { use } ... tclass=fd`と`translate fd failed`から`MediaCodec.native_queueLinearBlock`失敗へ進むため、製品イメージでポリシーが反映され、実再生で拒否が解消することを確認する。`/dev/dma_heap/system`のdevice node権限は本設定では変更しない。

## 3. ueventd import

製品側の vendor ueventd rc から次を import する。

```rc
import /vendor/etc/ueventd.tuner_hal2.rc
```

`ueventd.tuner_hal2.rc` はDVB / px4のdevice node permissionだけを設定する。`/dev/dma_heap/system`はplatformのueventd / sepolicyが所有する共有device nodeであり、Tuner HAL統合からpermissionを上書きしない。px4系のflat device nodeは末尾に数字を要求するpattern（例: `/dev/px4video*[0-9]`）で記述する。AOSP Android 15のREADMEは末尾に唯一の`*`がある場合もfnmatchを使うと記すが、同版`init/devices.cpp`は末尾`*`だけならprefix一致へ最適化する。そこで`*`を末尾以外へ置き、実装上もfnmatchの文字クラス評価へ接続する。driverが生成する数値suffix nodeに一致し、suffixなしや末尾が非数値のnodeへpermission対象を広げない。globはsuffix全体の数字限定を表す正規表現ではないため、SELinuxの`[0-9]+` label制約と区別する。

## 3.1 px4_drv readback ABI のproduct前提

px4 backendをproductへ組み込む場合、採用kernel driverは `../開発規則.md` のpx4_drv product-level invariantを満たす版へ固定する。公開AIDLの意味、status capability、generation/readiness、scan callbackの規範値は `../TUNER_HAL_DESIGN_JA.md` を正とし、本節では再定義しない。

product build / 実機VTSの前に、少なくとも次のABI接続を確認する。

```text
- include/ptx_ioctl.h に PTX_GET_LOCK_STATUS が存在すること
- include/ptx_ioctl.h に pointer-free fixed-size PTX_GET_TMCC_TSID_LIST が存在すること
- tuner_hal2/device の ABI mirror と ioctl number / payload size が一致すること
- TMCC TSID readbackがactive frontend sessionの既存control fdを使い、同一px4 chardevを再openしないこと
- VTS/profile toolingがdriver ioctlを直接呼ばず public Tuner AIDLだけを試験すること
```

これらを満たさないdriverでは、対応するpx4 frontend capabilityをproductで有効化したままVTS成功を宣言しない。

## 4. service登録

`tuner_hal2/Android.bp` の `rust_binary` は次を持つ。

```text
name: android.hardware.tv.tuner-service.maleicacid2
init_rc: tuner_hal2/init/android.hardware.tv.tuner-service.maleicacid2.rc
vintf_fragments: tuner_hal2/manifest/android.hardware.tv.tuner-service.maleicacid2.xml
```

init rc は `android.hardware.tv.tuner.ITuner/default` を登録する。VINTF fragmentも `ITuner/default` だけを宣言する。

Framework の `android.media.tv.tuner.Tuner` を利用可能にするには、HAL の VINTF 宣言とは別に PackageManager feature `android.hardware.tv.tuner` の宣言が必要である。`config/product_integration.mk` は AOSP の `frameworks/native/data/etc/android.hardware.tv.tuner.xml` を `/vendor/etc/permissions/android.hardware.tv.tuner.xml` へ配置し、起動後に PackageManager が同 feature を公開できる状態にする。この feature が欠落すると `TunerResourceManagerService` が公開されず、HAL service が存在していても framework の `Tuner` 生成は利用不能として失敗する。

製品起動後は、少なくとも次が成立することを確認する。

```text
pm list features に feature:android.hardware.tv.tuner が存在する
service list に tv_tuner_resource_mgr が存在する
android.hardware.tv.tuner.ITuner/default が登録されている
```

### mediatunerとTRMのFramework再起動時の登録寿命

LineageOS 22.1 `frameworks/av/services/tuner/TunerService.cpp` は`TunerService`の生成時に`updateTunerResources()`を実行し、HALの`getFrontendIds()/getFrontendInfo()`から得た情報を`tv_tuner_resource_mgr`へ登録する。TRMは`system_server`が所有するため、`stop && start`等でTRMだけが再生成され、`mediatuner`が存続するとFrontend登録が空のままになる。

Framework側の`media.tuner`を制御する`init/mediatuner-trm-lifecycle.rc`は、既存vendor HALの`init_rc`ではなく、`prebuilt_etc`(`maleicacid_mediatuner_trm_lifecycle_rc`)の`filename_from_src: true`で元の`.rc`名を保持して`/system/etc/init/mediatuner-trm-lifecycle.rc`へ配置する。製品側`config/product_integration.mk`から同moduleを含める。Android initは`/system/etc/init`からsystem側actionとして読み込むため、vendor init subcontextのproperty trigger制約に依存せずsystem所有の`init.svc.zygote`を監視できる。対象Frameworkサービスとその制御actionの配置先をsystemで一致させ、vendor HALの起動定義・VINTF・実行主体は変更しない。

LineageOS 22.1標準の`init.zygote*.rc`は`onrestart restart --only-if-running media.tuner`を持つが、明示的な`stop`では`onrestart`を実行しない。製品rcは`init.svc.zygote=stopped`で`media.tuner`を停止する。この時点では再起動しない。旧TRMのBinderがservice managerに残っている間に`mediatuner`を生成すると、`AServiceManager_waitForService("tv_tuner_resource_mgr")`が旧Binderを返し、新TRMへの一回限りの登録を失い得るためである。

非lazy構成では、`TunerResourceManagerService.onStart()`が新しいBinderを公開した後に設定する標準property `tuner.server.enable=true`で`media.tuner`を再起動する。initの`PropertySet()`は同じ値の再設定でもproperty通知を行うため、2回目以降のFramework起動にも適用される。標準rcの`enable media.tuner`だけでは、明示的に停止したserviceの起動が保証されない。`restart`は停止済みなら起動し、停止処理中の旧processが残る場合も終了後の再起動を予約するため、標準`enable` actionとの順序に依存しない。新しい準備property、待機時間、polling、独立した再試行状態は追加しない。

通常起動でも同じTRM通知を使う。`ro.tuner.lazyhal=true`ではTRMはこの通知を出さず、未使用のlazy serviceを強制起動しない。lazy構成での起動は標準Binder要求経路を使用する。zygote自動再起動時の標準`onrestart`は変更せず、その経路全体の登録競合解消は本rcの保証対象に含めない。`tuner.server.enable`を新しいTRMの公開前に製品側で設定してはならない。

新processは`TunerService`の既存`updateTunerResources()`から`setFrontendInfoList()`を呼ぶ。実登録の成否はHAL情報とTRM側の受付にも依存する。HALのregistry・capability・Backend処理・Framework資源割当契約は変更しない。静的CIはrcの停止／再起動条件とproduct配置を照合する補助検査であり、Binderやinitの実動作試験ではない。

製品buildでは`m maleicacid_mediatuner_trm_lifecycle_rc android.hardware.tv.tuner-service.maleicacid2`でSoongの実モジュール生成を検証し、配置先が`/system/etc/init/mediatuner-trm-lifecycle.rc`であることと、旧`/vendor/etc/init/mediatuner-trm-lifecycle.rc`が生成されないことを確認する。旧版のvendor rcが残る差し替え配置を用いず、更新後のsystem/vendor両imageを使う。

実機受入れでは`adb shell ls -lZ /system/etc/init/mediatuner-trm-lifecycle.rc`で配置を確認し、通常起動後と`stop && start`前後の`pidof mediatuner`、`getprop init.svc.media.tuner`、`dumpsys tv_tuner_resource_mgr`を照合する。起動中のFrontendResourcesが再生成後に登録され、`Tuner.tune()`がFrontend取得段階を通過することを確認する。これは実機確認が必要であり、rc文字列の検査やVTS profile CIの成功をTRM復旧の実動作証拠とは扱わない。通常起動、反復する`stop && start`、zygote自動再起動、lazy構成の未使用時と最初の利用時を分けて確認する。Codec2 FD利用許可は別の試験とする。

### cleanup期限とHAL再起動の実機受入

停止・隔離の判定は [TUNER_HAL_DESIGN_JA.md](../TUNER_HAL_DESIGN_JA.md) のサービス全体の利用停止契約を参照する。対象製品・backend・driverの版を記録し、複数セッションと並行closeの条件で受付待ち、物理処理、完了またはSupervisor移管までの時間を区別して採取する。

故障注入では、世代fenceを保持した正規ownerを遅らせて完了させる試行と、完了を通知しない試行を分ける。通常の隔離再評価期限、および旧30秒＋30秒の境界を越えても、対象の再利用拒否、未完義務の保持、他セッションの継続、HAL PIDの維持を確認する。遅延完了では同世代の回収確定と資源の再利用を確認する。完了を通知しないownerを別laneが待つ場合は、その待機laneが返され、独立した対象の回収が進むことを確認する。実際に物理I/Oが戻らない場合は、そのlaneと資源が保持されること、全lane占有時には回収が進まないことを記録し、backend・driverの取消し／終了が成立する条件を確認する。

共有回収基盤の異常終端や状態破損を別に注入した試行では、旧PIDの終了、新PIDでの `ITuner/default` 再登録、旧Binderの死亡通知、新BinderからのDemux再取得、および他セッションの再接続後の動作を同一試行で確認する。

Android上のAIDL回帰は既存の `atest maleicacid_tuner_hal2_aidl_service_test` で実施する。Soong／atest、実機の期限測定・再接続、CTS／VTSの結果は区別する。ホストの故障注入やVTS profile検査は、製品期限や実機再接続の成立を示す証拠には使わない。

回収予約台帳・回収終端ロック競合の4回帰試験は通常の `atest maleicacid_tuner_hal2_service_runtime_test` に含める。競合注入の `test-reaper-state-lock` 機能はこのrust_testとcontrolの試験専用rlibにだけ設定する。controlの型を共有する推移依存（device、descrambler、demux、lnb、domain_request）も同じ試験専用rlibへ統一する。本番HALとAIDL回帰は従来の依存閉包を使用し、競合注入を含まない。ホストCIでこの4試験を実行してもSoong／atestの実行結果とは区別する。

## 4.1 CAS descrambler依存

`libmaleicacid_tuner_hal2_descrambler` は `libmaleicacid_cas_key_client` を静的リンクする。共通product入口からCAS pluginと標準MediaCasServiceも製品へ組み込み、CAS側のvendor sepolicyを共通BoardConfig入口から取り込む。Tuner HALだけを単独で配置した構成ではproduction tokenの鍵解決は成立しない。

token・参照寿命の公開契約は `../TUNER_HAL_DESIGN_JA.md`、CAS側の内部読取り契約は `../cas_plugin/DESIGN_JA.md` を参照する。

### B25方式の製品固定parameter入力

B25のMULTI2固定parameterをbinary入力として用意し、共通product入口の継承前に指定する。

```make
MALEICACID_B25_MULTI2_PARAMETERS_FILE := vendor/<製品管理ディレクトリ>/b25_multi2_parameters
$(call inherit-product, vendor/maleicacid/tv/config/product_integration.mk)
```

入力形式はsystem keyの32 byteに初期CBCの8 byteを連結した、厳密に40 byteのbinaryとする。hex文字列、空白、改行、header、末尾データを付けない。入力pathは空白・wildcardを含まない単一の既存ファイルとする。system keyとCBC初期値に秘密情報としての取扱いは要求しない。CAS backendのcredential入力 `MALEICACID_BCAS_KEYS_FILE` とは別の入力である。

配置先は `/vendor/etc/maleicacid/b25_multi2_parameters` とし、fs-configでroot:system、0640、capabilitiesなしを設定する。SELinux labelは `maleicacid_multi2_parameters` とし、Tuner HALの読取りを許可する。同じpathのfs-config定義を他の製品設定へ重複させない。

未指定では入力を生成せず、B25の製品CAS接続の成立条件を満たさない。Tunerはsymlink・通常file以外・長さ不正・I/O失敗を拒否し、代替値を使用しない。B1は別の固定parameter入力として扱い、B1の値と取得契約が成立するまでB25値へfallbackしない。製品設定の読取り結果はTunerプロセス内で固定されるため、入力更新後の検証ではサービスを再起動する。

fs-configとSELinuxはvendor image上の配置と通常の実行時アクセスを制御する。`get_android_qcow2.sh`の取得revision・共通入口・Yakisoba依存の条件は `../cas_plugin/INTEGRATION.md` を参照する。

## 5. 旧サービスの再導入禁止

削除済みの旧 Tuner HAL service `maleicacid.tv.tuner_hal-service` を product package、VINTF、init、PRODUCT_PACKAGES または product integration へ再導入してはならない。同一productで `ITuner/default` を二重登録してはならない。

## 6. VTS / product config policy

VTS / product config の公開契約、capability、`VtsEnvironmentProfile`の入力、状態、`VTS-STATE-BOUND` / `VTS-STATE-REJECTED`の意味は `../TUNER_HAL_DESIGN_JA.md` の`製品スコープ / AOSP capability / VTS profile 境界`、`CapabilitySnapshot`、`ProductProfile`、`VTS環境に関する設計保留`を正とする。本節は、それらをproduct buildと実機VTSへ接続する配置・生成・検証経路だけを所有し、profile入力の規範値、HAL capability、公開API戻り値、VTS状態を再定義しない。

VTS/product configは `../TUNER_HAL_DESIGN_JA.md` の現行capabilityをそのまま試験構成へ反映し、同正本が広告しないfeatureを統合設定だけで有効化しない。monitor eventを含む個別featureの採否・公開API結果は同設計正本を参照し、本書へ現行能力表を複製しない。

### 6.1 単一VtsEnvironmentProfileファイルと依存方向

資源閉包を検査するprofile CLIのホストにはCargoとRustコンパイラを用意する。検査は既存host crateの本番依存をビルドするため、Cargoの依存キャッシュまたはレジストリへのアクセスが必要になる。

`VtsEnvironmentProfile` は論理概念だけではなく、対象productごとに実在する単一設定ファイルとする。VTS環境に関して人間またはCLIが保存する設定はこの1ファイルだけを正本とし、1回のVTS構成生成で複数のprofileファイル、product makefileの個別変数、生成済みXMLの手編集値を合成して1個の論理profileを作ってはならない。serialization形式と物理pathは実装詳細として一意に選んでよいが、同じproduct/profileについて複数の人間編集設定ファイルを設けてはならない。

対話CLIはこの同一ファイルを生成・読み込み・更新する。地域から生成した受信候補、実機接続後に解決したfrequency / service / PAT / PMT / PIDに由来する具体値も、別のderived-resolution設定ファイルへ分離せず、同じ`VtsEnvironmentProfile`ファイルへ保存する。生成AOSP Tuner VTS XMLはderived artifactであり、この設定ファイルと同格の正本ではない。

Tuner HALのcapability、公開個数、FMQ/PES/AV/DVR/worker等の製品資源上限、frontend probe結果を`VtsEnvironmentProfile`の独立した規範値として複製してはならない。これらは`../TUNER_HAL_DESIGN_JA.md`の`ProductProfile` / `CapabilitySnapshot`と`tuner_hal2`の実機probeを正本とする。profile compilerが静的照合に必要とするHAL側情報は、同じ正本から機械的に取得したread-only contractとして入力してよいが、人間編集設定として保存せず、HALのruntime能力を変更する入力にも使用しない。

依存方向は次に固定する。

```text
interactive VTS profile CLI
        |
        v
single VtsEnvironmentProfile file
        |
        +--> regional candidate resolver --+
        |                                   |
        +--> device resolver through AIDL --+
        |                                   |
        +<----------------------------------+
        |
        v
VTS profile compiler / validator
        |
        +--> selected AOSP VTS schema / loader contract
        |
        +--> read-only tuner_hal2 capability contract
        |
        v
static AOSP Tuner VTS XML
        |
        v
AOSP Tuner VTS
        |
        v
public Tuner AIDL
        |
        v
tuner_hal2
```

逆方向に、VTS XML、variant property、VTS profileまたはVTS test resultから`tuner_hal2`の`CapabilitySnapshot`、frontend registry、backend probe結果、公開API成功範囲を変更してはならない。VTS設定は`tuner_hal2`を試験するための環境記述であり、被試験HALの能力を選択・拡張・縮小する設定面ではない。

### 6.2 profileフィールドの消費契約

`VtsEnvironmentProfile` はAOSP Tuner VTS XMLより高水準の単一入力SSOTである。このためprofileの全フィールドがXMLへそのままシリアライズされる必要はない。ただし、profileに永続化する各フィールドは必ず次のいずれかに分類できなければならない。

1. AOSP Tuner VTS XMLの1個以上の具体値へ直接変換される。
2. XMLへ出力する具体値を決定するresolver入力として消費される。
3. XMLの値、対象VTS契約、生成先またはinstall先を検証・選択するためにcompiler / validatorが消費する。

上記のどれにも該当せず、XML生成・検証・配置のいずれにも影響しないprofileフィールドを追加してはならない。「後で使う可能性がある」という理由だけで未消費metadataを保存しない。compiler / validatorは、認識しているprofile fieldが上記の消費経路を持たない場合にfail-closedで拒否する。

代表的な対応は次とする。

| profile情報 | XMLへの反映 | 消費先 |
|---|---|---|
| frontend type / frequency / stream selector | 直接反映 | frontend設定 |
| filter / DVR種別、PID、flow、queue要求 | 直接反映 | filter / DVR / data flow設定 |
| 地域指定 | 直接は反映しない | region resolverがfrontend/frequency候補を決定 |
| 地域から得た受信候補集合 | 最終採用値だけ反映 | device resolverが実機でfrequency候補を評価 |
| service / PAT / PMTで得た識別値 | XMLが必要とする最終PID等へ反映またはその決定に使用 | device resolver / compiler |
| AOSP/VTS契約識別 | 直接は反映しない | compilerが使用schema / loader contractを照合 |
| target product / backend | 直接は反映しない | compilerが`tuner_hal2`用capabilityと生成先を選択・検証 |
| variant指定 | loader契約に応じてfilename/propertyへ反映 | filename解決 / product配置 |

### 6.3 対話CLIによるprofile生成とtuner_hal2限定target

VTS環境profileには、実機が接続されていない開発環境でも作成・保存できる対話CLIを設ける。CLIの論理操作は少なくとも次を持つ。

```text
init            対話入力から単一VtsEnvironmentProfileファイルを新規作成して保存する
resolve-region  同じファイルの地域入力から受信候補集合を生成して同じファイルへ保存する
resolve-device  public Tuner AIDLと受信TSを使って実機依存値を解決し同じファイルへ保存する
compile         同じファイルだけを入力に検証しAOSP Tuner VTS XMLを生成する
install-device  compile済みVTS XMLをadb root/remount可能な試験端末の解決済みvendor pathへ配置する
```

`init` は実機接続を前提にしない。AOSP/VTS契約識別、対象backend/product、受信方式、明示入力または地域入力、要求するVTS flow、queue要求等、入力時点で確定できる値を対話的に取得し、未確定項目を架空値で埋めずにprofileを保存する。必要入力が揃っていないprofileは `../TUNER_HAL_DESIGN_JA.md` の `VTS-STATE-UNBOUND` 判定に従い、保存可能であっても静的VTS XMLをinstall可能とは扱わない。

CLIと生成profileのtargetはproduct defaultである`tuner_hal2`に固定する。profile compiler、生成XML module、variant設定、vendor imageへの配置は`tuner_hal2`のproduct integrationだけへ接続する。削除済みの旧`tuner_hal`にあった`profiles/`、`tools/render_vts_config.py`、`config/tuner_vts_config_*`、旧service packageを更新・参照・fallback先にしてはならず、現行treeにはそれらを設計参考または生成先として扱う経路を持たない。

ここでいう`tuner_hal2`への反映は、`tuner_hal2`を被試験HALとするVTS構成を生成・配置することだけを意味する。`VtsEnvironmentProfile`をHAL serviceがruntime設定として読み込み、`CapabilitySnapshot`、frontend registry、backend probe結果、資源上限、公開API成功範囲を変更する経路は設けない。

### 6.4 地域入力からの受信候補解決と実機解決

`init`では具体的な受信チャンネルを必須入力にせず、地上波では住所、郵便番号、緯度経度から、実機VTS確認を開始するための少数の受信候補を導出する。都道府県名だけでは地点ごとの距離を一意に定められないため、県内全送信所の物理ch和集合へ拡大せずfail-closedで拒否する。

住所入力はGSIの全国市区町村表で行政区域をcanonicalizeしてからGSI AddressSearchへ渡す。都道府県名が省略され、入力先頭が`横浜市緑区`や`座間市`のような市区町村名と全国で一意に一致する場合は対応する都道府県名を補完する。`府中市`のように最長一致する市区町村名が複数都道府県に存在する場合は推測で選ばずfail-closedとし、都道府県名の入力を要求する。市区町村prefixが得られない自由形式住所は補完せず、その文字列をGSIへ渡し、GSIが一意の座標を返せない場合はfail-closedとする。

住所と郵便番号はGSIで緯度経度へ解決し、緯度経度入力はその座標を直接使用する。入力住所の都道府県を送信所探索境界にしてはならない。

地上波候補の放送情報正本はINA4Nの公開地上デジタル中継局ページに固定する。region resolverは47都道府県のINA4N周波数ページと送信所詳細ページを全国送信所集合として取得し、送信所名、詳細URL、放送局別物理ch、偏波、出力、INA4N記載の「主なカバーエリア」原文、所在地を送信所単位で保持する。県境を越えた受信を候補から除外しない。`prefecture_channels`のような県内全送信所の物理ch和集合を通常候補生成の正本にしてはならない。

INA4Nで偏波または出力が空欄の場合はunknownのまま保持し、既定値を捏造しない。物理chが有効なのに出力・偏波だけがunknownという理由で送信所を候補datasetから削除してはならない。現行ISDB-T物理chを1件も持たない旧局等はVTS受信候補ではないため候補datasetから除外してよい。

送信所座標はINA4N詳細ページの地図リンクに埋め込まれた座標を第一選択とする。INA4Nに座標リンクがない場合は、同一局であることを人間が確認したA-PAB公開UIの局位置を`coordinate_overrides`へ明示して補完してよい。A-PABから物理ch、出力、偏波を取り込んではならない。A-PAB overrideがない場合はINA4N所在地文字列をGSIでgeocodeしてよい。これらでも座標が得られない場合、座標unknownのまま送信所を保持する。

各送信所では、既知出力が最大のcurrent ISDB-T serviceを代表probe serviceとする。全serviceの出力がunknownならremote-control key、物理ch、service名の順で決定的に1件を選ぶ。region resolverは代表probe serviceのINA4N記載送信出力`P[W]`と入力地点から送信所までの大円距離`d[km]`について`P / max(d, 0.1)^2`を計算し、値が計算できる送信所をscore降順に並べる。出力unknownで座標既知の送信所は既知score群の後ろで距離昇順、座標unknownの送信所は最後尾とする。`P/d^2`と距離は実機確認の探索順を決めるheuristicに限定し、受信電界強度、ERP/EIRP、terrain、建物、アンテナ高を含む受信可能性の証明として扱わない。INA4N「主なカバーエリア」は順位付けに使用しない。

`region.transmitter_candidate_count`はregion resolverが採用する送信所数`k`を表すresolver入力であり、自然数（1以上の整数）だけを受理する。既定値は`2`とする。`0`、負数、浮動小数、文字列その他の自然数でない値はfail-closedで拒否する。対話`init`は地域入力があるISDB-T profileで`k`を尋ね、未入力なら`2`を保存する。`resolve-region -k N`で明示的に上書きしてよい。

region resolverは全国送信所を上記規則で順位付けした後、まず上位`k`送信所を確定し、その各送信所について代表probe serviceの物理chを1件ずつ候補化する。同一送信所の別物理chをfallback channelとして展開してはならない。上位`k`送信所の中で同一frequencyが重複した場合、同じTune操作を重複実行する意味がないため最初の1件だけを保持するが、その重複を埋めるために`k`位より下の送信所を繰り上げてはならない。したがって`k`は物理ch数や一意frequency数ではなく採用送信所数を表し、実際のTune候補数は`k`以下となる。

`resolve-region`が生成するのはVTS実機確認を開始するための順位付き受信候補であり、service ID、PMT PID、audio/video/record PID等のTS内識別値を地域情報から推定して確定してはならない。実機接続後、`resolve-device`はpublic Tuner AIDLで候補frequencyを順位順にtuneし、LOCKEDを確認したTSからPATを取得してserviceとPMT PIDを解決し、PMTから要求flowに必要なES PIDを解決する。解決したfrequency、service、PAT/PMTに基づくPID等は同じ`VtsEnvironmentProfile`へ保存する。

要求flowを満たすservice候補が1件ならそのserviceを採用してよい。複数存在する場合は対話CLIで選択させるか、profileに明示されたselectorで決定する。非対話実行で複数候補が残りselectorがない場合はfail-closedとし、偶然の列挙順からserviceを選ばない。service選択のambiguityは受信frequencyの失敗ではないため、別frequencyへ自動fallbackする理由にしてはならない。

具体的なfrontend/frequency/PIDからXMLを生成した後、VTS preflight失敗を理由に別候補へ自動fallbackして同じ生成物の意味を変えてはならない。別候補を採用する場合は`resolve-device`で同じprofileファイルの解決値を更新し、その更新後profileからXMLを再生成する。

### 6.5 build-time compiler / validator契約

VTS用静的XMLは手編集正本にせず、単一`VtsEnvironmentProfile`ファイルだけをprofile入力としてbuild-timeのcompiler / validatorで生成する。compiler / validatorは少なくとも次の順序でfail-closedに検証する。

1. profile自体のschema、必須項目、型、ID参照、および全profile fieldに6.2の消費経路があることを検証する。profileが保存可能でも、`../TUNER_HAL_DESIGN_JA.md`が静的XMLに要求する具体入力が未解決ならXML生成へ進めない。
2. `../TUNER_HAL_DESIGN_JA.md` が要求するVTS契約識別入力と、実際にbuild/testへ使用するAOSP Tuner VTS契約を照合する。一意に一致しない場合はXMLを生成・installしない。
3. profileのfrontend設定、flow、filter種別、DVR種別、PID、queue容量が`../TUNER_HAL_DESIGN_JA.md`で成功対応として認めた公開契約と矛盾しないことを検証する。
4. `tuner_hal2`の同一product capability正本から機械的に取得したread-only contractと照合し、VTSが要求するfilter / DVR個数、FMQ / processing bufferその他の静的資源claimが製品上限を超えないことを依存閉包単位で検証する。VTS合格のためにHAL側の能力値を上書きまたは縮退させてはならない。
5. 選択したAOSP Tuner VTS schemaで生成XMLを検証する。
6. `../TUNER_HAL_DESIGN_JA.md` のfilename解決契約に従い、選択したVTS loaderとvariant入力からinstall先を一意に解決する。

`開発規則.md` のrelease scopeでdescrambling profileを有効化する際は、手順2で `TUNER_HAL_DESIGN_JA.md` の「CAS試験profile境界」を照合し、必要な試験側修正を含むartifactのsource/tag/commitを固定する。profile生成器の実装済み範囲は実装・検査結果から確認し、release名だけで成立済みと扱わない。ClearKeyへの置換やXMLの手編集だけで不一致を補完しない。

いずれかが失敗した場合は、推測値、既定PID、既定周波数、sample XML値、別profileへのfallbackで補完せず、VTS config artifactを成立させない。生成済みXMLを直接修正してvalidatorを迂回してはならない。

### 6.6 build-timeとdevice preflightの境界

build-time compiler / validatorは、静的なHAL product contractとAOSP VTS契約の整合を検証する。起動時probeで初めて確定するfrontendの実在性、公開frontend ID、hardware info、実信号のLOCKED到達、PID上の実データ到来はbuild-timeに捏造しない。

`resolve-device`は同じdevice agent sessionで`ITuner.getFrontendIds()`が実際に返した公開Frontend台数を、観測値`target.frontend_count`としてprofileに保存する。これは個数を変更する設定値ではなく、製品の`CapabilitySnapshot::compose_for_frontends`に与える静的照合用の入力である。観測台数に応じてFMQ等の依存閉包を再計算する。未採取profileでは従来どおり事前生成を許可するが、製品静的上限だけの照合である旨を明示し、実機構成に対する資源閉包成立とはみなさない。実機・probe構成を変更した場合は再度`resolve-device`を実施する。

実機がある場合、`resolve-device`はprofileの未解決な受信候補とTS内識別値を具体化するためにpublic Tuner AIDLを使用する。具体値の解決後、VTS実行前には同じくpublic Tuner AIDLだけを使用するdevice preflightを行い、生成済みVTS構成が要求するfrontend種別、公開`FrontendInfo` / `DemuxCapabilities`、解決済み信号のLOCKED到達、対象PIDのdata pathが実機上で成立することを確認する。

実機反復は次の順序で行う。

```text
profile init / resolve-region
  ↓
必要な通常Android build / flash
  ↓
resolve-device
  ↓
compile / validate
  ↓
build graph反映またはinstall-device
  ↓
device preflight
  ↓
AOSP Tuner VTS
```

device preflightでは、同じ解決済みprofileと生成XMLを対象に、public Tuner AIDLからfrontend種別と公開capabilityがXML要求に一致すること、解決済みfrequency / selectorでLOCKEDへ到達すること、profileが要求するsection / PES / record / playback等の対象PID data pathが成立することを確認する。preflightでprofile値やXMLを修正せず、不成立ならそのprofileによるVTSを開始しない。別候補を採用する場合は`resolve-device`へ戻り、同じprofileを更新して再compileする。

`resolve-device`とpreflightはHAL内部registry、private diagnostic、driver-private stateをVTS成功条件の正本にしない。解決済みprofileに対するpreflight不成立時は別frontend、別周波数、別PIDへ自動fallbackして同じprofileの解決結果を変更せず、そのprofileによるVTS実行を開始しない。preflight結果またはVTS実行結果をHAL runtime capabilityへフィードバックして次回起動時の公開能力を変更してはならない。実行結果・使用profile・生成物・反映方法の証跡化は`../タスク完了判定の実施方法.md`を正とする。

#### VTS device agentの配置と実行

`resolve-device`で使用する`maleicacid_tuner_hal2_vts_agent`は通常productの`PRODUCT_PACKAGES`へ含めない。host CLIは明示されたagent binaryを一時的に`/data/local/tmp`へadb-pushして起動し、解決処理終了後に除去する。この通常経路によってproduct imageへtest helperを恒久配置しない。

対象deviceのSELinuxまたはlinker policyにより、shell domainから起動した一時agentがpublic Tuner AIDLへ接続できない場合は、同じagentを明示的なVTS/test imageだけへ含める`config/vts_test_agent_integration.mk`を使用する。このtest image経路を通常product integrationへ継承してはならない。

agentの論理責務・禁止責務、C++をFMQ descriptor import/read境界へ限定する規則、およびSI意味解析をhost側のcanonical `arib_si_engine_rs`へ接続する依存方向は`DESIGN_JA.md`を正とする。本書では配置・起動・除去・test imageへの接続だけを所有する。

### 6.7 生成物とproduct配置

生成されるAOSP Tuner VTS XMLはderived artifactであり、`VtsEnvironmentProfile`と同格の正本ではない。恒久的・再現可能なproduct imageへの配置は、`../TUNER_HAL_DESIGN_JA.md`のfilename解決契約で得た解決済みfilenameを使用し、生成・検証済みXMLをproduct build graph経由でvendor imageへ正確に1個installする。`PRODUCT_COPY_FILES`、生成済みconfig moduleその他の具体的なbuild mechanismは、この一意なinstall契約を満たす限り実装詳細とする。

実機VTSの反復確認では、compile後に必ずAndroidを再build/reflashすることを要求しない。対象端末で`adb root`後のadbdが実際にuid 0となり、`adb remount`でvendor側へ書き込み可能な状態を確立できる場合、`install-device`はcompile済みでprofileから解決されるfilenameと一致するXMLをadb経由で`/vendor/etc/<resolved-filename>`へ配置し、その配置内容を読み戻して一致確認した上でVTSへ進めてよい。このadb配置は試験端末上の反復用経路であり、product imageの恒久的・再現可能な構成をbuild graphから切り離す根拠にはしない。

`install-device`はXMLを生成・補正・再解釈せず、完全解決済みprofileと既存compile成果物だけを受理する。profileから解決されるfilenameとartifact basenameが一致しない場合、`adb root`後もuid 0でない場合、`adb remount`が失敗する場合、push後の読み戻しが一致しない場合はfail-closedとし、未検証XMLを別pathへ配置して回避しない。root/remountできないuser build、AVB/verity構成その他の端末では、このadb経路を使用せずbuild graphへ生成物を接続して再build/reflashする。

variantを使用する場合、variant propertyの値と生成XML filenameは同一`VtsEnvironmentProfile`の入力から導出し、product makefile側で別値を独立定義しない。`ro.vendor.vts_tuner_configuration_variant`はboot後に`install-device`が書き換える設定面にせず、adb配置前に実機のproperty値がprofileのvariantと完全一致することを確認する。不一致の場合はfail-closedとし、propertyをadbで上書きせず、必要なら一致するproduct imageをbuild/flashする。variantを使用しない場合も、実機propertyが空であることを同様に確認する。

`config/product_integration.mk`は、`../TUNER_HAL_DESIGN_JA.md`のVTS状態契約に従って静的configをinstall可能と判定されたproductだけで、生成・検証済みVTS config artifactをvendor imageへのbuild graphへ接続できる構造にする。artifactを含めないproductでは、推測した既定XMLまたは削除済み旧実装のVTS XMLを代用しない。

### 6.8 統合完了条件への接続

本節は`VTS-STATE-BOUND`等の状態意味を追加定義しない。`../TUNER_HAL_DESIGN_JA.md`で静的VTS configをinstall可能と判定されたprofileについて、product integrationとしては次が成立していることを要求する。

- `VtsEnvironmentProfile`が実在する単一設定ファイルとして存在し、CLIがその同一ファイルを生成・更新する。
- 実機なしでも地域等から受信候補を同じprofileへ保存でき、未解決値を架空値で埋めない。
- 実機接続後はpublic Tuner AIDLとPAT/PMTによってfrequency / service / PID等を解決し、同じprofileへ保存できる。
- compilerはその単一profileファイルだけをprofile入力としてAOSP Tuner VTS XMLを生成する。
- profileの全永続フィールドがXML出力、XML値の決定、契約検証または生成物配置のいずれかに実際に消費され、未消費metadataがない。
- 環境依存値の人間編集入口が単一profileに集約され、生成XMLまたはproduct makefileに同じ値の独立正本がない。
- AOSP VTS契約とのbuild-time照合、HAL capability/resource contractとの静的照合、AOSP schema検証が自動化されている。
- 解決済みfilenameへのvendor image installがbuild graphに接続され、生成物が`tuner_hal2`のproduct integrationだけへ属する。
- adb root/remount可能な試験端末では、同じ解決済みfilenameへcompile成果物を`install-device`で一時配置し、再build/reflashなしでVTS反復確認へ進める。root/remount不可またはvariant property不一致ならbuild graph経路を使用する。
- VTS設定は`tuner_hal2`の試験設定にだけ使用され、HAL capability、frontend registry、backend probe結果または公開API成功範囲を書き換えない。
- device preflightとTuner VTS実行手順が本節から一意に実行でき、実施証跡は`../タスク完了判定の実施方法.md`の形式で記録できる。

これらが未接続の状態では、profileの値を手作業で複数箇所へ転記してVTS構成を成立させたことにしない。

## 7. section filter runtime契約の参照

`TableInfo repeat=false`を含むsection filterの公開意味、first-instance解決、停止条件、`repeat=true`との使い分け、未知の全instance集合の終端をHALが推測しない契約は`../TUNER_HAL_DESIGN_JA.md`を正とする。複数table instanceのinstance別完成・更新・寿命は`../arib_si_engine_rs/DESIGN_JA.md`の「複数table instanceの完成・更新・寿命」、操作ごとの必要instance集合と完成時の明示`stop()`は`../tis/DESIGN_JA.md`の「複数table instance収集と停止」を正とする。

本書が所有するのはproduct統合だけであり、VINTF/init/package/VTS設定の配置によって上記runtime契約を変更または再定義してはならない。

## 8. px4 device probe path契約

px4系device nodeのprobe prefixは本節をproduct integration上のSSOTとする。対象prefixは次のとおりである。

```text
/dev/px4video
/dev/pxmlt5video
/dev/pxmlt8video
/dev/isdb6014video
/dev/isdb2056video
/dev/pxm1urvideo
/dev/pxs1urvideo
/dev/isdbt2071video
```

このprefix集合を変更する場合は、次を同一変更で同期する。

- `tuner_hal2`のpx4 frontend probe adapterは本節のprefix集合だけを参照してdevice node候補を構成する。実装owner/anchorは`DESIGN_JA.md`のfrontend/backend実装ownerに従い、本書では別の実装ownerを設けない。
- `tuner_hal2/config/ueventd.tuner_hal2.rc`は同じdevice node集合のpermission entryを持つ。
- `tuner_hal2/sepolicy/file_contexts`その他のSELinux path設定で同device nodeを列挙する場合は、本節のprefix集合と一致させる。

probe adapter、ueventd、SELinux側のいずれかだけに別prefixを追加してはならない。具体device pathの正本を実装helper名やPR履歴へ置かず、本節から一方向に同期する。

## 9. LineageOS 22.1 Tuner AIDL null 許容境界の統合

`TUNER_HAL_DESIGN_JA.md` の `nullable Binder 境界` に従い、LineageOS 22.1 / Android 15 では frozen V1/V2 を変更せず、unfrozen current V3 で Rust から表現できない null 入力だけを補う。

`hardware/interfaces` には次の修正を適用する。

```text
vendor/maleicacid/tv/tuner_hal2/platform_patches/lineage-22.1/android_hardware_tv_tuner_nullable_current.patch
```

この修正は次を行う。

- `IFilter.setDataSource()` の Filter 引数を `@nullable` とする。
- `IDescrambler.addPid()` / `removePid()` の optional source Filter を `@nullable` とする。
- `ILnb.setCallback()` の callback を `@nullable` とする。
- `IFrontend.setCallback()` は変更しない。
- FCM 202404 の Tuner AIDL 許容版を `1-3` とする。

Filter の null 入力を Java API から Hardware HAL まで保持するため、次の二つも適用する。

```text
vendor/maleicacid/tv/tuner_hal2/platform_patches/lineage-22.1/android_frameworks_base_tuner_filter_null_data_source.patch
vendor/maleicacid/tv/tuner_hal2/platform_patches/lineage-22.1/android_frameworks_av_tuner_filter_null_data_source.patch
```

Android ビルド木の先頭からの適用順は次とする。

```bash
git -C hardware/interfaces apply \
  "$ANDROID_BUILD_TOP/vendor/maleicacid/tv/tuner_hal2/platform_patches/lineage-22.1/android_hardware_tv_tuner_nullable_current.patch"

git -C frameworks/base apply \
  "$ANDROID_BUILD_TOP/vendor/maleicacid/tv/tuner_hal2/platform_patches/lineage-22.1/android_frameworks_base_tuner_filter_null_data_source.patch"

git -C frameworks/av apply \
  "$ANDROID_BUILD_TOP/vendor/maleicacid/tv/tuner_hal2/platform_patches/lineage-22.1/android_frameworks_av_tuner_filter_null_data_source.patch"
```

`frameworks/base` / `frameworks/av` 用修正は、Java側からHardware HALまで `setDataSource(nullptr)` を欠落・置換せず透過するためのplatform統合差分とする。null入力の公開意味、受理条件、戻り値、source relation変更は `../TUNER_HAL_DESIGN_JA.md` の `IFilter.setDataSource()` / `SourceBoundaryTxn` 契約を正とし、本節では再定義しない。

Descrambler の null source Filter は LineageOS 22.1 の既存 `frameworks/base` / `frameworks/av` が既に保持して HAL へ伝えるため、追加のフレームワーク修正を行わない。

Frontend callback は非 null 契約を維持する。AIDL コメントの null 可という記載だけを根拠に V3 へ `@nullable` を追加しない。フレームワークおよび AOSP 参照 HAL と同様、callback の寿命終了は `close()` で扱う。

LNB callback の null は Hardware HAL 直接境界の契約として残す。LineageOS 22.1 のフレームワークはこの入力を使用せず、フレームワーク側 callback の追加・削除はフレームワーク内部で管理するため、`frameworks/base` / `frameworks/av` の LNB callback 処理は変更しない。

`aidl_api/android.hardware.tv.tuner/1` と `2` は変更しない。`android.hardware.tv.tuner-freeze-api` は実行せず、`versions_with_info` に V3 を追加しない。null 許容版は current/unfrozen V3 のまま使用する。

`hardware/interfaces` 修正適用後、通常ビルドへ進む前に、その LineageOS checkout 上で次を一度実行して source AIDL と `aidl_api/android.hardware.tv.tuner/current/` snapshot を同期する。

```bash
m android.hardware.tv.tuner-update-api
```

`update-api` が生成する `aidl_api/.../current` の差分は platform patch へ取り込まない。clean checkout へ修正を新たに適用した場合は、その checkout について通常ビルド前に上記 `update-api` を実行する。同じ checkout で source AIDL と current snapshot が同期済みである限り、通常の product build のたびに `update-api` を再実行しない。`aidl_api/.../current` を手編集して source AIDL と独立に変更してはならない。

`tuner_hal2` は current V3 Rust binding を `android.hardware.tv.tuner-V3-rust` として参照し、VINTF fragment も Tuner version 3 を宣言する。採用 build configuration では `RELEASE_AIDL_USE_UNFROZEN=true` を実効値とする。`false` の構成では最新 unfrozen API を製品契約として使用できないため、この V3 統合の完了 build として扱わない。

この統合は LineageOS 22.1 / Android 15 checkout を前提とする。LineageOS 21.0 / Android 14 checkout は本節の V3 current、FCM、Rust 生成物の契約を満たさないため、この統合の入力として使用しない。


## LineageOS 22.1 Filter取得失敗時のJNI資源寿命の修正

通常Filter・共有Filterの取得に失敗した場合も、未取得のJava弱参照を解放せずに、既存のSDK失敗結果を返せるようにする。製品組込時は以下のframeworks/base用修正を適用する。この修正はFilterの受付条件、AIDLの契約、およびFilter取得成功時のcallback登録を変更しない。

適用確認に使用するLineageOS frameworks/baseの基準revisionは `e86c9bed834f7c24ba2df4c5e21ab03b5b942bfc` とする。

```bash
git -C frameworks/base apply --check \
  "$ANDROID_BUILD_TOP/vendor/maleicacid/tv/tuner_hal2/platform_patches/lineage-22.1/android_frameworks_base_tuner_filter_callback_init.patch"
git -C frameworks/base apply \
  "$ANDROID_BUILD_TOP/vendor/maleicacid/tv/tuner_hal2/platform_patches/lineage-22.1/android_frameworks_base_tuner_filter_callback_init.patch"
```

適用後は製品のframeworks/base JNIを再buildして組み込む。製品確認ではFilterの通常取得・共有取得それぞれの成功時のcallback配送、失敗時のSDK結果、プロセスの継続動作、既存のFilterの利用継続を確認する。ホストのpatch適用検査はJNI実動作の代替ではない。


## 機器診断の取得

サービス起動後、Binder標準の診断取得コマンドを使用する。

```bash
adb shell dumpsys android.hardware.tv.tuner.ITuner/default
```

出力項目、各領域が保持する情報、世代付き診断、領域別取得失敗と部分取得成功の意味は `../TUNER_HAL_DESIGN_JA.md` の「診断可観測性の固定」を正とする。本書は `dumpsys` からその診断snapshotを実機取得できることの確認手順だけを所有する。

機器障害、受信読み取り障害、FMQ配送障害、コールバック障害等の正本設計が要求するケースについて、このコマンドで対応するtyped診断または取得失敗が観測できることを実機確認する。Soongの`maleicacid_tuner_hal2_aidl_service_test`はBinder取得入口と診断snapshot接続を検査するが、ホストCIの成功だけでAndroid上のBinder接続・実機取得を確認済みとは扱わない。


## 映像PES破棄と時刻欠落の切り分け

Tuner HALのdumpの `PacketPipelineDiagnosticRecord` をdemux世代・PID・filter IDで照合する。

- `PesAssemblerDrop` の `MalformedPes` は当該ヘッダーの異常。`MalformedNextPes` は次の開始を確定できず直前の長さ未指定PESも破棄した場合で、`discarded_pts_90khz` は直前の検証済みPTSを示す。`MalformedBufferedPes(PacketLength)` は次の開始時に破棄した旧PESが短い宣言長まで到達していた場合。次の配送の破棄数や時刻対応には影響しない。`drop_generation` はそのassembler内の破棄通番であり、再生成をまたぐ累計には使えない。
- `AvAuthoritativeTimestampUnavailable` の `video_failure` と `pes_pts_90khz（今回入力したPES）と au_pts_90khz（時刻付けに失敗したAU）` は映像時刻の確定に失敗した理由と入力PESのPTS。AVCではPESとアクセスユニットが一対一とは限らない。 `UnsupportedAnnexBPadding` は、SEIの構文を確認できたもののAnnex Bの末尾ゼロで従来の時刻算出を継続できない場合。
- `recorded_unix_us` はサービス内の診断記録時刻。端末の壁時計と単調時計の対応を同時採取し、時刻補正をまたぐ区間は切り分ける。受信時刻・表示時刻とは異なる。履歴の上書きで読めなかった記録の内訳は復元できない。
- `frontend_input` は破棄を検出した入力のPID、CC、TEI、PUSI、不連続表示、元のTSC。直前のPESや前後パケットとの因果関係は単独で判定できない。一括入力のDVRや検証不可のTSでは未設定。
- `PesAssemblerDrop.boundary` は既存の有界履歴に追加する任意の診断。 `start` は破棄対象のPES開始、`next_start` は検証中だった次のPES開始、`detected` は破棄を検出した入力であり、それぞれの入力と組立へそのまま渡す処理後の検証済みTSヘッダー（PID、CC、TEI、PUSI、不連続、TSC、payload offset）を示す。開始位置のprefixは完全ならValid/Invalid、3バイト未満はIncomplete、非開始・暗号化された入力・TEI付き入力はNotExaminedとする。分類だけを残し、内容は記録しない。prefixが開始パケットだけで完結する場合に限って、入力と処理後（組立への受渡し時点）の分類を照合できる。組立への受渡し長はTSパケット長（188バイト）から処理後のpayload offsetを引いた値であり、独立した計測値として記録しない。組立内部の独立した分類は既存の破棄理由で確認する。prefixが分割された場合は開始と検出契機および組立の最終判定（既存のPES破棄理由）を確認できるが、段階別のprefix最終分類や破損境界の特定はできない。実機で分割prefixの破損が確認された場合に追加診断を別途判断する。開始情報がない場合はNoneとし、世代変更や連続性不成立により組立が破棄された場合も旧開始を引き継がない。limit=0では追加診断を採取しない。これらの観測だけで破損の原因や映像障害との因果関係を断定しない。

## 実AVCキャプチャのAU境界・PTS回帰

`demux/src/av/video_timestamp.rs` の `captured_transport_frames_have_individual_timestamps` は `#[ignore]` であり、通常のhost CIの成功件数へ含めない。

再現入力は188-byte TS、AVC PID `0x281`、SPS/VUI・HRD・picture timing SEIを含み、隣接AUの時刻差が90 kHz単位で`6006`となる当該放送captureを用いる。任意の`test.m2ts`や別codecの録画を同じfixtureとみなさない。実行者は入力をTS形式で固定し、元ファイルと使用TSのSHA-256、抽出手順、PID、対象Git SHAを記録する。

LineageOSのtarget初期化を行う場合はルート`AGENTS.md`の手順に従う。host CIと同じRust toolchain・host workspaceで、次を明示実行する。

```bash
sha256sum /absolute/path/capture.ts
AVC_CAPTURE_PATH=/absolute/path/capture.ts cargo +1.81.0 test \
  --manifest-path tuner_hal2/host_ci/Cargo.toml -p maleicacid-tuner-hal2-demux-host-ci \
  captured_transport_frames_have_individual_timestamps -- --ignored --nocapture
```

実行ログで対象の試験名と**1件実行**を確認する。0件実行を成功証跡にしない。

固定captureの期待値は完成AU 119件と最初の出力前の `MissingParameterSet` 1件（AUのPTSは `2929240955`、90 kHz単位）で、末尾の未確定AUは含めない。各AUについて、各payloadのAUDが1件、明示PTSを持たないAUの存在、全隣接AUの33-bit wrapを考慮したPTS差`6006`である。実行ログの対象名・実行件数・pass/fail、frames/failures出力を保存し、使用fixtureと対応付ける。これは実キャプチャによるproducer単体回帰であり、実機MediaSync/Codecのnative待機・最終描画、およびscan停止後のHAL worker→Framework/TRM→Frontend再取得を証明する試験ではない。これらは各実機統合手順に沿って別途確認する。
