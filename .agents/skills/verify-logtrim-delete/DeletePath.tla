---------------------------- MODULE DeletePath ----------------------------
EXTENDS Naturals

CONSTANTS
    Max,
    Quiet,
    SecondCopy,
    NewAgents,
    Unknown,
    Broken

Agents == {"agent", "newAgent"}
OfClaude == {"log", "copy"} \union Agents
Originals == {"thread", "log", "copy"} \union Agents

VARIABLES
    pc,
    text,
    covered,
    durable,
    listed,
    read,
    todo,
    due,
    uncoveredDeletes

vars == <<pc, text, covered, durable, listed, read, todo, due, uncoveredDeletes>>

None == [f \in Originals |-> 0]

Kept(f, in) == IF f = "copy" /\ in["copy"] = 0 /\ in["log"] > 0 THEN 1 ELSE in[f]

Init ==
    /\ pc = "idle"
    /\ text = [f \in Originals |->
                 CASE f = "copy" -> (IF SecondCopy THEN 1 ELSE 0)
                   [] f = "newAgent" -> 0
                   [] OTHER -> 1]
    /\ covered = None /\ durable = None /\ read = None /\ due = None
    /\ listed = {} /\ todo = {} /\ uncoveredDeletes = {}

There(all) == {f \in all : text[f] > 0}
Selected == IF text["log"] > 0 THEN There(Originals \ {"copy"}) ELSE There(Originals)
Goto(next) == pc' = next
Stop == Goto("idle") /\ todo' = {} /\ read' = None /\ due' = None /\ listed' = {}

----------------------------------------------------------------------------

Unreadable == Max + 1
Visible(n) == IF n = Unreadable THEN 1 ELSE n

AppCanWrite == Quiet => pc \in {"idle", "save", "list"}

AppWrites(f) ==
    /\ AppCanWrite
    /\ text[f] \in 1..(Max - 1)
    /\ text' = [text EXCEPT ![f] = @ + 1]
    /\ UNCHANGED <<pc, covered, durable, listed, read, todo, due, uncoveredDeletes>>

AppWritesUnknown(f) ==
    /\ Unknown /\ AppCanWrite /\ text[f] = 1
    /\ text' = [text EXCEPT ![f] = Unreadable]
    /\ UNCHANGED <<pc, covered, durable, listed, read, todo, due, uncoveredDeletes>>

AppStartsAgent ==
    /\ AppCanWrite /\ NewAgents /\ text["log"] > 0 /\ text["newAgent"] = 0 /\ covered["newAgent"] = 0
    /\ text' = [text EXCEPT !["newAgent"] = 1]
    /\ UNCHANGED <<pc, covered, durable, listed, read, todo, due, uncoveredDeletes>>

----------------------------------------------------------------------------

RunStarts ==
    /\ pc = "idle" /\ There(Originals) # {}
    /\ Goto("save") /\ todo' = Selected
    /\ UNCHANGED <<text, covered, durable, listed, read, due, uncoveredDeletes>>

ChangedAfterDeletion(f) ==
    /\ text["thread"] = 0
    /\ Visible(text[f]) # Kept(f, covered)
    /\ Broken # "advance checkpoint"
    /\ ~(f = "copy" /\ Broken = "saved history")

ConflictingCopies(f) ==
    \/ (f = "copy" /\ covered["log"] > 1 /\ (Broken # "saved history" \/ text[f] < covered["log"]))
    \/ (f = "log" /\ Visible(text["copy"]) > 1)

SaveReads(f) ==
    /\ pc = "save" /\ f \in todo
    /\ IF ChangedAfterDeletion(f) \/ ConflictingCopies(f)
       THEN Stop
       ELSE /\ read' = [read EXCEPT ![f] = Visible(text[f])] /\ todo' = todo \ {f}
            /\ UNCHANGED <<pc, listed, due>>
    /\ UNCHANGED <<text, covered, durable, uncoveredDeletes>>

Groups == {{"thread", "log", "copy"}, {"agent"}, {"newAgent"}}

SaveCommits(group) ==
    /\ pc = "save" /\ group \intersect todo = {}
    /\ \E f \in group : read[f] > 0
    /\ covered' = [f \in Originals |-> IF f \in group /\ read[f] > 0 THEN read[f] ELSE covered[f]]
    /\ durable' = IF Broken = "synchronous=FULL" THEN durable ELSE covered'
    /\ read' = [f \in Originals |-> IF f \in group THEN 0 ELSE read[f]]
    /\ UNCHANGED <<pc, text, listed, todo, due, uncoveredDeletes>>

SaveDone ==
    /\ pc = "save" /\ todo = {} /\ read = None
    /\ Goto("list")
    /\ UNCHANGED <<text, covered, durable, listed, read, todo, due, uncoveredDeletes>>

DiskCatchesUp ==
    /\ durable # covered /\ durable' = covered
    /\ UNCHANGED <<pc, text, covered, listed, read, todo, due, uncoveredDeletes>>

----------------------------------------------------------------------------

Lists ==
    /\ pc = "list"
    /\ listed' = Selected
    /\ todo' = There(Originals)
    /\ Goto("check")
    /\ UNCHANGED <<text, covered, durable, read, due, uncoveredDeletes>>

Checks(f) ==
    /\ pc = "check" /\ f \in todo
    /\ IF (Visible(text[f]) = Kept(f, covered) \/ Broken = "check_chat")
          /\ (text[f] # Unreadable \/ Broken = "initial unknown")
       THEN /\ read' = [read EXCEPT ![f] = text[f]] /\ todo' = todo \ {f}
            /\ UNCHANGED <<pc, listed, due>>
       ELSE Stop
    /\ UNCHANGED <<text, covered, durable, uncoveredDeletes>>

BeginsToDelete ==
    /\ pc = "check" /\ todo = {}
    /\ Goto(IF "thread" \in listed THEN "last check of the thread" ELSE "last check of the logs")
    /\ todo' = IF "thread" \in listed THEN {} ELSE listed \intersect OfClaude
    /\ UNCHANGED <<text, covered, durable, listed, read, due, uncoveredDeletes>>

----------------------------------------------------------------------------

Uncovered(f, had) == had[f] > Kept(f, durable)

Remove(f) ==
    /\ uncoveredDeletes' = uncoveredDeletes \union
         (IF ~Uncovered(f, text) THEN {}
          ELSE {<<f, IF Uncovered(f, due) THEN "before the last check" ELSE "after it">>})
    /\ text' = [text EXCEPT ![f] = 0]

Unchanged(f) == text[f] = read[f]
                \/ (Broken = "final unknown" /\ text[f] = Unreadable /\ read[f] = 1)

ChecksThreadAgain ==
    /\ pc = "last check of the thread"
    /\ IF Unchanged("thread") \/ Broken = "is_unchanged for the thread"
       THEN Goto("ask T3 Code") /\ due' = text /\ UNCHANGED <<listed, read, todo>>
       ELSE Stop
    /\ UNCHANGED <<text, covered, durable, uncoveredDeletes>>

T3Deletes ==
    /\ pc = "ask T3 Code"
    /\ Remove("thread")
    /\ Goto("last check of the logs") /\ todo' = listed \intersect OfClaude /\ due' = None
    /\ UNCHANGED <<covered, durable, listed, read>>

ChecksLogAgain(f) ==
    /\ pc = "last check of the logs" /\ f \in todo
    /\ IF Unchanged(f) \/ Broken = "is_unchanged for the logs"
       THEN /\ todo' = todo \ {f} /\ UNCHANGED <<pc, listed, read>>
            /\ due' = IF todo = listed \intersect OfClaude THEN text ELSE due
       ELSE Stop
    /\ UNCHANGED <<text, covered, durable, uncoveredDeletes>>

BeginsToRemove ==
    /\ pc = "last check of the logs" /\ todo = {}
    /\ Goto("remove the folder")
    /\ UNCHANGED <<text, covered, durable, listed, read, todo, due, uncoveredDeletes>>

RemovesFromFolder(f) ==
    /\ pc = "remove the folder" /\ f \in There(Agents)
    /\ Remove(f)
    /\ UNCHANGED <<pc, covered, durable, listed, read, todo, due>>

FolderIsGone ==
    /\ pc = "remove the folder" /\ There(Agents) = {}
    /\ Goto("remove the logs")
    /\ UNCHANGED <<text, covered, durable, listed, read, todo, due, uncoveredDeletes>>

RemovesLog(f) ==
    /\ pc = "remove the logs" /\ f \in There({"log", "copy"})
    /\ Remove(f)
    /\ UNCHANGED <<pc, covered, durable, listed, read, todo, due>>

RunEnds ==
    /\ pc = "remove the logs" /\ There({"log", "copy"}) = {}
    /\ Stop
    /\ UNCHANGED <<text, covered, durable, uncoveredDeletes>>

RunIsInterrupted ==
    /\ pc # "idle"
    /\ Stop /\ covered' = durable
    /\ UNCHANGED <<text, durable, uncoveredDeletes>>

Done == pc = "idle" /\ There(Originals) = {} /\ UNCHANGED vars

Next ==
    \/ \E f \in Originals : AppWrites(f)
    \/ \E f \in Originals : AppWritesUnknown(f)
    \/ AppStartsAgent
    \/ RunStarts
    \/ \E f \in Originals : SaveReads(f)
    \/ \E group \in Groups : SaveCommits(group)
    \/ SaveDone
    \/ DiskCatchesUp
    \/ Lists
    \/ \E f \in Originals : Checks(f)
    \/ BeginsToDelete
    \/ ChecksThreadAgain
    \/ T3Deletes
    \/ \E f \in Originals : ChecksLogAgain(f)
    \/ BeginsToRemove
    \/ \E f \in Originals : RemovesFromFolder(f)
    \/ FolderIsGone
    \/ \E f \in Originals : RemovesLog(f)
    \/ RunEnds
    \/ RunIsInterrupted
    \/ Done

Spec == Init /\ [][Next]_vars

----------------------------------------------------------------------------
DeleteOnlyWithDurableCoverage == uncoveredDeletes = {}

FrozenCheckpoints == text["thread"] = 0 /\ pc = "save" =>
    \A f \in OfClaude : read[f] = 0 \/ read[f] = Kept(f, covered)

NoConflictingTails == ~(covered["log"] > 1 /\ covered["copy"] > 1)

LastCheckNoticesEverything == \A l \in uncoveredDeletes : l[2] # "before the last check"

NothingIsEverDeleted == \E f \in {"thread", "log", "agent"} : text[f] > 0
=============================================================================
