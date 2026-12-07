INSERT INTO insurance_claim (claim_no
                           , policy_id
                           , customer_id
                           , claim_type
                           , incident_date
                           , claim_amount
                           , approved_amount
                           , status
                           , rejection_reason
                           , idem_key
                           , transfer_id
                           , claim_decided_at
                           , bank_settled_at
                            )
VALUES      (:1
           , :2
           , :3
           , :4
           , TO_DATE(:5, 'YYYY-MM-DD')
           , :6
           , :7
           , :8
           , :9
           , :10
           , :11
           , :12
           , :13
            )
