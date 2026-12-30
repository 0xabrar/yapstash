--------------------------- MODULE Archive ---------------------------
EXTENDS Naturals, FiniteSets

CONSTANT Fault
VARIABLES thread, log, pending, selected, owed, phase
vars == <<thread, log, pending, selected, owed, phase>>

Empty == [app |-> {}, provider |-> {}]
Snapshot == [app |-> thread, provider |-> log]
Visible(rows) == {pair[1] : pair \in rows}

Init ==
    /\ thread = {"original", "report"} /\ log = {"original", "provider_only"}
    /\ pending = Empty /\ selected = {} /\ owed = {} /\ phase = "idle"

AppStep ==
    /\ phase # "sealed"
    /\ UNCHANGED <<pending, selected, owed, phase>>
    /\ \/ /\ thread' = thread \ {"report"}
          /\ UNCHANGED log
       \/ /\ thread' = thread \cup {"repeat"}
          /\ UNCHANGED log
       \/ /\ thread' = thread \ {"repeat"}
          /\ UNCHANGED log
       \/ /\ "report" \in thread
          /\ thread' = (thread \ {"report"}) \cup {"edited_report"}
          /\ UNCHANGED log
       \/ /\ log' \in SUBSET (thread \cup log)
          /\ UNCHANGED thread

Read ==
    /\ phase = "idle" /\ phase' = "saving" /\ pending' = Snapshot
    /\ UNCHANGED <<thread, log, selected, owed>>

Commit ==
    LET app == pending.app
        provider == pending.provider
        keep == CASE Fault = "skip" -> Visible(selected)
                  [] Fault = "count" /\ Cardinality(app) = Cardinality(Visible(selected))
                     -> Visible(selected)
                  [] Fault = "text" /\ "original" \in app -> app \ {"repeat"}
                  [] Fault = "stale" -> app \cup Visible(selected)
                  [] Fault = "reread" -> app \cup thread
                  [] OTHER -> app
        extra == CASE Fault = "provider" -> provider \ app
                   [] Fault = "twice" -> provider \cap app
                   [] OTHER -> {}
    IN /\ phase = "saving" /\ phase' = "idle"
       /\ selected' = (keep \X {"t3"}) \cup (extra \X {"provider"})
       /\ owed' = app
       /\ pending' = Empty
       /\ UNCHANGED <<thread, log>>

Crash ==
    /\ phase = "saving" /\ phase' = "idle" /\ pending' = Empty
    /\ selected' = IF Fault = "torn" THEN {} ELSE selected
    /\ UNCHANGED <<thread, log, owed>>

Seal ==
    /\ phase = "idle" /\ phase' = "sealed"
    /\ UNCHANGED <<thread, log, pending, selected, owed>>

Next == AppStep \/ Read \/ Commit \/ Crash \/ Seal \/ (phase = "sealed" /\ UNCHANGED vars)
Spec == Init /\ [][Next]_vars
Readable == owed \subseteq Visible(selected)
ExactlyOnce == Cardinality(selected) = Cardinality(Visible(selected))
Current == Visible(selected) \subseteq owed
=============================================================================
