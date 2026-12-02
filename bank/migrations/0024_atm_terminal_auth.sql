DECLARE
    n NUMBER;
BEGIN
    SELECT COUNT(*) INTO n FROM user_tab_columns
    WHERE table_name = 'ATM_TERMINAL' AND column_name = 'CREDENTIAL_HASH';
    IF n = 0 THEN
        EXECUTE IMMEDIATE 'ALTER TABLE atm_terminal ADD credential_hash VARCHAR2(64)';
    END IF;
END;
/
DECLARE
    n NUMBER;
BEGIN
    SELECT COUNT(*) INTO n FROM user_tab_columns
    WHERE table_name = 'ATM_TERMINAL' AND column_name = 'STATUS';
    IF n = 0 THEN
        EXECUTE IMMEDIATE 'ALTER TABLE atm_terminal ADD status VARCHAR2(10) DEFAULT ''ACTIVE'' NOT NULL';
    END IF;
END;
/
DECLARE
    n NUMBER;
BEGIN
    SELECT COUNT(*) INTO n FROM user_tab_columns
    WHERE table_name = 'ATM_TERMINAL' AND column_name = 'REVOKED_AT';
    IF n = 0 THEN
        EXECUTE IMMEDIATE 'ALTER TABLE atm_terminal ADD revoked_at TIMESTAMP(6) WITH TIME ZONE';
    END IF;
END;
/
DECLARE
    n NUMBER;
BEGIN
    SELECT COUNT(*) INTO n FROM user_constraints
    WHERE table_name = 'ATM_TERMINAL' AND constraint_name = 'CK_ATM_TERMINAL_STATUS';
    IF n = 0 THEN
        EXECUTE IMMEDIATE 'ALTER TABLE atm_terminal ADD CONSTRAINT ck_atm_terminal_status CHECK (status IN (''ACTIVE'', ''REVOKED''))';
    END IF;
END;
/
DECLARE
    n NUMBER;
BEGIN
    SELECT COUNT(*) INTO n FROM user_constraints
    WHERE table_name = 'ATM_TERMINAL' AND constraint_name = 'UQ_ATM_TERMINAL_CREDENTIAL';
    IF n = 0 THEN
        EXECUTE IMMEDIATE 'ALTER TABLE atm_terminal ADD CONSTRAINT uq_atm_terminal_credential UNIQUE (credential_hash)';
    END IF;
END;
/
