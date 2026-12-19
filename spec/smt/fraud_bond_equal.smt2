; Plan 12.3. A false claim earns `reward` if it is missed and loses `bond` if it
; is caught. One in five is caught, and the bond equals the reward.
; Can lying pay? Yes.
(set-info :status sat)
(declare-const reward Real)
(declare-const bond Real)
(assert (> reward 0))
(assert (= bond reward))
(assert (> (- (* 0.8 reward) (* 0.2 bond)) 0))
(check-sat)
