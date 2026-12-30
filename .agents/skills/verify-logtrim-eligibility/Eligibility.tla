---------------------------- MODULE Eligibility ----------------------------
EXTENDS Integers

CONSTANT Broken
Chats == {"main", "delegate"}
VARIABLES day, wait, held, finished, receipt, activity, openChats, age
vars == <<day, wait, held, finished, receipt, activity, openChats, age>>

Init ==
    /\ day = 0 /\ wait = 1 /\ held = {}
    /\ finished = [c \in Chats |-> -1]
    /\ receipt = [c \in Chats |-> 0]
    /\ activity = [c \in Chats |-> 0]
    /\ openChats = Chats /\ age = 0

Tick ==
    /\ day < 3 /\ day' = day + 1 /\ age' = age + 1
    /\ UNCHANGED <<wait, held, finished, receipt, activity, openChats>>

Finish(c, auto) ==
    /\ finished' = [finished EXCEPT ![c] = IF auto THEN activity[c] ELSE day]
    /\ receipt' = IF auto THEN [receipt EXCEPT ![c] = day] ELSE receipt
    /\ openChats' = openChats \ {c} /\ age' = 0
    /\ UNCHANGED <<day, wait, held, activity>>

Reopen(c) ==
    /\ finished' = [finished EXCEPT ![c] = -1]
    /\ openChats' = openChats \cup {c}
    /\ UNCHANGED <<day, wait, held, receipt, activity, age>>

Say(c) ==
    /\ activity' = [activity EXCEPT ![c] = day] /\ age' = 0
    /\ UNCHANGED <<day, wait, held, finished, receipt, openChats>>

ChangePolicy ==
    /\ wait' \in 1..2 /\ held' \in SUBSET Chats
    /\ UNCHANGED <<day, finished, receipt, activity, openChats, age>>

Next == Tick \/ ChangePolicy \/
        (\E c \in Chats : Reopen(c) \/ Say(c) \/ (\E auto \in BOOLEAN : Finish(c, auto)))

Due(c) ==
    IF finished[c] = -1 /\ Broken # "ignore open" THEN FALSE
    ELSE LET delay == CASE Broken = "old wait" -> 1
                       [] Broken = "one day late" -> wait + 1
                       [] OTHER -> wait
         IN /\ finished[c] + delay <= day
            /\ Broken = "backdate" \/ receipt[c] + delay <= day
            /\ Broken = "no activity" \/ activity[c] + delay <= day

Eligible ==
    /\ held = {} \/ Broken = "no holds"
    /\ \A c \in (IF Broken = "parent only" THEN {"main"} ELSE Chats) : Due(c)

Allowed == openChats = {} /\ held = {} /\ age >= wait
NeverEarly == Eligible => Allowed
RecognizeDue == Allowed => Eligible
Spec == Init /\ [][Next]_vars
=============================================================================
