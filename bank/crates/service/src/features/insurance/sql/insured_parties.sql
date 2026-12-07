SELECT   JSON_OBJECT('insured_seq' VALUE insured_seq, 'insured_name' VALUE insured_name, 'relation_code' VALUE relation_code, 'vehicle_no' VALUE vehicle_no)
FROM     insurance_insured_party
WHERE    policy_id = (SELECT   policy_id
                      FROM     insurance_policy
                      WHERE    1=1
                      AND      customer_id = :1
                      AND      policy_no   = :2
                     )
ORDER BY insured_seq
