-- internal.insert_atm_terminal: seed a terminal with exact decimal coordinates.
-- Access path: ATM_TERMINAL primary key.
MERGE INTO atm_terminal t
USING (SELECT :terminal_id terminal_id, :region region, :location location,
              TO_NUMBER(:latitude, '999.999999', 'NLS_NUMERIC_CHARACTERS=''.,''') latitude,
              TO_NUMBER(:longitude, '999.999999', 'NLS_NUMERIC_CHARACTERS=''.,''') longitude,
              :credential_hash credential_hash FROM dual) src
ON (t.terminal_id = src.terminal_id)
WHEN MATCHED THEN UPDATE SET t.credential_hash = src.credential_hash,
    t.status = 'ACTIVE', t.revoked_at = NULL
    WHERE t.credential_hash IS NULL
       OR t.credential_hash <> src.credential_hash
       OR t.status = 'ACTIVE'
WHEN NOT MATCHED THEN INSERT (terminal_id, region, location, latitude, longitude, credential_hash)
    VALUES (src.terminal_id, src.region, src.location, src.latitude, src.longitude, src.credential_hash)
