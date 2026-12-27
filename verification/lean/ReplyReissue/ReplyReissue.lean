import Init

namespace ReplyReissue

structure Failure where
  status : Nat
  code : Option String
  reason : Option String
  deriving DecidableEq

def conflict (e : Failure) : Bool :=
  e.status == 409 && e.code == some "CLIENT_REQUEST_ID_FAILED" && e.reason == none

def preHandoff (e : Failure) : Prop :=
  (e.status = 409 ∧ e.code = some "CLIENT_REQUEST_ID_FAILED") ∧ e.reason = none

theorem conflict_exact (e : Failure) : conflict e = true ↔ preHandoff e := by
  simp [conflict, preHandoff]

theorem reason_blocks_reissue (e : Failure) (h : e.reason ≠ none) : conflict e = false := by
  cases decision : conflict e with
  | false => rfl
  | true => exact (h ((conflict_exact e).mp decision).2).elim

inductive Outcome
  | accepted (receipt : Nat)
  | rejected (generation : Nat) (error : Failure)
  | exhausted (error : Failure)
  | underivable (generation : Nat) (conflict : Failure) (cause : Nat)
  | pending

abbrev Id := List Nat
abbrev Calls := List (Nat × Id)
abbrev Send := Nat → Id → Option (Except Failure Nat)
abbrev Derive := Nat → Except Nat Id

def run (send : Send) (derive : Derive) (g : Nat) (rid : Id) (fuel : Nat) : Calls × Outcome :=
    let suffix := match send g rid with
      | none => ([], Outcome.pending)
      | some (.ok receipt) => ([], .accepted receipt)
      | some (.error e) =>
        if !conflict e then ([], .rejected g e)
        else match fuel with
          | 0 => ([], .exhausted e)
          | n + 1 =>
            match derive (g + 1) with
            | .error d => ([], .underivable (g + 1) e d)
            | .ok next => run send derive (g + 1) next n
    ((g, rid) :: suffix.1, suffix.2)

inductive Valid (send : Send) (derive : Derive) : Nat → Id → Nat → Calls → Outcome → Prop
  | pending (h : send g rid = none) : Valid send derive g rid n [(g, rid)] .pending
  | accepted (h : send g rid = some (.ok x)) : Valid send derive g rid n [(g, rid)] (.accepted x)
  | rejected (h : send g rid = some (.error e)) (no : ¬preHandoff e) :
      Valid send derive g rid n [(g, rid)] (.rejected g e)
  | exhausted (h : send g rid = some (.error e)) (yes : preHandoff e) :
      Valid send derive g rid 0 [(g, rid)] (.exhausted e)
  | underivable (h : send g rid = some (.error e)) (yes : preHandoff e)
      (bad : derive (g + 1) = .error d) :
      Valid send derive g rid (n + 1) [(g, rid)] (.underivable (g + 1) e d)
  | advance (h : send g rid = some (.error e)) (yes : preHandoff e)
      (ok : derive (g + 1) = .ok next) (tail : Valid send derive (g + 1) next n calls out) :
      Valid send derive g rid (n + 1) ((g, rid) :: calls) out

theorem run_valid (send : Send) (derive : Derive) (g : Nat) (rid : Id) (fuel : Nat) :
    Valid send derive g rid fuel (run send derive g rid fuel).1 (run send derive g rid fuel).2 := by
  induction fuel generalizing g rid with
  | zero =>
    rw [run]
    split
    · exact .pending ‹_›
    · exact .accepted ‹_›
    · split
      · apply Valid.rejected ‹_›
        simp_all [← conflict_exact]
      · apply Valid.exhausted ‹_›
        simp_all [← conflict_exact]
  | succ n ih =>
    rw [run]
    split
    · exact .pending ‹_›
    · exact .accepted ‹_›
    · split
      · apply Valid.rejected ‹_›
        simp_all [← conflict_exact]
      · simp only
        split
        · refine .underivable ‹_› ?_ ‹_›
          simp_all [← conflict_exact]
        · refine .advance ‹_› ?_ ‹_› (ih _ _)
          simp_all [← conflict_exact]

theorem Valid.generations (v : Valid send derive g rid n calls out) :
    calls.map Prod.fst = List.range' g calls.length ∧ calls.length ≤ n + 1 := by
  induction v with
  | advance _ _ _ _ ih =>
    simp only [List.map_cons, List.length_cons, List.range'_succ, ih.1]
    exact ⟨trivial, Nat.succ_le_succ ih.2⟩
  | _ => simp

theorem max_three (send : Send) (derive : Derive) (base : Id) :
    (run send derive 0 base 2).1.length ≤ 3 :=
  (run_valid send derive 0 base 2).generations.2

def suffix (second : Bool) : Id := [58, 114, if second then 50 else 49]

theorem suffix_distinct (base : Id) :
    base ++ suffix false ≠ base ++ suffix true := by
  simp [suffix]

theorem candidate_length (base : Id) (second : Bool) :
    (8 ≤ (base ++ suffix second).length ∧ (base ++ suffix second).length ≤ 160) ↔
    (5 ≤ base.length ∧ base.length ≤ 157) := by
  simp [suffix]

def digit (b : Nat) := 48 ≤ b && b ≤ 57

def hasSuffix (s : Id) : Bool :=
  match s.reverse with
  | [] => false
  | b :: bs => digit b && ((bs.dropWhile digit).take 2 == [114, 58])

def allowedByte (b : Nat) : Bool :=
  digit b || (65 ≤ b && b ≤ 90) || (97 ≤ b && b ≤ 122) || [46, 95, 58, 45].contains b

def reissue (base : Id) (second : Bool) : Option Id :=
  let candidate := base ++ suffix second
  if !hasSuffix base && 8 ≤ candidate.length && candidate.length ≤ 160 &&
      candidate.all allowedByte then some candidate else none

theorem reissue_exact (base : Id) (second : Bool) (output : Id) :
    reissue base second = some output ↔
      hasSuffix base = false ∧ 5 ≤ base.length ∧ base.length ≤ 157 ∧
      (∀ b ∈ base, allowedByte b = true) ∧ output = base ++ suffix second := by
  have valid : (suffix second).all allowedByte = true := by cases second <;> decide
  simp only [reissue, Bool.and_eq_true, Bool.not_eq_true', decide_eq_true_eq,
    List.all_append, valid, and_true, List.all_eq_true]
  have len := candidate_length base second
  split <;> simp_all <;> grind

theorem no_nested_suffix (base : Id) (first second : Bool) :
    reissue (base ++ suffix first) second = none := by
  have h : hasSuffix (base ++ suffix first) = true := by
    cases first <;> simp [hasSuffix, suffix, digit, List.reverse_append] <;> rfl
  simp [reissue, h]

def candidate (base : Id) (second : Bool) : Except Nat Id :=
  match reissue base second with
  | some rid => .ok rid
  | none => .error 0

def standard (base : Id) : Derive
  | 1 => candidate base false
  | 2 => candidate base true
  | _ => .error 0

private theorem candidate_eq {base output : Id} {second : Bool}
    (h : candidate base second = .ok output) : output = base ++ suffix second := by
  have ok : reissue base second = some output := by
    unfold candidate at h
    split at h <;> simp_all
  exact ((reissue_exact base second output).mp ok).2.2.2.2

theorem standard_trace (base : Id) (v : Valid send (standard base) 0 base 2 calls out) :
    calls = [(0, base)] ∨
    calls = [(0, base), (1, base ++ suffix false)] ∨
    calls = [(0, base), (1, base ++ suffix false), (2, base ++ suffix true)] := by
  cases v with
  | advance _ _ ok tail =>
    have eq := candidate_eq (second := false) (base := base) ok
    subst_vars
    cases tail with
    | advance _ _ ok last =>
      have eq := candidate_eq (second := true) (base := base) ok
      subst_vars
      cases last <;> exact Or.inr (Or.inr rfl)
    | _ => exact Or.inr (Or.inl rfl)
  | _ => exact Or.inl rfl

theorem standard_ids_unique (send : Send) (base : Id) :
    ((run send (standard base) 0 base 2).1.map Prod.snd).Nodup := by
  have longer (b : Bool) : base ≠ base ++ suffix b := by
    intro eq
    have len := congrArg List.length eq
    simp [suffix] at len
  have diff : suffix false ≠ suffix true := by simpa using suffix_distinct []
  rcases standard_trace base (run_valid send (standard base) 0 base 2) with h | h | h <;>
    rw [h] <;> simp [longer, diff]

def dispatches (refreshed : Nat → Bool) : Calls → Nat
  | [] => 0
  | (g, _) :: rest => (if refreshed g then 2 else 1) + dispatches refreshed rest

theorem dispatch_bound (refreshed : Nat → Bool) (calls : Calls) :
    dispatches refreshed calls ≤ 2 * calls.length := by
  induction calls with
  | nil => simp [dispatches]
  | cons call rest ih =>
    cases call
    simp only [dispatches, List.length_cons]
    split <;> omega

theorem max_six (send : Send) (derive : Derive) (base : Id) (refreshed : Nat → Bool) :
    dispatches refreshed (run send derive 0 base 2).1 ≤ 6 := by
  have n := max_three send derive base
  have d := dispatch_bound refreshed (run send derive 0 base 2).1
  omega

end ReplyReissue
