# 日本の高度放送向け MMTP/TLV の残る設計確認

製品境界・現時点で定義した契約は開発規則.md、TUNER_HAL_DESIGN_JA.md、各モジュールのDESIGN_JA.md、ARIB_SI_EPG_TvProvider投影方針.mdを正とする。本項目は現行仕様・実装進捗の正本ではない。

r52以降のJapanAdvancedMmtTlvProfileの最初の製品採用・有効化判定より前に、次の未確定の設計判断を閉じる。

- 現行日本語 STD-B60/STD-B32 と調査に用いた旧英訳の適用条項差分、対象物理方式のSTD-B44/B79/B80、必要packetType・同一flowのcarrier混在と公開source relationでの完全配送可否。
- 対象Android 15 SDK/AIDL V2でのPA/CA raw SECTIONの配送契約、個別demux割当、公式VTS artifact/variant/fixtureの確定。成立しない場合は公開APIで成立する経路を再設計し、規範契約を更新する。
- 実際の対象局の最大構成、必要同時購読・IP fragment・圧縮context・MFU/AU保持量、NTP途絶/不連続の許容条件。正本の候補資源算定を根拠から確定し、既存TS能力と同時利用の閉包を成立させる。
- 対象assetの実運用形式、非ADTS AACのdecoder構成・LATM変換の同値性、必要な追加形式の採否。MPU内の提示順・復号順対応の根拠または復号順累積式の等価条件を対象運用と正負fixtureで確定する。現行条件で対応できない形式を成功扱いせず、当該形式の採用判定時に契約を確定する。
- TvProviderの対象schemaと標準列未設定表現、および高度地上frontendの公開型対応。

設計判断と規範契約が正本文書だけで一意に読める時点で本項目を削除する。実装/build/実機/VTS未実行というだけの理由で存置しない。
