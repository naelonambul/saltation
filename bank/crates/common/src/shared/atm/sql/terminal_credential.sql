SELECT   credential_hash
FROM     atm_terminal
WHERE    1=1
AND      terminal_id = :terminal
AND      status      = 'ACTIVE'
