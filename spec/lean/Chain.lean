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

end Chain
/-- info: 'Chain.shared' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.shared
/-- info: 'Chain.one_block' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.one_block
/-- info: 'Chain.right' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms Chain.right
/-- info: 'Chain.bounds_are_sharp' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in #print axioms Chain.bounds_are_sharp
