/-
  ScoredChoice.lean — guarantees for iogp-runtime/src/scored.rs (classifier scores → rule facts).
  Lean 4 core only (no Mathlib).  Check with:  lean formal/ScoredChoice.lean

  Scores are basis points (Nat, 0–10000), exactly as the Rust code decides them; time is in
  frame ticks (Nat), as in IogpAlerts.lean.

  §1  judge (scored.rs `judge`): abstention does not depend on the threshold; raising the
      threshold can only turn alerts into safes (alert_mono, safe_mono). So the MCC tuner's
      single sweep over thresholds (`Bridge::tune`) visits exactly the decisions the runtime makes.
  §2  resolve (scored.rs `apply`, hold + fallback): with a non-abstain fallback and only
      non-abstain decisions stored, the effective decision is never an abstention.
  §3  Suppress needs evidence: under on_abstain = suppress, an unsure frame yields an alert only
      if a confident alert was seen within the hold.
  §4  Emission: for a negated condition ("does not wear a harness") the compliance fact is
      emitted iff the effective decision is safe; an abstention with no history under suppress
      emits it, so silence cannot raise a negated rule.
  §5  Tuner bookkeeping: the four confusion counts partition the samples.
-/

/-! ## §1 judge -/

inductive Decision where
  | alert | safe | abstain
  deriving DecidableEq, Repr

/-- larger of the two side probabilities (scored.rs: `if a <= s { s } else { a }`) -/
def top (a s : Nat) : Nat := if a ≤ s then s else a

/-- scored.rs `judge a s u m tau`: abstain if neither side reaches `m` or an abstain choice
    outscores both; otherwise alert iff `tau ≤ a`. -/
def judge (a s u m tau : Nat) : Decision :=
  if top a s < m ∨ top a s < u then Decision.abstain
  else if tau ≤ a then Decision.alert else Decision.safe

def isAbstain : Decision → Bool
  | Decision.abstain => true
  | _ => false

theorem abstain_indep (a s u m t₁ t₂ : Nat) :
    isAbstain (judge a s u m t₁) = isAbstain (judge a s u m t₂) := by
  unfold judge
  by_cases h : top a s < m ∨ top a s < u
  · rw [if_pos h, if_pos h]
  · rw [if_neg h, if_neg h]
    by_cases h1 : t₁ ≤ a
    · by_cases h2 : t₂ ≤ a
      · rw [if_pos h1, if_pos h2]
      · rw [if_pos h1, if_neg h2]; rfl
    · by_cases h2 : t₂ ≤ a
      · rw [if_neg h1, if_pos h2]; rfl
      · rw [if_neg h1, if_neg h2]

theorem alert_mono (a s u m t₁ t₂ : Nat) (ht : t₁ ≤ t₂)
    (h : judge a s u m t₂ = Decision.alert) : judge a s u m t₁ = Decision.alert := by
  unfold judge at h ⊢
  by_cases hc : top a s < m ∨ top a s < u
  · rw [if_pos hc] at h; cases h
  · rw [if_neg hc] at h ⊢
    by_cases h2 : t₂ ≤ a
    · rw [if_pos (Nat.le_trans ht h2)]
    · rw [if_neg h2] at h; cases h

theorem safe_mono (a s u m t₁ t₂ : Nat) (ht : t₁ ≤ t₂)
    (h : judge a s u m t₁ = Decision.safe) : judge a s u m t₂ = Decision.safe := by
  unfold judge at h ⊢
  by_cases hc : top a s < m ∨ top a s < u
  · rw [if_pos hc] at h; cases h
  · rw [if_neg hc] at h ⊢
    by_cases h1 : t₁ ≤ a
    · rw [if_pos h1] at h; cases h
    · have h2 : ¬ t₂ ≤ a := by omega
      rw [if_neg h2]

/-- The "never" threshold (TAU_NEVER = 10001) never alerts on scores ≤ 10000. -/
theorem never_alerts (a s u m : Nat) (ha : a ≤ 10000) : judge a s u m 10001 ≠ Decision.alert := by
  intro h
  unfold judge at h
  by_cases hc : top a s < m ∨ top a s < u
  · rw [if_pos hc] at h; cases h
  · rw [if_neg hc] at h
    have hn : ¬ 10001 ≤ a := by omega
    rw [if_neg hn] at h; cases h

/-! ## §2 hold and fallback -/

/-- scored.rs `apply`: a confident decision is used directly; an abstention reuses the last
    confident decision `(ld, lt)` while `t ≤ lt + hold`, otherwise the fallback `fb`. -/
def resolve (d : Decision) (last : Option (Decision × Nat)) (t hold : Nat) (fb : Decision) : Decision :=
  match d with
  | Decision.abstain =>
    match last with
    | some (ld, lt) => if t ≤ lt + hold then ld else fb
    | none => fb
  | other => other

theorem resolve_total (d : Decision) (last : Option (Decision × Nat)) (t hold : Nat) (fb : Decision)
    (hfb : isAbstain fb = false)
    (hl : ∀ ld lt, last = some (ld, lt) → isAbstain ld = false) :
    isAbstain (resolve d last t hold fb) = false := by
  cases d with
  | alert => rfl
  | safe => rfl
  | abstain =>
    cases last with
    | none => exact hfb
    | some p =>
      obtain ⟨ld, lt⟩ := p
      show isAbstain (if t ≤ lt + hold then ld else fb) = false
      by_cases h : t ≤ lt + hold
      · rw [if_pos h]; exact hl ld lt rfl
      · rw [if_neg h]; exact hfb

/-- A confident decision is never overridden by the hold. -/
theorem resolve_direct (d : Decision) (last : Option (Decision × Nat)) (t hold : Nat) (fb : Decision)
    (hd : isAbstain d = false) : resolve d last t hold fb = d := by
  cases d with
  | alert => rfl
  | safe => rfl
  | abstain => exact absurd hd (by decide)

/-! ## §3 suppress needs evidence -/

theorem suppress_needs_evidence (last : Option (Decision × Nat)) (t hold : Nat)
    (h : resolve Decision.abstain last t hold Decision.safe = Decision.alert) :
    ∃ lt, last = some (Decision.alert, lt) ∧ t ≤ lt + hold := by
  cases last with
  | none =>
    change Decision.safe = Decision.alert at h
    cases h
  | some p =>
    obtain ⟨ld, lt⟩ := p
    change (if t ≤ lt + hold then ld else Decision.safe) = Decision.alert at h
    by_cases hc : t ≤ lt + hold
    · rw [if_pos hc] at h
      subst h
      exact ⟨lt, rfl, hc⟩
    · rw [if_neg hc] at h; cases h

/-! ## §4 emission -/

inductive Side where
  | present | absent

/-- scored.rs: the relation fact is emitted iff (absent side, safe) or (present side, alert). -/
def emits : Side → Decision → Bool
  | Side.absent, Decision.safe => true
  | Side.present, Decision.alert => true
  | _, _ => false

/-- Negated condition: no compliance fact ⇔ effective decision is not safe. -/
theorem negated_fact_iff_safe (e : Decision) : emits Side.absent e = true ↔ e = Decision.safe := by
  cases e with
  | alert => exact ⟨fun h => absurd h (by decide), fun h => by cases h⟩
  | safe => exact ⟨fun _ => rfl, fun _ => rfl⟩
  | abstain => exact ⟨fun h => absurd h (by decide), fun h => by cases h⟩

/-- Silence cannot raise a negated rule: an abstention with no confident history under
    suppress emits the compliance fact. -/
theorem abstain_suppress_emits (t hold : Nat) :
    emits Side.absent (resolve Decision.abstain none t hold Decision.safe) = true := rfl

/-- Positive condition ("uses a phone"): an abstention with no history under suppress emits no fact. -/
theorem abstain_suppress_silent_positive (t hold : Nat) :
    emits Side.present (resolve Decision.abstain none t hold Decision.safe) = false := rfl

/-! ## §5 tuner bookkeeping -/

-- exhaustive arms (no wildcards), so each equation lemma is unconditional for `simp only`
def isTP : Bool → Bool → Nat
  | true, true => 1 | true, false => 0 | false, true => 0 | false, false => 0
def isFP : Bool → Bool → Nat
  | true, true => 0 | true, false => 1 | false, true => 0 | false, false => 0
def isFN : Bool → Bool → Nat
  | true, true => 0 | true, false => 0 | false, true => 1 | false, false => 0
def isTN : Bool → Bool → Nat
  | true, true => 0 | true, false => 0 | false, true => 0 | false, false => 1

/-- count over (predicted alert, labelled alert) pairs -/
def cnt (f : Bool → Bool → Nat) : List (Bool × Bool) → Nat
  | [] => 0
  | (p, y) :: r => f p y + cnt f r

theorem confusion_partition (l : List (Bool × Bool)) :
    cnt isTP l + cnt isFP l + cnt isFN l + cnt isTN l = l.length := by
  induction l with
  | nil => rfl
  | cons hd r ih =>
    obtain ⟨p, y⟩ := hd
    cases p <;> cases y <;> simp only [cnt, isTP, isFP, isFN, isTN, List.length_cons] <;> omega
