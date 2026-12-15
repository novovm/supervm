//! Local pacing sidecar in the existing conditional signer batch. The independent
//! pin distinguishes a missing record from a legacy store. As with the signing
//! journal itself this cannot detect rollback of the entire database.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Schedule {
    pub(super) failures: u64,
    pub(super) active: bool,
    pub(super) attempted: bool,
}

impl Schedule {
    pub(super) fn stage(mut self, old: &Snapshot, target: &Snapshot) -> Result<Self> {
        if old.state.context() != target.state.context() {
            return Ok(Self::default());
        }
        if target.state.round() > old.state.round() {
            if self.active
                && self.attempted
                && old.state.decided().is_none()
                && target.state.decided().is_none()
            {
                self.failures = self
                    .failures
                    .checked_add(1)
                    .context("business failure counter exhausted")?;
            }
            self.attempted = false;
        }
        Ok(self)
    }
}

pub(super) struct ScheduleRecord {
    data: Vec<u8>,
    pin: Vec<u8>,
}

impl ScheduleRecord {
    // The existing verified signing snapshot seal commits to the complete
    // context, parent, validator, round, revision and exact replay state.
    // Bind to its seal without serializing the large quorum witness again.
    pub(super) fn encode(schedule: Schedule, snapshot: &Snapshot, saved: &[u8]) -> Result<Self> {
        let seal = saved.last_chunk::<32>().context("missing snapshot seal")?;
        let mut data = b"NVTIME01".to_vec();
        data.extend_from_slice(&snapshot.revision.to_be_bytes());
        data.extend_from_slice(&snapshot.state.round().to_be_bytes());
        data.extend_from_slice(&schedule.failures.to_be_bytes());
        data.push(u8::from(schedule.active));
        data.push(u8::from(schedule.attempted));
        let pin = Sha256::new()
            .chain_update(b"novovm/local-pacing/v1\0")
            .chain_update(seal)
            .chain_update(&data)
            .finalize()
            .to_vec();
        Ok(Self { data, pin })
    }

    pub(super) fn recover(
        snapshot: &Snapshot,
        saved: &[u8],
        data: Option<Vec<u8>>,
        pin: Option<Vec<u8>>,
    ) -> Result<(Schedule, Option<Self>)> {
        let (data, pin) = match (data, pin) {
            (None, None) => {
                // Migration is committed on the next existing signer write.
                eprintln!("legacy journal has no pacing record; adopting local schedule v1 on next durable transition");
                return Ok((Schedule::default(), None));
            }
            (Some(data), Some(pin)) => (data, pin),
            _ => anyhow::bail!("incomplete local pacing metadata"),
        };
        ensure!(
            data.len() == 34 && pin.len() == 32,
            "invalid local pacing record length"
        );
        let schedule = Schedule {
            failures: u64::from_be_bytes(data[24..32].try_into()?),
            active: data[32] == 1,
            attempted: data[33] == 1,
        };
        ensure!(
            (schedule.active || (!schedule.attempted && schedule.failures == 0))
                && schedule.failures <= snapshot.state.round()
                && schedule.failures <= snapshot.revision,
            "inconsistent local pacing state"
        );
        let expected = Self::encode(schedule, snapshot, saved)?;
        ensure!(
            data == expected.data && pin == expected.pin,
            "stale or corrupt local pacing metadata"
        );
        Ok((schedule, Some(expected)))
    }

    pub(super) fn append(
        &self,
        validator: Hash,
        previous: Option<&Self>,
        changes: &mut Vec<MetaChange>,
    ) {
        changes.push(MetaChange {
            key: MetaKey::LocalSchedule(validator),
            expected: previous.map(|prior| prior.data.clone()),
            value: self.data.clone(),
        });
        changes.push(MetaChange {
            key: MetaKey::LocalSchedulePin(validator),
            expected: previous.map(|prior| prior.pin.clone()),
            value: self.pin.clone(),
        });
    }
}
