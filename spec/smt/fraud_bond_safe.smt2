; Plan 12.3. The same with a bond of at least (1 - p) / p times the reward,
; for every rate p at which false claims are caught. Can lying pay? No.
; At p = 1/5 this is a bond of four times the reward.
(set-info :status unsat)
(declare-const p Real)
(declare-const reward Real)
(declare-const bond Real)
(assert (and (> p 0) (<= p 1) (> reward 0)))
(assert (>= (* p bond) (* (- 1 p) reward)))
(assert (> (- (* (- 1 p) reward) (* p bond)) 0))
(check-sat)
