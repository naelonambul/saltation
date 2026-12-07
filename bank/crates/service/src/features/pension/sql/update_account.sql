UPDATE   pension_account
SET      total_contributed =total_contributed+:1
       , total_withdrawn   =total_withdrawn+:2
       , total_received    =total_received+:3
       , balance           =balance+:4
       , status            =CASE WHEN :5 IN ('WITHDRAWAL', 'PAYOUT') AND balance=:6 THEN 'CLOSED' WHEN :5='PAYOUT' AND balance>:6 THEN 'PAYOUT' ELSE status END
WHERE    pension_no        =:7
