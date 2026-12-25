/-! What a certificate of a block is worth. `votes` are the validators whose signatures were checked: each is one of those
that the genesis names, and none is counted twice. -/
namespace Chain

variable {V : Type} [DecidableEq V]

/-- As `wtn-chain` counts: more than two thirds. -/
structure Certifies (all votes : List V) : Prop where
  known : ∀ v ∈ votes, v ∈ all
  once : votes.Nodup
  enough : all.length * 2 < votes.length * 3

theorem length_le_of_subset {a b : List V} (once : a.Nodup) (sub : ∀ v ∈ a, v ∈ b) : a.length ≤ b.length := by
  induction a generalizing b with
  | nil => simp
  | cons x xs ih =>
    have ⟨out, once⟩ := List.nodup_cons.mp once
    have here := sub x (by simp)
    have := ih (b := b.erase x) once fun v hv => by
      have ne : v ≠ x := fun e => out (e ▸ hv)
      exact (List.mem_erase_of_ne ne).mpr (sub v (by simp [hv]))
    have := List.length_erase_of_mem here
    have : 0 < b.length := List.length_pos_of_mem here
    simp only [List.length_cons]; omega

omit [DecidableEq V] in
theorem split (votes : List V) (p : V → Bool) :
    (votes.filter p).length + (votes.filter fun v => !p v).length = votes.length := by
  induction votes with
  | nil => rfl
  | cons x xs ih => cases h : p x <;> simp [h] <;> omega

/-- Those who signed both. -/
def both (a b : List V) : List V := a.filter (b.contains ·)

/-- Two certificates share more than a third of all validators: so many are shown by the evidence of two heads. -/
theorem shared {all a b : List V} (ha : Certifies all a) (hb : Certifies all b) :
    all.length < (both a b).length * 3 := by
  have parts := split a (b.contains ·)
  have once : (b ++ a.filter fun v => !b.contains v).Nodup := by
    refine List.nodup_append.mpr ⟨hb.once, ha.once.filter _, ?_⟩
    intro x hx y hy e
    subst e
    simp [hx] at hy
  have fits := length_le_of_subset (b := all) once fun v hv => by
    rcases List.mem_append.mp hv with h | h
    · exact hb.known v h
    · exact ha.known v (List.mem_filter.mp h).1
  have := ha.enough
  have := hb.enough
  simp only [List.length_append] at fits
  unfold both
  omega

/-- If no more than a third would sign two blocks of one height, one height has one certified block. -/
theorem one_block {B : Type} {all bad : List V} (signed : V → B → Prop)
    (few : bad.length * 3 ≤ all.length) (single : ∀ v ∈ all, v ∉ bad → ∀ x y, signed v x → signed v y → x = y)
    {x y : B} {a b : List V} (ha : Certifies all a) (hb : Certifies all b)
    (sa : ∀ v ∈ a, signed v x) (sb : ∀ v ∈ b, signed v y) : x = y := by
  have more := shared ha hb
  by_cases h : ∀ v ∈ both a b, v ∈ bad
  · have := length_le_of_subset (ha.once.filter _) h
    unfold both at more
    omega
  · have ⟨v, hv⟩ := Classical.not_forall.mp h
    have ⟨inBoth, good⟩ := Classical.not_imp.mp hv
    have ⟨ina, inb⟩ := List.mem_filter.mp inBoth
    exact single v (ha.known v ina) good x y (sa v ina) (sb v (by simpa using inb))

/-- A wrong state needs far more: unless more than two thirds sign what they didn't compute, what is certified is so. -/
theorem right {B : Type} {all bad : List V} (signed : V → B → Prop) (Right : B → Prop)
    (few : bad.length * 3 ≤ all.length * 2) (honest : ∀ v ∈ all, v ∉ bad → ∀ x, signed v x → Right x)
    {x : B} {votes : List V} (h : Certifies all votes) (sx : ∀ v ∈ votes, signed v x) : Right x := by
  by_cases every : ∀ v ∈ votes, v ∈ bad
  · have := length_le_of_subset h.once every
    have := h.enough
    omega
  · have ⟨v, hv⟩ := Classical.not_forall.mp every
    have ⟨inVotes, good⟩ := Classical.not_imp.mp hv
    exact honest v (h.known v inVotes) good x (sx v inVotes)

/-- Both bounds are the best there are: with one more, two blocks are certified, or a wrong one is. -/
theorem bounds_are_sharp :
    (∃ all a b bad : List Nat, Certifies all a ∧ Certifies all b ∧ (∀ v, v ∈ both a b → v ∈ bad) ∧
      bad.length * 3 = all.length + 2) ∧
    ∃ all votes bad : List Nat, Certifies all votes ∧ (∀ v ∈ votes, v ∈ bad) ∧ bad.length * 3 = all.length * 2 + 1 :=
  ⟨⟨[0, 1, 2, 3], [0, 1, 2], [1, 2, 3], [1, 2], ⟨by decide, by decide, by decide⟩, ⟨by decide, by decide, by decide⟩,
      by simp [both], by decide⟩,
    ⟨[0, 1, 2, 3], [0, 1, 2], [0, 1, 2], ⟨by decide, by decide, by decide⟩, by simp, by decide⟩⟩

/-! Rounds. A validator prepares a block in a round, and says in which earlier round more than two thirds had prepared it,
if they had. Who sees more than two thirds of these signatures commits to the block, and more than two thirds of commits
finalize it. Nothing is said of time or of messages: what is delayed, repeated or lost only leaves signatures out. -/
section Rounds
variable {B : Type}

/-- What is signed: the round, the block, and the earlier round, if any. -/
abbrev Prepare (B : Type) := Nat × B × Option Nat

/-- More than two thirds signed this. `says v x`: there is a signature of `v` under `x`. -/
def Many {X : Type} (all : List V) (says : V → X → Prop) (x : X) : Prop :=
  ∃ votes, Certifies all votes ∧ ∀ v ∈ votes, says v x

/-- What binds a validator, and all that does. -/
structure Follows (all : List V) (prepared : V → Prepare B → Prop) (committed : V → Nat × B → Prop) (v : V) : Prop where
  once : ∀ r x y s t, prepared v (r, x, s) → prepared v (r, y, t) → x = y
  since : ∀ r x p, prepared v (r, x, some p) → p < r ∧ ∃ s, Many all prepared (p, x, s)
  seen : ∀ r x, committed v (r, x) → ∃ s, Many all prepared (r, x, s)
  /-- After a commit it prepares another block only if so many have prepared that one since. -/
  bound : ∀ r x q y s, committed v (r, x) → prepared v (q, y, s) → r < q → y = x ∨ ∃ p, s = some p ∧ r ≤ p

variable {all bad : List V} {prepared : V → Prepare B → Prop} {committed : V → Nat × B → Prop}

/-- Two groups of more than two thirds have somebody in common who follows the rules. -/
theorem honest_in_both {X Y : Type} {one : V → X → Prop} {two : V → Y → Prop} (few : bad.length * 3 ≤ all.length)
    {x : X} {y : Y} (hx : Many all one x) (hy : Many all two y) : ∃ v ∈ all, v ∉ bad ∧ one v x ∧ two v y := by
  obtain ⟨a, ha, sa⟩ := hx
  obtain ⟨b, hb, sb⟩ := hy
  have more := shared ha hb
  by_cases h : ∀ v ∈ both a b, v ∈ bad
  · have := length_le_of_subset (ha.once.filter _) h
    unfold both at more
    omega
  · have ⟨v, hv⟩ := Classical.not_forall.mp h
    have ⟨inBoth, good⟩ := Classical.not_imp.mp hv
    have ⟨ina, inb⟩ := List.mem_filter.mp inBoth
    exact ⟨v, ha.known v ina, good, sa v ina, sb v (by simpa using inb)⟩

/-- Once a block is finalized, nothing else is prepared by more than two thirds in that round or a later one. -/
theorem stays (few : bad.length * 3 ≤ all.length)
    (honest : ∀ v ∈ all, v ∉ bad → Follows all prepared committed v) {r : Nat} {x : B}
    (final : Many all committed (r, x)) : ∀ q y s, r ≤ q → Many all prepared (q, y, s) → y = x := by
  intro q
  induction q using Nat.strongRecOn with
  | ind q ih =>
    intro y s le hy
    have ⟨v, hv, good, cx, py⟩ := honest_in_both few final hy
    have rules := honest v hv good
    rcases Nat.lt_or_eq_of_le le with lt | rfl
    · rcases rules.bound r x q y s cx py lt with same | ⟨p, rfl, rp⟩
      · exact same
      · have ⟨pq, t, hp⟩ := rules.since q y p py
        exact ih p pq y t rp hp
    · have ⟨t, hx⟩ := rules.seen r x cx
      have ⟨w, hw, good, a, b⟩ := honest_in_both few hy hx
      exact (honest w hw good).once r y x s t a b

theorem ready (few : bad.length * 3 ≤ all.length) (honest : ∀ v ∈ all, v ∉ bad → Follows all prepared committed v)
    {r : Nat} {x : B} (h : Many all committed (r, x)) : ∃ s, Many all prepared (r, x, s) :=
  have ⟨v, hv, good, c, _⟩ := honest_in_both few h h
  (honest v hv good).seen r x c

/-- Safety: over all rounds of a height, one block is finalized. -/
theorem one_final (few : bad.length * 3 ≤ all.length)
    (honest : ∀ v ∈ all, v ∉ bad → Follows all prepared committed v) {r q : Nat} {x y : B}
    (hx : Many all committed (r, x)) (hy : Many all committed (q, y)) : x = y := by
  rcases Nat.le_total r q with le | le
  · have ⟨s, h⟩ := ready few honest hy
    exact (stays few honest hx q y s le h).symm
  · have ⟨s, h⟩ := ready few honest hx
    exact stays few honest hy r x s le h

omit [DecidableEq V] in
/-- Nobody is ever stuck. Take the last round in which so many prepared a block: whatever a validator has committed to, in
any later round it may prepare that block, and say so. -/
theorem way_on (honest : ∀ v ∈ all, v ∉ bad → Follows all prepared committed v) {p : Nat} {w : B}
    (none_later : ∀ q y s, Many all prepared (q, y, s) → q ≤ p) {v : V} (hv : v ∈ all) (good : v ∉ bad) :
    ∀ r x, committed v (r, x) → w = x ∨ ∃ p', some p = some p' ∧ r ≤ p' :=
  fun r x c => have ⟨s, h⟩ := (honest v hv good).seen r x c
    .inr ⟨p, rfl, none_later r x s h⟩

omit [DecidableEq V] in
/-- And if there is no such round, nobody has committed to anything. -/
theorem free (honest : ∀ v ∈ all, v ∉ bad → Follows all prepared committed v)
    (nothing : ∀ r x s, ¬Many all prepared (r, x, s)) {v : V} (hv : v ∈ all) (good : v ∉ bad) :
    ∀ r x, ¬committed v (r, x) :=
  fun r x c => have ⟨s, h⟩ := (honest v hv good).seen r x c
    nothing r x s h

/-- What two signatures of one validator show against it. -/
inductive Broke (prepared : V → Prepare B → Prop) (committed : V → Nat × B → Prop) (v : V) : Prop
  | twice {r x y s t} : prepared v (r, x, s) → prepared v (r, y, t) → x ≠ y → Broke prepared committed v
  | left {r x q y s} : committed v (r, x) → prepared v (q, y, s) → r < q → y ≠ x → (∀ p, s = some p → p < r) →
      Broke prepared committed v

omit [DecidableEq V] in
/-- Nothing like that can be shown against who follows the rules. -/
theorem never_accused {v : V} (h : Follows all prepared committed v) : ¬Broke prepared committed v
  | .twice a b ne => ne (h.once _ _ _ _ _ a b)
  | .left c p lt ne no => (h.bound _ _ _ _ _ c p lt).elim ne fun ⟨p, e, le⟩ => absurd (no p e) (by omega)

/-- If two blocks are finalized all the same, however many are dishonest, more than a third can be named, by signatures
that are in the certificates: each comes with that of the earlier round which it names. -/
theorem caught (chained : ∀ q y p, Many all prepared (q, y, some p) → p < q ∧ ∃ s, Many all prepared (p, y, s))
    {r q : Nat} {x y : B} {s t : Option Nat} (le : r ≤ q) (ne : y ≠ x) (final : Many all committed (r, x))
    (hx : Many all prepared (r, x, s)) (hy : Many all prepared (q, y, t)) :
    ∃ named : List V, named.Nodup ∧ (∀ v ∈ named, v ∈ all) ∧ all.length < named.length * 3 ∧
      ∀ v ∈ named, Broke prepared committed v := by
  have name {X Y : Type} {one : V → X → Prop} {two : V → Y → Prop} {a : X} {b : Y} (ha : Many all one a)
      (hb : Many all two b) (broke : ∀ v, one v a → two v b → Broke prepared committed v) :
      ∃ named : List V, named.Nodup ∧ (∀ v ∈ named, v ∈ all) ∧ all.length < named.length * 3 ∧
        ∀ v ∈ named, Broke prepared committed v := by
    obtain ⟨as, ca, sa⟩ := ha
    obtain ⟨bs, cb, sb⟩ := hb
    refine ⟨both as bs, ca.once.filter _, fun v h => ca.known v (List.mem_filter.mp h).1, shared ca cb, fun v h => ?_⟩
    have ⟨ina, inb⟩ := List.mem_filter.mp h
    exact broke v (sa v ina) (sb v (by simpa using inb))
  induction q using Nat.strongRecOn generalizing t with
  | ind q ih =>
    rcases Nat.lt_or_eq_of_le le with lt | rfl
    · by_cases early : ∀ p, t = some p → p < r
      · exact name final hy fun v c p => .left c p lt ne early
      · have ⟨p, h⟩ := Classical.not_forall.mp early
        have ⟨e, late⟩ := Classical.not_imp.mp h
        subst e
        have ⟨pq, u, hp⟩ := chained q y p hy
        exact ih p pq (by omega) hp
    · exact name hy hx fun v a b => .twice a b ne

end Rounds

/-- The claim of safety, for some rules in the place of `Follows`. -/
def Safe (rules : List Nat → (Nat → Prepare Bool → Prop) → (Nat → Nat × Bool → Prop) → Nat → Prop)
    (allowed : Nat → Nat → Prop) : Prop :=
  ∀ (all bad : List Nat) (prepared : Nat → Prepare Bool → Prop) (committed : Nat → Nat × Bool → Prop),
    allowed bad.length all.length → (∀ v ∈ all, v ∉ bad → rules all prepared committed v) →
      ∀ r q x y, Many all committed (r, x) → Many all committed (q, y) → x = y

theorem safe : Safe Follows fun bad all => bad * 3 ≤ all :=
  fun _ _ _ _ few honest _ _ _ _ => one_final few honest

/-- One dishonest validator more than a third is too many. -/
theorem third_is_sharp : ¬Safe Follows fun bad all => bad * 3 ≤ all + 2 := by
  intro h
  let side (v : Nat) (x : Bool) : Prop := if x then v ∈ [0, 1, 2] else v ∈ [1, 2, 3]
  let prepared (v : Nat) (m : Prepare Bool) : Prop := m.1 = 0 ∧ m.2.2 = none ∧ side v m.2.1
  let committed (v : Nat) (m : Nat × Bool) : Prop := m.1 = 0 ∧ side v m.2
  have many {X : Type} (says : Nat → X → Prop) (m : X) (x : Bool) (all : ∀ v, side v x → says v m) :
      Many [0, 1, 2, 3] says m := by
    cases x
    · exact ⟨[1, 2, 3], ⟨by decide, by decide, by decide⟩, fun v hv => all v (by simpa [side] using hv)⟩
    · exact ⟨[0, 1, 2], ⟨by decide, by decide, by decide⟩, fun v hv => all v (by simpa [side] using hv)⟩
  have final (x : Bool) : Many [0, 1, 2, 3] committed (0, x) := many _ _ x fun _ h => ⟨rfl, h⟩
  have := h [0, 1, 2, 3] [1, 2] prepared committed (by decide) (fun v hv good => {
    once := fun r x y s t a b => by
      have a := a.2.2; have b := b.2.2
      cases x <;> cases y <;> simp_all [side] <;> omega
    since := fun r x p a => by have := a.2.1; simp at this
    seen := fun r x c => ⟨none, by have e : r = 0 := c.1; subst e; exact many prepared (0, x, none) x fun _ h => ⟨rfl, rfl, h⟩⟩
    bound := fun r x q y s _ b lt => by have : q = 0 := b.1; omega }) 0 0 true false (final _) (final _)
  exact absurd this (by decide)

/-- Without the last rule two blocks can be finalized though everybody keeps the others. -/
theorem bound_is_needed : ¬Safe (fun all prepared committed v =>
    (∀ r x y s t, prepared v (r, x, s) → prepared v (r, y, t) → x = y) ∧
    (∀ r x p, prepared v (r, x, some p) → p < r ∧ ∃ s, Many all prepared (p, x, s)) ∧
      ∀ r x, committed v (r, x) → ∃ s, Many all prepared (r, x, s)) fun bad _ => bad = 0 := by
  intro h
  let prepared (_ : Nat) (m : Prepare Bool) : Prop := m = (0, true, none) ∨ m = (1, false, none)
  let committed (_ : Nat) (m : Nat × Bool) : Prop := m = (0, true) ∨ m = (1, false)
  have many {X : Type} (says : Nat → X → Prop) (m : X) (all : ∀ v, says v m) : Many [0, 1, 2, 3] says m :=
    ⟨[0, 1, 2, 3], ⟨by decide, by decide, by decide⟩, fun v _ => all v⟩
  have := h [0, 1, 2, 3] [] prepared committed rfl (fun v _ _ => ⟨
    fun r x y s t a b => by simp only [prepared, Prod.mk.injEq] at a b; rcases a with ⟨_, _, _⟩ | ⟨_, _, _⟩ <;>
      rcases b with ⟨_, _, _⟩ | ⟨_, _, _⟩ <;> simp_all,
    fun r x p a => by simp [prepared] at a,
    fun r x c => ⟨none, many _ _ fun _ => by
      simp only [committed, prepared, Prod.mk.injEq] at c ⊢; rcases c with c | c <;> simp [c]⟩⟩)
    0 1 true false (many _ _ fun _ => .inl rfl) (many _ _ fun _ => .inr rfl)
  exact absurd this (by decide)

end Chain
/-- info: 'Chain.shared' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.shared
/-- info: 'Chain.one_block' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.one_block
/-- info: 'Chain.right' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.right
/-- info: 'Chain.bounds_are_sharp' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in #print axioms Chain.bounds_are_sharp
/-- info: 'Chain.stays' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.stays
/-- info: 'Chain.one_final' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.one_final
/-- info: 'Chain.way_on' does not depend on any axioms -/
#guard_msgs in #print axioms Chain.way_on
/-- info: 'Chain.free' does not depend on any axioms -/
#guard_msgs in #print axioms Chain.free
/-- info: 'Chain.never_accused' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.never_accused
/-- info: 'Chain.caught' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.caught
/-- info: 'Chain.safe' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.safe
/-- info: 'Chain.third_is_sharp' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in #print axioms Chain.third_is_sharp
/-- info: 'Chain.bound_is_needed' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in #print axioms Chain.bound_is_needed
