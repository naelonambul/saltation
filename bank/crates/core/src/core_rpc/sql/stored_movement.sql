SELECT   request_hash
       , response_json
FROM     transaction_request
WHERE    1=1
AND      idem_scope   = :scope
AND      idem_key     = :idem_key_value
AND      request_type = 'PRODUCT_MOVEMENT'
