//! H0 pins the authorized first binding without storing a second monetary ledger.
//! H1 consumes the unbound state once. It never writes a note or a controller.
use super::*;
use crate::native_pipeline::service::config::uca_genesis::GenesisFounderAuthorityV1;
use novovm_protocol::native_economics::FOUNDER_UCA_ORIGIN;

pub(crate) const PIN: &[u8] = b"novovm/private-economy/v1/founder-approval";

pub(crate) fn marker(domain: NodeHash, tag: u8, value: NodeHash) -> Vec<u8> {
    let digest = Sha256::new()
        .chain_update(REQUEST)
        .chain_update(domain)
        .chain_update([tag])
        .chain_update(value)
        .finalize();
    [REQUEST, digest.as_slice()].concat()
}

pub(crate) fn approval(
    domain: &Domain,
    founder: &GenesisFounderAuthorityV1,
    device: &[u8],
) -> Result<NodeHash> {
    let account = AccountId::Bytes32(founder.asset_account.as_slice().try_into()?);
    ensure!(
        !device.is_empty() && private_nov_owner_reference(&account) == domain.founder_binding,
        "invalid founder approval"
    );
    Ok(Sha256::new()
        .chain_update(PIN)
        .chain_update(domain.economic_domain()?)
        .chain_update(Sha256::digest(postcard::to_allocvec(founder)?))
        .chain_update(Sha256::digest(device))
        .finalize()
        .into())
}

pub(crate) fn keys(domain: &Domain, request: NodeHash) -> Result<[Vec<u8>; 4]> {
    let id = domain.economic_domain()?;
    ensure!(request != [0; 32], "empty founder request");
    Ok([
        PIN.to_vec(),
        [SUPPLY, &id[..]].concat(),
        marker(id, 0, request),
        marker(id, 1, domain.founder_binding),
    ])
}

pub(crate) fn bind(
    domain: &Domain,
    request: NodeHash,
    origin: novovm_protocol::uca_number::UcaOriginV1,
    expected: NodeHash,
    mut read: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<Vec<StateChange>> {
    ensure!(origin == FOUNDER_UCA_ORIGIN, "wrong founder position");
    let [pin, key, request, owner] = keys(domain, request)?;
    ensure!(
        expected != [0; 32] && read(&pin)?.as_deref() == Some(expected.as_slice()),
        "founder identity, device or receiving credential differs from H0"
    );
    let mut supply = Supply::decode(&read(&key)?.context("missing private H0 supply")?)?;
    ensure!(
        !supply.founder_bound
            && supply.issued == INITIAL_SUPPLY_ATOMS
            && supply.fees == 0
            && supply.count == 0
            && read(&request)?.is_none()
            && read(&owner)?.is_none(),
        "not an unbound private H0"
    );
    let amounts = founder_genesis_enrollment_amounts(origin.height, supply.count)?;
    ensure!(
        amounts.total_issuance_atoms == 0
            && amounts.treasury_atoms == 0
            && amounts.next_nonfounder_count == 0,
        "founder may not change issuance"
    );
    supply.founder_bound = true;
    Ok(vec![
        StateChange::Put {
            key,
            value: supply.encode(),
        },
        StateChange::Put {
            key: request,
            value: vec![1],
        },
        StateChange::Put {
            key: owner,
            value: vec![1],
        },
    ])
}
