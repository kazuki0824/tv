------------------ MODULE SessionAudioPublication ------------------
EXTENDS Naturals

CONSTANT RefreshOnGeneration
VARIABLES current, output, accepted, pending, published, selected, refresh
vars == <<current, output, accepted, pending, published, selected, refresh>>

(* One route regeneration with an already available output. The TIF owner
   can consume the coalesced notification before or after accepting the route. *)
Modes == {"main", "sub", "main_sub"}
TargetTracks == IF output \in Modes THEN Modes ELSE {"physical"}
Init ==
    /\ current = 1
    /\ output \in Modes \cup {"physical", "none"}
    /\ accepted = 0
    /\ pending = TRUE
    /\ published = {"physical"}
    /\ selected = "none"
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
    /\ published = TargetTracks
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

SelectionWasPublished == selected = "none" \/ selected \in published
PublicationConverges == <>[](accepted = current /\ published = TargetTracks /\ selected = output)
=====================================================================
