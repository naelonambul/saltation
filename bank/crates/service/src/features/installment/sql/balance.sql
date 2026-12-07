UPDATE   installment_contract
SET      remaining_principal =remaining_principal-:1
       , status              =CASE WHEN remaining_principal=:2 THEN 'CLOSED' ELSE status END
       , closed_at           =CASE WHEN remaining_principal=:3 THEN :4 ELSE closed_at END
WHERE    contract_id         =:5
