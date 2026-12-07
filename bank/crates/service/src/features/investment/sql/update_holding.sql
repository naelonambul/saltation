UPDATE   investment_holding
SET      symbol_name     =:1
       , quantity        =:2
       , cost_basis      =:3
       , avg_unit_price  =:4
       , last_unit_price =:5
       , updated_at      =:6
WHERE    1=1
AND      inv_account_id  =:7
AND      symbol_code     =:8
