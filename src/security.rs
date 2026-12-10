use crate::{Database, PosError, Result};
use sha2::{Digest, Sha256};

fn hash_pin(pin: &str, salt: &str) -> String {
    const ROUNDS: u32 = 100_000;
    let mut digest = Sha256::digest(format!("{salt}:{pin}").as_bytes());
    for round in 0..ROUNDS {
        let mut hasher = Sha256::new();
        hasher.update(digest);
        hasher.update(salt.as_bytes());
        hasher.update(round.to_le_bytes());
        digest = hasher.finalize();
    }
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn pin_is_configured(db: &Database) -> Result<bool> {
    let configured: i64 = db.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM app_settings WHERE key='sensitive_pin_hash')",
        [],
        |row| row.get(0),
    )?;
    Ok(configured != 0)
}

pub fn set_pin(db: &Database, pin: &str) -> Result<()> {
    if !(4..=12).contains(&pin.len()) || !pin.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PosError::InvalidInput(
            "PIN harus terdiri dari 4 sampai 12 digit angka".into(),
        ));
    }
    let timestamp = chrono::Local::now()
        .timestamp_nanos_opt()
        .ok_or_else(|| PosError::InvalidInput("Waktu sistem di luar rentang".into()))?;
    let salt = format!("{timestamp}-{}", std::process::id());
    let digest = hash_pin(pin, &salt);
    let tx = db.conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO app_settings(key, value) VALUES('sensitive_pin_salt', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [&salt],
    )?;
    tx.execute(
        "INSERT INTO app_settings(key, value) VALUES('sensitive_pin_hash', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [&digest],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn verify_pin(db: &Database, pin: &str) -> Result<bool> {
    let stored: Option<String> = db
        .conn
        .query_row(
            "SELECT value FROM app_settings WHERE key='sensitive_pin_hash'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(stored) = stored else {
        return Ok(true);
    };
    let salt: String = db.conn.query_row(
        "SELECT value FROM app_settings WHERE key='sensitive_pin_salt'",
        [],
        |row| row.get(0),
    )?;
    Ok(hash_pin(pin, &salt) == stored)
}

use rusqlite::OptionalExtension;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_pin_verifies_and_invalid_pin_is_rejected() {
        let db = Database::in_memory().expect("database should initialize");
        assert!(verify_pin(&db, "").expect("unset PIN should permit action"));
        set_pin(&db, "4826").expect("PIN should be stored");
        assert!(verify_pin(&db, "4826").expect("PIN check"));
        assert!(!verify_pin(&db, "1111").expect("PIN check"));
        assert!(set_pin(&db, "12").is_err());
    }
}
