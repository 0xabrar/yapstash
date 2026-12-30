--------------------------- MODULE SessionHistory ---------------------------
CONSTANT Broken
VARIABLES evidence, savedBefore, replaced, imported, due, saved, checked, done, gone
vars == <<evidence, savedBefore, replaced, imported, due, saved, checked, done, gone>>

Init ==
    /\ evidence \in {"standalone", "default", "named", "missing", "conflict"}
    /\ savedBefore \in BOOLEAN
    /\ replaced = FALSE /\ imported = FALSE /\ due = FALSE
    /\ saved = FALSE /\ checked = FALSE /\ done = FALSE /\ gone = FALSE

FirstImport ==
    /\ ~saved /\ evidence = "standalone"
    /\ evidence' \in {"default", "named"}
    /\ UNCHANGED <<savedBefore, replaced, imported, due, saved, checked, done, gone>>
Replace ==
    /\ ~saved /\ ~replaced /\ evidence # "standalone"
    /\ replaced' = TRUE
    /\ UNCHANGED <<evidence, savedBefore, imported, due, saved, checked, done, gone>>
Import ==
    /\ ~saved /\ replaced /\ ~imported
    /\ imported' = TRUE
    /\ UNCHANGED <<evidence, savedBefore, replaced, due, saved, checked, done, gone>>
SettleAndWait ==
    /\ ~saved /\ ~due /\ evidence # "standalone"
    /\ due' = TRUE
    /\ UNCHANGED <<evidence, savedBefore, replaced, imported, saved, checked, done, gone>>
Save ==
    /\ ~saved /\ saved' = TRUE
    /\ UNCHANGED <<evidence, savedBefore, replaced, imported, due, checked, done, gone>>
Recheck ==
    /\ saved /\ ~checked /\ ~done /\ checked' = TRUE
    /\ UNCHANGED <<evidence, savedBefore, replaced, imported, due, saved, done, gone>>

Known == evidence \in {"default", "named"}
Linked == evidence # "standalone"
          /\ (~replaced \/ savedBefore \/ evidence = "default"
              \/ (evidence = "named" /\ Broken # (IF imported THEN "missOwner" ELSE "missOriginal")))
Hold == (evidence = "missing" /\ Broken # "ignoreMissing") \/ evidence = "conflict"
Clean ==
    /\ ~done /\ (checked \/ Broken = "skipCheck")
    /\ done' = TRUE
    /\ gone' = (~Hold /\ IF Linked THEN due /\ ~imported
                         ELSE imported \/ (evidence = "standalone" /\ Broken = "trustApp"))
    /\ UNCHANGED <<evidence, savedBefore, replaced, imported, due, saved, checked>>
Next == FirstImport \/ Replace \/ Import \/ SettleAndWait \/ Save \/ Recheck \/ Clean \/ (done /\ UNCHANGED vars)
Spec == Init /\ [][Next]_vars
KeepStandalone == evidence = "standalone" => ~gone
KeepOpenHistory == gone => due
KeepUncertainHistory == gone => Known
VerifiedFirst == gone => saved /\ checked
CleanKnownHistory == (done /\ due /\ Known /\ ~imported) => gone
=============================================================================
