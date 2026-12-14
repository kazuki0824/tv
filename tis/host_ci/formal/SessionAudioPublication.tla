------------------ MODULE SessionAudioPublication ------------------
EXTENDS Naturals

CONSTANTS RefreshOnGeneration, TracksFirst
VARIABLES current, output, accepted, pending, published, selected, refresh
vars == <<current, output, accepted, pending, published, selected, refresh>>

(* 出力が準備済みの経路再生成を扱う。TIFの所有者は経路を受理する前後どちらでも
   集約済みの通知を消費できる。 *)
Modes == {"main", "sub", "main_sub"}
TargetTracks == IF output \in Modes THEN Modes ELSE {"physical"}
Init ==
    /\ current = 1
    /\ output \in Modes \cup {"physical", "none"}
    /\ accepted = 0
    /\ pending = TRUE
    /\ \/ /\ published = {"physical"}
          /\ selected \in {"physical", "none"}
       \/ /\ published = Modes
          /\ selected \in Modes
    /\ refresh = FALSE

AcceptRoute ==
    /\ accepted # current
    /\ accepted' = current
    /\ refresh' = (refresh \/ RefreshOnGeneration)
    /\ UNCHANGED <<current, output, pending, published, selected>>

ConsumeNotification ==
    /\ pending
    /\ pending' = FALSE
    /\ refresh' = (refresh \/ accepted = current)
    /\ UNCHANGED <<current, output, accepted, published, selected>>

PublishTracks ==
    /\ refresh
    /\ published # TargetTracks
    /\ published' = TargetTracks
    /\ UNCHANGED <<current, output, accepted, pending, selected, refresh>>

PublishSelection ==
    /\ refresh
    /\ (~TracksFirst \/ published = TargetTracks)
    /\ selected' = output
    /\ refresh' = FALSE
    /\ UNCHANGED <<current, output, accepted, pending, published>>

Idle == accepted = current /\ ~pending /\ ~refresh /\ UNCHANGED vars
Next == AcceptRoute \/ ConsumeNotification \/ PublishTracks \/ PublishSelection \/ Idle
Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(AcceptRoute)
    /\ WF_vars(ConsumeNotification)
    /\ WF_vars(PublishTracks)
    /\ WF_vars(PublishSelection)

(* 一覧の通知後には旧選択が残り得る。選択通知はIDが変わる時点だけを検査する。 *)
SelectionFollowsTracks ==
    [][selected' # selected =>
           /\ published = TargetTracks
           /\ (selected' = "none" \/ selected' \in published)]_vars
PublicationConverges == <>[](accepted = current /\ published = TargetTracks /\ selected = output)
=====================================================================
