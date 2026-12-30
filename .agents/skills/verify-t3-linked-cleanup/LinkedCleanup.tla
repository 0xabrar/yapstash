--------------------------- MODULE LinkedCleanup ---------------------------
CONSTANT Broken
VARIABLES live, held, pending, requested, purged, unsafe
vars == <<live, held, pending, requested, purged, unsafe>>

Attached == {"main", "side", "delegate"}
Chats == Attached \cup {"fork"}
Roots == {"main", "fork"}

Init == /\ live = Chats
        /\ held \in SUBSET Chats
        /\ pending = {}
        /\ requested = {}
        /\ purged = {}
        /\ unsafe = FALSE

ChangeReadiness ==
    /\ pending = {} \/ requested # {}
    /\ held' \in SUBSET live
    /\ UNCHANGED <<live, pending, requested, purged, unsafe>>

Ready == held = {} \/ (Broken = "ignoreFork" /\ held = {"fork"})

Plan ==
    /\ pending = {}
    /\ live # {}
    /\ Ready
    /\ pending' = Roots \cap live
    /\ UNCHANGED <<live, held, requested, purged, unsafe>>

Stop ==
    /\ pending # {}
    /\ pending' = {}
    /\ UNCHANGED <<live, held, requested, purged, unsafe>>

Delete(t) ==
    /\ t \in pending
    /\ Ready \/ Broken = "skipRecheck"
    /\ LET taken == CASE t = "fork" -> {"fork"}
                       [] t = "main" /\ Broken = "cascadeFork" -> Chats
                       [] t = "main" /\ Broken = "skipDelegate" -> {"main", "side"}
                       [] OTHER -> Attached
       IN /\ live' = live \ taken
          /\ pending' = pending \ taken
          /\ held' = held \ taken
    /\ unsafe' = (unsafe \/ held # {})
    /\ requested' = requested \cup {t}
    /\ UNCHANGED purged

ForkHistory == IF "fork" \in live /\ Broken # "purgeSource"
               THEN {"side", "main"} ELSE {}
Purge ==
    /\ \E t \in Chats \ (live \cup ForkHistory \cup purged) : purged' = purged \cup {t}
    /\ UNCHANGED <<live, held, pending, requested, unsafe>>

Next == ChangeReadiness \/ Plan \/ Stop \/ Delete("main") \/ Delete("fork") \/ Purge
Spec == Init /\ [][Next]_vars

WaitForGroup == ~unsafe
AttachedStayTogether == live \cap Attached \in {{}, Attached}
ForkNeedsRequest == "fork" \notin live => "fork" \in requested
ForkKeepsHistory == "fork" \in live => purged \cap {"side", "main"} = {}
=============================================================================
