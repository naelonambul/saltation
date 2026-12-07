SELECT   JSON_OBJECT('claim_no' VALUE claim_no, 'claim_type' VALUE claim_type, 'incident_date' VALUE TO_CHAR(incident_date, 'YYYY-MM-DD'), 'claim_amount' VALUE claim_amount, 'approved_amount' VALUE approved_amount, 'status' VALUE status, 'rejection_reason' VALUE rejection_reason, 'claim_decided_at' VALUE claim_decided_at, 'bank_settled_at' VALUE bank_settled_at, 'transfer_id' VALUE transfer_id)
FROM     insurance_claim
WHERE    policy_id=(SELECT   policy_id
                    FROM     insurance_policy
                    WHERE    1=1
                    AND      customer_id =:1
                    AND      policy_no   =:2
                   )
ORDER BY claim_id
