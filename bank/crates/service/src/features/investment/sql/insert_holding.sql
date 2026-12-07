INSERT INTO investment_holding (symbol_name
                              , quantity
                              , cost_basis
                              , avg_unit_price
                              , last_unit_price
                              , updated_at
                              , inv_account_id
                              , symbol_code
                               )
VALUES      (:1
           , :2
           , :3
           , :4
           , :5
           , :6
           , :7
           , :8
            )
