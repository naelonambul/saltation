SELECT 1 FROM transaction_request WHERE request_id = :request_id
AND request_type <> 'PRODUCT_MOVEMENT'
