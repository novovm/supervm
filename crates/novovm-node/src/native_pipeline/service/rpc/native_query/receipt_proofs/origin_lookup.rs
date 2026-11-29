//! Locate the first appearance of an immutable original identity using a frozen
//! finalized prefix. The original NUIR1 receipt is always checked at the locator.
use super::super::identity::{AuthorityAccessV1, AuthorityReadV1};
use super::{
    original_registration_material, Answer, ArchiveRead, Instant, ParentPoint, QueryError,
    ResidentNode,
};
use crate::native_pipeline::business::uca_identity::IdentityAccessV1;
use anyhow::{ensure, Context, Result};
use novovm_protocol::native_query::{
    IdentityStateV1, UcaIdentityIdV1, UcaOriginMaterialV1 as Material,
};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Locators {
    running: Option<Job>,
    completed: Option<(UcaIdentityIdV1, ParentPoint, Instant, Answer)>,
}

impl Locators {
    pub(super) fn running(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn answer(
        &mut self,
        node: &ResidentNode,
        id: &UcaIdentityIdV1,
        now: Instant,
    ) -> Answer {
        let Some(head) = node.controller.head() else {
            return Answer::Error(QueryError::Unavailable);
        };
        if let Some((subject, point, expires, result)) = &self.completed {
            if id == subject
                && now < *expires
                && (*point == head
                    || matches!(
                        result,
                        Answer::UcaOriginMaterial(Material::Registration { .. })
                    ))
            {
                return result.clone();
            }
        }
        if self.running.is_none() {
            if head.height == 0 {
                return Answer::UcaOriginMaterial(Material::Missing);
            }
            match Job::new(node, id, head) {
                Ok(job) => self.running = Some(job),
                Err(_) => return Answer::Error(QueryError::Unavailable),
            }
        }
        Answer::UcaOriginMaterial(Material::Pending)
    }

    pub(super) fn poll(&mut self, node: &ResidentNode, now: Instant) {
        let Some(job) = &mut self.running else { return };
        let result = match job.poll(node) {
            Ok(None) => return,
            Ok(Some(material)) => Answer::UcaOriginMaterial(material),
            Err(_) => Answer::Error(QueryError::Unavailable),
        };
        self.completed = Some((
            job.id.clone(),
            job.head,
            now + Duration::from_secs(30),
            result,
        ));
        self.running = None;
    }
}

// The identity page is created once. Suspension, revocation and device changes
// retain that page. lo is absent and hi is present within this frozen prefix.
struct Range {
    lo: u64,
    hi: u64,
}
impl Range {
    fn next(&self) -> u64 {
        let span = self.hi - self.lo;
        if span == 1 {
            self.hi
        } else {
            self.lo + span / 2
        }
    }
    fn narrow(&mut self, height: u64, present: bool) -> Result<()> {
        ensure!(
            self.lo < height && height < self.hi,
            "invalid UCA origin search progress"
        );
        if present {
            self.hi = height;
        } else {
            self.lo = height;
        }
        Ok(())
    }
}

enum Phase {
    Current(AuthorityReadV1),
    Archive { height: u64, read: Box<ArchiveRead> },
    Presence { height: u64, read: AuthorityReadV1 },
}
struct Job {
    id: UcaIdentityIdV1,
    head: ParentPoint,
    key: Option<[u8; 32]>,
    range: Range,
    phase: Phase,
}

impl Job {
    fn identity(
        node: &ResidentNode,
        id: &UcaIdentityIdV1,
        point: ParentPoint,
    ) -> Result<AuthorityReadV1> {
        let domain = node.controller.context();
        let access = IdentityAccessV1::new(
            domain.chain_id,
            &domain.genesis_config_commitment,
            id.as_str(),
        )?;
        AuthorityReadV1::new(
            AuthorityAccessV1::Identity(access),
            point.state_root,
            point.height,
            node.pipeline.capture_budget(),
        )
    }
    fn new(node: &ResidentNode, id: &UcaIdentityIdV1, head: ParentPoint) -> Result<Self> {
        let phase = Phase::Current(Self::identity(node, id, head)?);
        Ok(Self {
            id: id.clone(),
            head,
            key: None,
            range: Range {
                lo: 0,
                hi: head.height,
            },
            phase,
        })
    }
    fn archive(&mut self, node: &ResidentNode, height: u64) -> Result<()> {
        let read = ArchiveRead::new(
            height,
            self.head,
            node.controller.context(),
            node.validators.clone(),
        )?;
        self.phase = Phase::Archive {
            height,
            read: Box::new(read),
        };
        Ok(())
    }
    fn observation(
        read: &mut AuthorityReadV1,
        node: &ResidentNode,
    ) -> Result<Option<IdentityStateV1>> {
        match read.poll(&node.pipeline)? {
            None => Ok(None),
            Some(Answer::UcaIdentity(value)) => Ok(Some(value)),
            _ => anyhow::bail!("unexpected historical identity read"),
        }
    }
    fn poll(&mut self, node: &ResidentNode) -> Result<Option<Material>> {
        match &mut self.phase {
            Phase::Current(read) => {
                match Self::observation(read, node)? {
                    None => return Ok(None),
                    Some(IdentityStateV1::Present(view)) => {
                        self.key = Some(view.primary_key_ref);
                        // Historical residents proposed genesis time plus height.
                        // A different valid proposer clock only costs this one probe.
                        let hint = view
                            .created_at_ms
                            .checked_sub(node.template.timestamp_unix_ms)
                            .filter(|h| *h != 0 && *h <= self.head.height);
                        self.archive(node, hint.unwrap_or_else(|| self.range.next()))?;
                    }
                    Some(IdentityStateV1::Missing { .. }) => return Ok(Some(Material::Missing)),
                    Some(IdentityStateV1::Pending) => anyhow::bail!("incomplete current identity"),
                }
            }
            Phase::Archive { height, read } => {
                let Some(block) = read.poll(&node.pipeline)? else {
                    return Ok(None);
                };
                let block = block.context("historical finalized candidate unavailable")?;
                let material = original_registration_material(&block)?;
                if matches!(&material, Material::Registration {intent,..}
                    if intent.identity == self.id && Some(intent.primary_key_ref) == self.key)
                {
                    return Ok(Some(material));
                }
                if self.range.hi - self.range.lo == 1 {
                    return Ok(Some(Material::Missing));
                }
                if *height == self.range.hi {
                    self.archive(node, self.range.next())?;
                } else {
                    self.phase = Phase::Presence {
                        height: *height,
                        read: Self::identity(node, &self.id, block.point())?,
                    };
                }
            }
            Phase::Presence { height, read } => {
                let present = match Self::observation(read, node)? {
                    None => return Ok(None),
                    Some(IdentityStateV1::Present(_)) => true,
                    Some(IdentityStateV1::Missing { .. }) => false,
                    Some(IdentityStateV1::Pending) => anyhow::bail!("incomplete archived identity"),
                };
                self.range.narrow(*height, present)?;
                self.archive(node, self.range.next())?;
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_registration_search_shrinks_without_scanning_or_overflow() -> Result<()> {
        for end in [1, 2, 3, 100, 1_000_000, u64::MAX] {
            for birth in [1, 1 + (end - 1) / 2, end] {
                let mut search = Range { lo: 0, hi: end };
                let mut probes = 0;
                loop {
                    let selected = search.next();
                    probes += 1;
                    if selected == birth {
                        break;
                    }
                    search.narrow(selected, selected >= birth)?;
                }
                assert!(probes <= 65);
            }
        }
        Ok(())
    }
}
