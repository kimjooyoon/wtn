; Plan 10.6. Does a 5% fee stop someone from buying from themselves to turn free
; tokens into tokens that can be exchanged? No: they keep 95%.
(set-info :status sat)
(declare-const grant Real)
(declare-const withdrawn Real)
(assert (> grant 0))
(assert (= withdrawn (* 0.95 grant)))
(assert (> withdrawn 0))
(check-sat)
