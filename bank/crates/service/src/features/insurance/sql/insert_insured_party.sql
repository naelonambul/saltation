INSERT INTO insurance_insured_party (policy_id
                                   , insured_seq
                                   , insured_name
                                   , relation_code
                                   , vehicle_no
                                    )
SELECT   policy_id
       , :1
       , :2
       , :3
       , :4
FROM     insurance_policy
WHERE    policy_no = :5
