# Sessionの音声一覧と選択通知

PR #241 の公開AAC受入仕様 第7版と追補に加え、経路再生成後のTIF通知の到達を検査する。再生世代と出力が安定し、Sessionの通知処理が進む場合、最後に配信した一覧と選択が実出力に収束する。物理トラックから論理トラックへの変更と、論理トラックから物理トラックまたは選択なしへの復帰を扱う。選択が変わる通知の時点で新しい一覧の通知が先に済んでおり、IDがあればその一覧に含まれる。既存のRobolectric試験 `audioPresentationAcrossRouteRestartPublishesNewGeneration` が同じ順序を製品経路で検査する。

同一世代で音声出力が変わらず、構成照合の成功だけが遅れる場合も扱う。照合中は選択を解除でき、照合が確定すると現行出力に基づき一覧と選択を再通知する。

TLCは `java -cp /path/to/tla2tools.jar tlc2.TLC SessionAudioPublication.tla` で実行する。通知順の負の対照は設定の `TracksFirst` だけを `FALSE` にすると `SelectionFollowsTracks` に違反する。収束性の負の対照は `RefreshOnGeneration` または `RefreshOnMatching` だけを `FALSE` にすると `PublicationConverges` に違反する。
