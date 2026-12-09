# Sessionの音声一覧と選択通知

PR #241 の公開AAC受入仕様 第7版と追補に加え、経路再生成後のTIF通知の到達を検査する。再生世代と出力が安定し、Sessionの通知処理が進む場合、最後に配信した一覧と選択が実出力に収束する。選択済みIDの通知は、そのIDを含む一覧の通知より後に行う。既存のRobolectric試験 `audioPresentationAcrossRouteRestartPublishesNewGeneration` が同じ順序を製品経路で検査する。

TLCは `java -cp /path/to/tla2tools.jar tlc2.TLC SessionAudioPublication.tla` で実行する。旧実装の負の対照は設定の `RefreshOnGeneration` を `FALSE` に変えると再現できる。
