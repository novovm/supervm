use crate::{
    account::{CONTROL_DOMAIN, Commitment, Payment, Result, State, digest},
    nov_b2_relation::account_prototype,
};
use fips204::{
    ml_dsa_65,
    traits::{SerDes, Verifier},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    path::Path,
    time::{Duration, Instant},
};

pub struct Ledger(Connection);

pub struct Submission {
    pub effect: Commitment,
    pub verification: Duration,
    pub commit: Duration,
}

impl Ledger {
    /// An explicit operator-only initialization for offline funded test state.
    pub fn initialize(path: &Path, state: &State) -> Result<()> {
        use std::fs::OpenOptions;

        state.validate()?;
        OpenOptions::new().write(true).create_new(true).open(path)?;
        let mut ledger = Self::open(path)?;
        let tx = ledger
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE accounts (
                alias BLOB PRIMARY KEY, account BLOB UNIQUE NOT NULL, state BLOB NOT NULL
            ) STRICT;
            CREATE TABLE payments (effect BLOB PRIMARY KEY) STRICT;
            CREATE TABLE outputs (
                commitment BLOB PRIMARY KEY,
                effect BLOB NOT NULL REFERENCES payments(effect),
                envelope BLOB NOT NULL
            ) STRICT;",
        )?;
        tx.execute(
            "INSERT INTO accounts VALUES (?1, ?2, ?3)",
            params![&state.alias[..], &state.account[..], state.encode()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
        Ok(Self(conn))
    }

    pub fn state(&self, alias: &[u8; 20]) -> Result<State> {
        read_state(&self.0, alias)
    }

    pub fn submit(&mut self, payment: &Payment) -> Result<Submission> {
        let state = self.state(&payment.alias)?;
        let start = Instant::now();
        account_prototype::verify(&state, payment)?;
        let verification = start.elapsed();
        let start = Instant::now();
        let effect = payment.context();
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut current = read_state(&tx, &payment.alias)?;
        if current.parent() != state.parent() {
            return Err("competing payment or authority change won the state transition".into());
        }
        current.balance = payment.new;
        current.version += 1;
        current.nonce += 1;
        let updated = tx.execute(
            "UPDATE accounts SET state=?2 WHERE alias=?1",
            params![&payment.alias[..], current.encode()],
        )?;
        if updated != 1 {
            return Err("account state replacement failed".into());
        }
        tx.execute("INSERT INTO payments VALUES (?1)", params![&effect[..]])?;
        for output in &payment.outputs {
            tx.execute(
                "INSERT INTO outputs VALUES (?1, ?2, ?3)",
                params![&output.commitment[..], &effect[..], &output.envelope[..]],
            )?;
        }
        tx.commit()?;
        Ok(Submission {
            effect,
            verification,
            commit: start.elapsed(),
        })
    }

    pub fn output_count(&self) -> Result<u64> {
        Ok(self
            .0
            .query_row("SELECT count(*) FROM outputs", [], |row| row.get(0))?)
    }

    /// Signed and scoped to the exact current state. A revoked account needs an
    /// external recovery authority, which this prototype has no entry point for.
    pub fn update_key(
        &mut self,
        alias: &[u8; 20],
        next: Option<[u8; ml_dsa_65::PK_LEN]>,
        signature: &[u8; ml_dsa_65::SIG_LEN],
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut state = read_state(&tx, alias)?;
        if !state.active || next == Some(state.key) {
            return Err("inactive account or unchanged key".into());
        }
        let current = ml_dsa_65::PublicKey::try_from_bytes(state.key)?;
        if !current.verify(
            &control_message(&state, next.as_ref()),
            signature,
            CONTROL_DOMAIN,
        ) {
            return Err("invalid key control signature".into());
        }
        state.epoch = state
            .epoch
            .checked_add(1)
            .ok_or("authority epoch exhausted")?;
        match next {
            Some(key) => state.key = key,
            None => state.active = false,
        }
        state.validate()?;
        tx.execute(
            "UPDATE accounts SET state=?2 WHERE alias=?1",
            params![&state.alias[..], state.encode()],
        )?;
        tx.commit()?;
        Ok(())
    }
}

pub fn control_message(state: &State, next: Option<&[u8; ml_dsa_65::PK_LEN]>) -> Commitment {
    let tag = [u8::from(next.is_some())];
    digest(
        CONTROL_DOMAIN,
        &[
            &state.parent(),
            &tag,
            next.map_or(&[], |key| key.as_slice()),
        ],
    )
}

fn read_state(connection: &Connection, alias: &[u8; 20]) -> Result<State> {
    let result: Option<(Vec<u8>, Vec<u8>)> = connection
        .query_row(
            "SELECT account, state FROM accounts WHERE alias=?1",
            params![alias.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (account, bytes) = result.ok_or("unknown asset payer alias")?;
    let state = State::decode(&bytes)?;
    if &state.alias != alias || account.as_slice() != state.account {
        return Err("inconsistent asset payer alias".into());
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fips204::traits::{KeyGen, Signer};

    #[test]
    fn rotation_changes_authority_without_resetting_consumption_state() -> Result<()> {
        let (key, secret) = ml_dsa_65::KG::keygen_from_seed(&[1; 32]);
        let (other, _) = ml_dsa_65::KG::keygen_from_seed(&[2; 32]);
        let state = State {
            chain: 1,
            genesis: [1; 32],
            account: [2; 32],
            alias: *b"10529716052801237295",
            balance: [3; 64],
            version: 18,
            nonce: 19,
            epoch: 1,
            active: true,
            key: key.into_bytes(),
            change_owner: [4; 32],
            vault_owner: [5; 32],
            fee_policy: crate::nov_b2_relation::FeePolicy {
                rate_bps: 100,
                round_up: true,
                minimum: 1,
                maximum: 5,
            },
        };
        let name = format!(
            "nov-uca-key-test-{:x}.sqlite",
            u64::from_be_bytes(crate::account::random()?)
        );
        let path = std::env::temp_dir().join(name);
        Ledger::initialize(&path, &state)?;
        let result = (|| {
            let mut ledger = Ledger::open(&path)?;
            let next = other.into_bytes();
            let message = control_message(&state, Some(&next));
            let change = secret.try_sign_with_seed(&[3; 32], &message, CONTROL_DOMAIN)?;
            ledger.update_key(&state.alias, Some(next), &change)?;
            let updated = ledger.state(&state.alias)?;
            assert_eq!(updated.epoch, state.epoch + 1);
            assert_eq!(updated.version, state.version);
            assert_eq!(updated.nonce, state.nonce);
            assert_eq!(updated.balance, state.balance);
            assert_ne!(updated.parent(), state.parent());
            assert!(ledger.update_key(&state.alias, None, &change).is_err());
            Ok(())
        })();
        std::fs::remove_file(path)?;
        result
    }
}
