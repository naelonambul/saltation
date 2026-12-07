INSERT INTO investment_trade (trade_no
                            , inv_account_id
                            , customer_id
                            , side
                            , symbol_code
                            , symbol_name
                            , quantity
                            , unit_price
                            , gross_amount
                            , cash_balance_after
                            , idem_key
                            , traded_at
                             )
VALUES      (:1
           , :2
           , :3
           , :4
           , :5
           , :6
           , :7
           , :8
           , :9
           , :10
           , :11
           , :12
            )
