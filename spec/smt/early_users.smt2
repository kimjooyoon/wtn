; Plan 20 and 24. With the plan's own ratios (ads: 40 won per person a month;
; volume: 1,000 won per person, of which 5% is ours) and fixed costs of 900,000
; won, can fewer than 5,000 people cover half of the costs? No.
(set-info :status unsat)
(declare-const people Int)
(assert (and (>= people 0) (< people 5000)))
(assert (>= (* 2 (+ (* 40 people) (* 50 people))) 900000))
(check-sat)
