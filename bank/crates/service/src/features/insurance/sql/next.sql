INSERT INTO insurance_premium_bill(policy_id
                                 , billing_seq
                                 , due_date
                                 , amount
                                 , status
                                  )
SELECT   policy_id
       , billing_seq+1
       , ADD_MONTHS(due_date, 1)
       , amount
       , 'DUE'
FROM     insurance_premium_bill
WHERE    1=1
AND      policy_id   =:1
AND      billing_seq =:2
