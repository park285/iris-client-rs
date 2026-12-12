---- MODULE ClientShutdown ----
EXTENDS Naturals
CONSTANTS Mutation, H3
Clients == 1..2
VARIABLES closed, calls, closers, owner, cleanup, jobs, lostRuntime, joined, badAdmission

closing == <<closed, closers, owner, cleanup, jobs, lostRuntime, joined>>
vars == <<closing, calls, badAdmission>>

Init ==
    /\ closed = FALSE
    /\ calls = [i \in Clients |-> "new"]
    /\ closers = [i \in Clients |-> "idle"]
    /\ owner = 0 /\ cleanup = "pending" /\ jobs = 0
    /\ lostRuntime = FALSE /\ joined = FALSE /\ badAdmission = FALSE

Check(i) ==
    LET stage == calls[i]
        pass == ~closed \/ (stage = "ready" /\ Mutation = "SkipDispatchCheck")
        next == CASE stage = "new" -> IF H3 THEN "epoch" ELSE "ready"
                  [] stage = "epoch" -> "ready"
                  [] OTHER -> "authorized"
    IN /\ stage \in {"new", "epoch", "ready"}
       /\ calls' = [calls EXCEPT ![i] = IF pass THEN next ELSE "closed"]
       /\ badAdmission' = (closed /\ calls'[i] # "closed")
       /\ UNCHANGED closing

Dispatch(i) ==
    /\ calls[i] = "authorized"
    /\ calls' = [calls EXCEPT ![i] = "inflight"]
    /\ UNCHANGED <<closing, badAdmission>>

Return(i) ==
    /\ calls[i] = "inflight"
    /\ calls' = [calls EXCEPT ![i] = IF closed /\ Mutation = "OverwriteResult" THEN "overwritten" ELSE "returned"]
    /\ UNCHANGED <<closing, badAdmission>>

StartClose(i) ==
    /\ closers[i] = "idle"
    /\ closed' = TRUE
    /\ closers' = [closers EXCEPT ![i] = IF H3 THEN "waiting" ELSE "done"]
    /\ UNCHANGED <<owner, cleanup, jobs, lostRuntime, joined, calls, badAdmission>>

Lock(i) ==
    /\ owner = 0 /\ closers[i] = "waiting"
    /\ owner' = i
    /\ UNCHANGED <<closed, closers, cleanup, jobs, lostRuntime, joined, calls, badAdmission>>

Spawn ==
    /\ owner # 0 /\ cleanup = "pending"
    /\ cleanup' = "running" /\ jobs' = jobs + 1
    /\ UNCHANGED <<closed, closers, owner, lostRuntime, joined, calls, badAdmission>>

FinishTask ==
    /\ cleanup = "running"
    /\ cleanup' = "finished" /\ jobs' = jobs - 1
    /\ UNCHANGED <<closed, closers, owner, lostRuntime, joined, calls, badAdmission>>

LoseRuntime ==
    /\ cleanup = "running" /\ ~lostRuntime
    /\ cleanup' = "cancelled" /\ jobs' = jobs - 1 /\ lostRuntime' = TRUE
    /\ UNCHANGED <<closed, closers, owner, joined, calls, badAdmission>>

Join ==
    /\ owner # 0 /\ cleanup \in {"finished", "cancelled"}
    /\ joined' = (cleanup = "finished")
    /\ cleanup' = IF joined' \/ Mutation = "CancelledAsComplete" THEN "complete" ELSE "pending"
    /\ UNCHANGED <<closed, closers, owner, jobs, lostRuntime, calls, badAdmission>>

ReturnClose(i) ==
    /\ owner = i /\ cleanup = "complete"
    /\ owner' = 0 /\ closers' = [closers EXCEPT ![i] = "done"]
    /\ UNCHANGED <<closed, cleanup, jobs, lostRuntime, joined, calls, badAdmission>>

CancelWaiter(i) ==
    /\ closers[i] = "waiting"
    /\ owner' = IF owner = i THEN 0 ELSE owner
    /\ closers' = [closers EXCEPT ![i] = "dropped"]
    /\ cleanup' = IF owner = i /\ cleanup = "running" /\ Mutation = "DetachCleanup" THEN "pending" ELSE cleanup
    /\ closed' = (Mutation # "ReopenOnDrop")
    /\ UNCHANGED <<jobs, lostRuntime, joined, calls, badAdmission>>

Advance ==
    \/ \E i \in Clients : Check(i) \/ Dispatch(i) \/ Return(i) \/ StartClose(i)
                         \/ Lock(i) \/ CancelWaiter(i) \/ ReturnClose(i)
    \/ Spawn \/ FinishTask \/ LoseRuntime \/ Join
Next ==
    \/ Advance
    \/ /\ \A i \in Clients : calls[i] \in {"closed", "returned"} /\ closers[i] \in {"dropped", "done"}
       /\ UNCHANGED vars

FairSpec == Init /\ [][Next]_vars /\ WF_vars(Advance)
CloseSettles ==
    <> ( /\ jobs = 0
         /\ owner = 0
         /\ \A i \in Clients : closers[i] \in {"dropped", "done"}
         /\ (H3 /\ (\E i \in Clients : closers[i] = "done") => cleanup = "complete" /\ joined))

NoNewAdmission == ~badAdmission
PreserveDispatchedResult == \A i \in Clients : calls[i] # "overwritten"
OneCleanupTask == jobs <= 1
CompleteRequiresJoin == H3 /\ (cleanup = "complete" \/ (\E i \in Clients : closers[i] = "done")) => joined
ClosedStaysClosed == (\E i \in Clients : closers[i] # "idle") => closed
====
