//! Local preflight only. Never put directory records or controller keys on the public wire.
//! Route pins must come from authenticated economic policy, not the incoming payment.
use super::{
    verify_head_income, HeadIncome, InstalledNovRecipientState, MLDSA65_PUBLIC_KEY_BYTES,
    MLDSA65_SIGNATURE_BYTES,
};
use crate::SignedNovViewingKey;
use anyhow::{ensure, Result};
use novovm_exec::pq_signature::MldsaRuntime;
use novovm_node::native_pipeline::service::network::InstalledUcaAuthority;
use novovm_protocol::native_query::AccountId;

const ROUTE_CONTEXT: &[u8] = b"NOVOVM/asset/income-route/v1";

pub struct IncomeRoute<'a> {
    pub number: &'a str,
    pub view: &'a SignedNovViewingKey<'a>,
    pub routing_commitment: [u8; 32],
    pub modulus: &'a [u8; 384],
}

pub struct IncomeDirectory<'a> {
    pub directory: &'a InstalledUcaAuthority,
    pub resolver: &'a mut InstalledNovRecipientState,
    pub verifier: &'a MldsaRuntime,
    pub economic_pin: [u8; 32],
}

impl IncomeDirectory<'_> {
    fn binding(&mut self, route: &IncomeRoute<'_>, head: &HeadIncome) -> Result<Vec<u8>> {
        ensure!(
            self.economic_pin != [0; 32]
                && route.routing_commitment != [0; 32]
                && route.modulus[0] >= 128
                && route.modulus[383] & 1 == 1,
            "invalid income policy"
        );
        let record = self.directory.resolve_receiving_number(route.number)?;
        ensure!(
            record.number == route.number
                && record.certified_height == head.height
                && record.state_root == head.state_root
                && record.account == route.view.claim.account
                && record.public_key.as_slice() == route.view.controller_public_key,
            "stale or mismatched UCA route"
        );
        let (at, epoch, digest) =
            self.resolver
                .current_view_at(self.economic_pin, head.state_root, route.view.claim)?;
        ensure!(
            at.height == head.height
                && at.block_hash == head.block_hash
                && at.state_root == head.state_root
                && at.account == record.account,
            "inconsistent income and controller heads"
        );
        crate::verify_receiving_viewing_key(
            self.verifier,
            &crate::ExpectedNovRecipientAuthority {
                chain_id: at.chain_id,
                genesis: &at.genesis,
                account: &record.account,
                active: at.active,
                authorization_epoch: at.authorization_epoch,
                management_key_ref: at.management_key_ref,
            },
            route.view,
        )?;
        let AccountId::Bytes32(account) = record.account else {
            anyhow::bail!("invalid UCA asset account")
        };
        // A reusable controller grant survives unrelated blocks, but not key rotation.
        Ok([
            self.economic_pin.as_slice(),
            &at.chain_id.to_le_bytes(),
            &at.genesis,
            &account,
            &at.authorization_epoch.to_le_bytes(),
            &epoch.to_le_bytes(),
            &digest,
            &route.routing_commitment,
            route.modulus,
        ]
        .concat())
    }

    /// Separate, purpose-limited route registration. Never authorizes spending.
    pub fn certify_route(
        &mut self,
        route: &IncomeRoute<'_>,
        head: &HeadIncome,
        authorize: impl FnOnce(
            &[u8; MLDSA65_PUBLIC_KEY_BYTES],
            &'static [u8],
            &[u8],
        ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]>,
    ) -> Result<[u8; MLDSA65_SIGNATURE_BYTES]> {
        let message = self.binding(route, head)?;
        let key = route.view.controller_public_key.try_into()?;
        let signature = authorize(key, ROUTE_CONTEXT, &message)?;
        self.verifier
            .verify(key, &message, ROUTE_CONTEXT, &signature)?;
        ensure!(
            self.binding(route, head)? == message,
            "route changed during approval"
        );
        Ok(signature)
    }

    /// The compact proof uses this authenticated root and transcript anchor.
    /// A missing projection must never fall back to a wallet-built directory.
    pub fn current_payment_projection(
        &mut self,
        payer: (&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]),
        recipient: (&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]),
        income_proof: &[u8],
    ) -> Result<(HeadIncome, [u8; 32], [u8; 32])> {
        let head = self.verify_payment_routes(payer, recipient, income_proof)?;
        let (root, anchor) = self.directory.head_payment_projection(
            self.economic_pin,
            (head.height, head.block_hash, head.state_root),
        )?;
        Ok((head, root, anchor))
    }

    /// Preflight before local review and again after the protected response.
    /// The caller must obtain fee from authenticated chain policy, never the
    /// proposed frame. This checks pins only and grants no signing authority.
    pub fn review_linked_frame(
        &mut self,
        routes: [(&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]); 3],
        income_proof: &[u8],
        expected_anchor: [u8; 32],
        fee: &novovm_protocol::private_nov::PrivateNovFeePolicyV1,
        reviewed_frame: &[u8],
    ) -> Result<()> {
        self.checked_local_frame(routes, income_proof, expected_anchor, fee, reviewed_frame)?;
        Ok(())
    }

    // Never return a compact qualification frame to the app for broadcast.
    fn checked_local_frame(
        &mut self,
        routes: [(&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]); 3],
        income_proof: &[u8],
        expected_anchor: [u8; 32],
        fee: &novovm_protocol::private_nov::PrivateNovFeePolicyV1,
        reviewed_frame: &[u8],
    ) -> Result<Vec<u8>> {
        use super::linked_transport::Pins;
        let [payer, recipient, treasury] = routes;
        let policy = fee
            .linked_policy(&payer.0.view.claim.account, &treasury.0.view.claim.account)
            .map_err(|_| anyhow::anyhow!("invalid fee policy or treasury authority"))?;
        let (head, _) = self.payment_membership(payer, recipient, income_proof)?;
        let (root, anchor) = self.directory.head_payment_projection(
            self.economic_pin,
            (head.height, head.block_hash, head.state_root),
        )?;
        ensure!(
            payer.0.modulus != recipient.0.modulus
                && payer.0.modulus != treasury.0.modulus
                && recipient.0.modulus != treasury.0.modulus,
            "overlapping linked payment routes"
        );
        ensure!(anchor == expected_anchor, "expired payment review");
        let message = self.binding(treasury.0, &head)?;
        self.verifier.verify(
            treasury.0.view.controller_public_key,
            &message,
            ROUTE_CONTEXT,
            treasury.1,
        )?;
        let pins = Pins {
            domain: &self.economic_pin,
            root: &root,
            recipient: recipient.0.modulus,
            treasury: treasury.0.modulus,
            payer: payer.0.modulus,
            income: head.ciphertext(),
            policy: &policy,
        };
        let packed = pins.pack(reviewed_frame)?;
        ensure!(
            self.directory.head_payment_projection(
                self.economic_pin,
                (head.height, head.block_hash, head.state_root),
            )? == (root, anchor),
            "head changed during payment review"
        );
        Ok(packed)
    }

    /// Local response check only. No signing oracle or network dispatch.
    /// The protected owner must have independently approved the exact frame.
    /// The caller still has to verify the Halo2 and Paillier relations.
    pub fn check_linked_response(
        &mut self,
        routes: [(&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]); 3],
        income_proof: &[u8],
        expected_anchor: [u8; 32],
        fee: &novovm_protocol::private_nov::PrivateNovFeePolicyV1,
        reviewed_frame: &[u8],
        response: &[u8],
    ) -> Result<()> {
        use super::linked_transport::PACKED;
        ensure!(
            response.len() == PACKED + MLDSA65_SIGNATURE_BYTES,
            "bad linked response size"
        );
        let payer = routes[0];
        let (wire, sig) = response.split_at(PACKED);
        ensure!(
            reviewed_frame.len() == super::linked_transport::FRAME,
            "wrong frame size"
        );
        let transcript = zeroize::Zeroizing::new(
            [b"NOV/linked/qualification/4\0".as_slice(), reviewed_frame].concat(),
        );
        self.verifier.verify(
            payer.0.view.controller_public_key,
            &transcript,
            b"NOVOVM/asset/NOV-private-spend/v1",
            sig,
        )?;
        let packed =
            self.checked_local_frame(routes, income_proof, expected_anchor, fee, reviewed_frame)?;
        ensure!(wire == packed, "changed protected payment");
        Ok(())
    }

    /// Return only local prover material. The position comes from the
    /// installed follower, never from a caller-supplied root or tree index.
    pub fn payment_membership(
        &mut self,
        payer: (&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]),
        recipient: (&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]),
        income_proof: &[u8],
    ) -> Result<(
        HeadIncome,
        novovm_node::native_pipeline::business::uca_spend_state::ControllerMembership,
    )> {
        let head = self.verify_payment_routes(payer, recipient, income_proof)?;
        let claim = payer.0.view.claim;
        let AccountId::Bytes32(id) = &claim.account else {
            anyhow::bail!("invalid controller width")
        };
        let member = self.resolver.current_controller_membership(
            id,
            (head.height, head.block_hash, head.state_root),
            claim.authorization_epoch,
            crate::spend_key_ref_v1(payer.0.view.controller_public_key)?,
        )?;
        Ok((head, member))
    }

    /// One certified snapshot, without a wallet-generated roster or an account-count limit.
    pub fn verify_payment_routes(
        &mut self,
        payer: (&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]),
        recipient: (&IncomeRoute<'_>, &[u8; MLDSA65_SIGNATURE_BYTES]),
        income_proof: &[u8],
    ) -> Result<HeadIncome> {
        let read = |directory: &InstalledUcaAuthority, pin| {
            verify_head_income(
                directory,
                pin,
                payer.0.routing_commitment,
                payer.0.modulus,
                income_proof,
            )
        };
        let head = read(self.directory, self.economic_pin)?;
        ensure!(
            payer.0.view.claim.chain_id == recipient.0.view.claim.chain_id
                && payer.0.view.claim.genesis == recipient.0.view.claim.genesis,
            "cross-domain payment"
        );
        for (route, signature) in [payer, recipient] {
            let message = self.binding(route, &head)?;
            self.verifier.verify(
                route.view.controller_public_key,
                &message,
                ROUTE_CONTEXT,
                signature,
            )?;
        }
        let latest = read(self.directory, self.economic_pin)?;
        ensure!(
            latest.position() == head.position(),
            "head changed during preflight"
        );
        Ok(latest)
    }
}

#[cfg(test)]
mod tests;
