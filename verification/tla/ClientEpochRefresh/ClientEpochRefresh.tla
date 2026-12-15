---- MODULE ClientEpochRefresh ----
EXTENDS Naturals, FiniteSets
CONSTANTS Mutation, CallCount, LastEpoch, InitialCache
Calls == 1..CallCount
VARIABLES closed, server, cache, clock, calls, lostNew, keptOld, redundant, skipped, evicted, afterClose
vars == <<closed, server, cache, clock, calls, lostNew, keptOld, redundant, skipped, evicted, afterClose>>
observations == <<lostNew, keptOld, redundant, skipped, evicted, afterClose>>

Original(i) == [id |-> i, body |-> i, deadline |-> 1]
Loading == {i \in Calls : calls[i].phase = "loading"}

Init ==
    /\ closed = FALSE /\ skipped = FALSE /\ evicted = FALSE /\ afterClose = FALSE
    /\ server = 1 /\ cache = InitialCache /\ clock = 0
    /\ calls = [i \in Calls |-> [phase |-> "lookup", epoch |-> 0, sent |-> 0,
                                  allowed |-> TRUE, permissionAt |-> 0, request |-> Original(i)]]
    /\ lostNew = FALSE /\ keptOld = FALSE /\ redundant = FALSE

Lookup(i) ==
    /\ calls[i].phase = "lookup" /\ ~closed
    /\ clock < calls[i].request.deadline
    /\ calls' = [calls EXCEPT ![i].phase = IF cache = 0 THEN "waiting" ELSE "signed",
                              ![i].epoch = cache, ![i].permissionAt = clock]
    /\ UNCHANGED <<closed, server, cache, clock, observations>>

Acquire(i) ==
    LET fetch == cache = 0 \/ Mutation = "SkipCacheRecheck"
    IN /\ calls[i].phase = "waiting"
       /\ ~closed \/ Mutation = "LoadAfterClose"
       /\ Loading = {} \/ Mutation = "NoLoadLock"
       /\ clock < calls[i].request.deadline
       /\ calls' = [calls EXCEPT ![i].phase = IF fetch THEN "loading" ELSE "signed",
                                 ![i].epoch = IF fetch THEN server ELSE cache,
                                 ![i].permissionAt = clock]
       /\ redundant' = (fetch /\ cache # 0)
       /\ afterClose' = (closed /\ fetch)
       /\ UNCHANGED <<closed, server, cache, clock, lostNew, keptOld, skipped, evicted>>

Store(i) ==
    /\ calls[i].phase = "loading"
    /\ cache' = calls[i].epoch
    /\ calls' = [calls EXCEPT ![i].phase = "signed"]
    /\ UNCHANGED <<closed, server, clock, observations>>

Authorize(i) ==
    /\ calls[i].phase = "signed"
    /\ ~closed \/ (calls[i].sent = 1 /\ Mutation = "RetryAfterClose")
    /\ clock < calls[i].request.deadline
    /\ calls' = [calls EXCEPT ![i].phase = "authorized", ![i].permissionAt = clock]
    /\ afterClose' = closed
    /\ UNCHANGED <<closed, server, cache, clock, lostNew, keptOld, redundant, skipped, evicted>>

Send(i) ==
    /\ calls[i].phase = "authorized"
    /\ calls' = [calls EXCEPT ![i].phase = "sent", ![i].sent = @ + 1]
    /\ UNCHANGED <<closed, server, cache, clock, observations>>

Respond(i, answer) ==
    LET c == calls[i]
        mismatch == answer = "mismatch"
        refresh == mismatch \/ (answer = "other401" /\ Mutation = "Any401")
        forget == (refresh \/ Mutation = "ForgetOnTerminal") /\ (cache = c.epoch \/ Mutation = "ForgetNewer")
                  /\ (c.sent = 1 \/ Mutation # "KeepSecond")
        retry == refresh /\ ((c.sent = 1 /\ Mutation # "SkipRefresh") \/ Mutation = "RefreshTwice")
        request == IF retry /\ Mutation = "RenewDeadline" THEN [c.request EXCEPT !.deadline = 2]
                   ELSE IF retry /\ Mutation = "ReplaceBody" THEN [c.request EXCEPT !.body = 0]
                   ELSE IF retry /\ Mutation = "ReplaceId" THEN [c.request EXCEPT !.id = 0]
                   ELSE c.request
    IN /\ c.phase = "sent"
       /\ mismatch => c.epoch # server
       /\ cache' = IF forget THEN 0 ELSE cache
       /\ evicted' = (~mismatch /\ cache' # cache)
       /\ lostNew' = (cache # 0 /\ cache # c.epoch /\ cache' # cache)
       /\ keptOld' = (mismatch /\ cache' = c.epoch)
       /\ calls' = [calls EXCEPT ![i].phase = IF retry THEN "lookup" ELSE "done",
                                 ![i].allowed = (~retry \/ mismatch), ![i].request = request]
       /\ skipped' = (mismatch /\ c.sent = 1 /\ calls'[i].phase # "lookup")
       /\ UNCHANGED <<closed, server, clock, redundant, afterClose>>

Stop(i) ==
    /\ calls[i].phase # "done"
    /\ calls' = [calls EXCEPT ![i].phase = "done"]
    /\ UNCHANGED <<closed, server, cache, clock, observations>>

Next ==
    \/ \E i \in Calls : Lookup(i) \/ Acquire(i) \/ Store(i) \/ Authorize(i) \/ Send(i) \/ Stop(i)
                        \/ (\E a \in {"mismatch", "other401", "terminal"} : Respond(i, a))
    \/ /\ ~closed /\ closed' = TRUE
       /\ UNCHANGED <<server, cache, clock, calls, observations>>
    \/ /\ server < LastEpoch /\ server' = server + 1
       /\ UNCHANGED <<closed, cache, clock, calls, observations>>
    \/ /\ clock < 2 /\ clock' = clock + 1
       /\ UNCHANGED <<closed, server, cache, calls, observations>>
    \/ /\ \A i \in Calls : calls[i].phase = "done"
       /\ UNCHANGED vars

SingleLoader == Cardinality(Loading) <= 1
LateMismatchKeepsNewEpoch == ~lostNew
MismatchEvictsUsedEpoch == ~keptOld
RefreshNeedsMismatch == \A i \in Calls : calls[i].allowed
AtMostOneRefresh == \A i \in Calls : calls[i].sent <= 2
SameRequestAndDeadline == \A i \in Calls : calls[i].request = Original(i)
PermissionBeforeDeadline == \A i \in Calls : calls[i].permissionAt < calls[i].request.deadline
ReuseLoadedEpoch == ~redundant
FirstMismatchRequestsRefresh == ~skipped
TerminalKeepsCache == ~evicted
ClosedBlocksNewWork == ~afterClose
====
