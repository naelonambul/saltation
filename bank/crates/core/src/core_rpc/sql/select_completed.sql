SELECT   1
FROM     transaction_request
WHERE    1=1
AND      request_id   = :request_id
AND      request_type <> 'PRODUCT_MOVEMENT'
