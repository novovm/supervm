//! One foreground Acode pairing on the installed NOVONET transport.
//! The phone signs and submits. The desktop never writes a grant or registration.
use super::super::super::acode_pairing::{
    exchange_acode_pairing_v1, verify_acode_pairing_signatures_v1, AcodePairingReplyV1 as Reply,
    AcodePairingRequestV1 as Request, AcodePairingRouteV1,
};
use super::*;
use rand::{rngs::OsRng, RngCore};
use std::io::{BufRead, IsTerminal, Read};
use zeroize::{Zeroize, Zeroizing};

#[derive(serde::Deserialize)]
#[serde(tag = "method", rename_all = "lowercase", deny_unknown_fields)]
enum Start<'a> {
    Qr {},
    Short {
        #[serde(borrow)]
        code: &'a str,
    },
}

struct ShortClaim {
    slot: u16,
    code: Zeroizing<u32>,
}

fn parse_start(mut input: impl BufRead) -> Result<Option<ShortClaim>> {
    // Do not propagate parser diagnostics: malformed stdin may contain a code.
    let mut line = Zeroizing::new(Vec::new());
    input.by_ref().take(128).read_until(b'\n', &mut line)?;
    ensure!(
        line.last() == Some(&b'\n'),
        "expected one bounded pairing line"
    );
    let start: Start<'_> =
        serde_json::from_slice(&line).map_err(|_| anyhow::anyhow!("invalid pairing options"))?;
    match start {
        Start::Qr {} => Ok(None),
        Start::Short { code } => {
            let (slot, code) = match code.split_once('-') {
                Some((slot, digits)) => {
                    ensure!(
                        !slot.is_empty()
                            && slot.len() <= 5
                            && slot.bytes().all(|byte| byte.is_ascii_digit())
                            && (slot == "0" || !slot.starts_with('0')),
                        "invalid pairing broker slot"
                    );
                    (slot.parse::<u16>()?, digits)
                }
                None => (0, code),
            };
            ensure!(
                code.len() == 8
                    && !code.starts_with('0')
                    && code.bytes().all(|b| b.is_ascii_digit()),
                "expected an eight-digit pairing code"
            );
            Ok(Some(ShortClaim {
                slot,
                code: Zeroizing::new(code.parse::<u32>()?),
            }))
        }
    }
}

fn event(message: serde_json::Value) -> Result<()> {
    let mut stream = std::io::stdout().lock();
    serde_json::to_writer(&mut stream, &message)?;
    writeln!(stream)?;
    stream.flush()?;
    Ok(())
}

/// Only emits a challenge and a signed phone response. This is NOT authority
/// to sign in. The host must resolve the number and current grant independently,
/// matching identity, issuer and device against the same certified head.
pub fn run_installed_acode_pairing(path: &Path, profile_sha256: &str) -> Result<()> {
    // The desktop main process owns both pipes. Never print an approval or
    // accept a pairing code in an interactive console.
    ensure!(
        !std::io::stdin().is_terminal() && !std::io::stdout().is_terminal(),
        "device pairing requires desktop IPC"
    );
    let code = parse_start(std::io::stdin().lock())?;
    let (profile, domain, _) = installed_chain_profile(path, Some(profile_sha256))?;
    // Pairing is a directory exchange. Only the phone's outbox submits a
    // grant, through the existing admission path of the pinned chain.
    ensure!(
        InstalledUcaAuthority::supports_directory_protocol(profile.protocol),
        "unsupported UCA directory protocol"
    );
    // Acode has already read and pinned this transport via uca-proof-peer-identity.
    // A lost key must not be replaced between displaying and approving a request.
    let identity = client_identity(
        &installed_state_base()?,
        profile_base(path)?,
        &profile,
        false,
    )?;
    ensure!(
        !profile
            .verification
            .as_ref()
            .context("installed validator pins")?
            .validators
            .iter()
            .any(|v| v.public_key == identity.public_key()
                || v.transport_public_key == identity.public_key()),
        "pairing requires a nonvalidator device transport"
    );
    let pins = (domain.chain_id, domain.genesis, domain.protocol);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let owner = bind_carrier(profile.carrier_config()?).await?;
            let result = async {
                let discovered = discover_acode_pairing_routes_v1(
                    path,
                    profile_sha256,
                    &owner,
                    identity.clone(),
                )
                .await?;
                ensure!(discovered.pins == pins, "pairing domain differs");
                owner
                    .with_continuous_service_v4(
                        || Ok(()),
                        |scope| {
                            Box::pin(async move {
                                pair(scope, discovered.routes, &identity, pins, code).await
                            })
                        },
                    )
                    .await
            }
            .await;
            let closed = owner.close().await;
            result?;
            closed
        })
}

async fn pair(
    scope: &IrohScopeV1,
    routes: Vec<AcodePairingRouteV1>,
    identity: &TransportIdentity,
    pins: Pins,
    short: Option<ShortClaim>,
) -> Result<()> {
    let mut opened = None;
    let mut last_error = None;
    for route in routes {
        if short
            .as_ref()
            .is_some_and(|claim| route.slot != usize::from(claim.slot))
        {
            continue;
        }
        let record = route.record;
        verify_relay_record_authenticity_v1(&record, identity)?;
        let now = wall_ms()?;
        if now < record.issued_at_ms || now >= record.expires_at_ms {
            ensure!(short.is_none(), "stale pairing route");
            continue;
        }
        let mut nonce = [0; 32];
        OsRng
            .try_fill_bytes(&mut nonce)
            .map_err(|_| anyhow::anyhow!("pairing entropy unavailable"))?;
        ensure!(nonce != [0; 32], "invalid pairing nonce");
        let mut request = match &short {
            None => Request::OpenQr { nonce },
            Some(claim) => Request::ClaimShort {
                code: *claim.code,
                nonce,
            },
        };
        let response = exchange_acode_pairing_v1(scope, &record, identity, pins, &request).await;
        if let Request::ClaimShort { code, .. } = &mut request {
            code.zeroize();
        }
        match response {
            Ok(Reply::Challenge(challenge)) => {
                opened = Some((record, nonce, challenge));
                break;
            }
            Ok(_) => anyhow::bail!("pairing request not accepted"),
            // No challenge has been published. Only QR can start fresh elsewhere.
            Err(error) if short.is_none() => last_error = Some(error),
            Err(error) => return Err(error),
        }
    }
    let (record, nonce, challenge) = opened.ok_or_else(|| {
        last_error.unwrap_or_else(|| anyhow::anyhow!("pairing service unavailable"))
    })?;
    let record = &record;
    let now = wall_ms()?;
    ensure!(
        challenge.id != [0; 32]
            && challenge.nonce == nonce
            && challenge.desktop_public_key == identity.public_key()
            && challenge.valid_until_ms > now
            && challenge.valid_until_ms - now <= 125_000,
        "invalid pairing challenge"
    );
    // Allow the SDK's clock skew, without extending the desktop or route deadline.
    let valid_until_ms = challenge
        .valid_until_ms
        .min(record.expires_at_ms)
        .min(now.saturating_add(120_000));
    ensure!(valid_until_ms > now, "expired pairing route");
    let device = fingerprint(identity.public_key());
    let route = fingerprint(&record.relay_public_key);
    use crate::native_pipeline::service::rpc::hex;
    event(serde_json::json!({
        "event":"challenge",
        "id": &hex(&challenge.id)[2..],
        "route":route,
        "nonce": &hex(&nonce)[2..],
        "device_sha256":device,
        "valid_until_ms":valid_until_ms,
    }))?;

    // A pending Take is non-consuming. Never retry an ambiguous response.
    let take = Request::Take { id: challenge.id };
    let deadline = tokio::time::Instant::now() + Duration::from_millis(valid_until_ms - now);
    tokio::time::timeout_at(deadline, async {
        let mut pause = Duration::from_millis(400);
        loop {
            tokio::time::sleep(pause).await;
            ensure!(wall_ms()? < record.expires_at_ms, "stale pairing route");
            match exchange_acode_pairing_v1(scope, record, identity, pins, &take).await? {
                Reply::Pending => {
                    pause = (pause + pause / 2).min(Duration::from_secs(2));
                }
                Reply::Approved(approval) => {
                    let grant =
                        verify_acode_pairing_signatures_v1(identity, pins, &challenge, &approval)?;
                    ensure!(
                        grant.intent.action.creates_grant_without_expiry(),
                        "incorrect device grant scope"
                    );
                    // Carry the original NUAP across IPC for read-only status
                    // lookup. Its command ID is derived from the signed intent,
                    // not from the envelope bytes or the grant selector.
                    let command_id = grant.intent.command_id()?;
                    return event(serde_json::json!({
                        "event":"approved",
                        "command_id": &hex(&command_id)[2..],
                        "signed_grant": &hex(&approval.signed_grant)[2..],
                        "number":approval.number,
                        "identity":grant.intent.selector.identity.as_str(),
                        "issuer_key_ref": &hex(&grant.intent.issuer_key_ref)[2..],
                        "device_sha256":device,
                    }));
                }
                _ => anyhow::bail!("pairing no longer available"),
            }
        }
    })
    .await
    .context("pairing deadline reached")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_framed_pairing_requests() {
        assert!(parse_start(&b"{\"method\":\"qr\"}\n"[..])
            .unwrap()
            .is_none());
        assert!(
            parse_start(&b"{\"method\":\"short\",\"code\":\"12345678\"}\n"[..])
                .unwrap()
                .is_some()
        );
        let claim = parse_start(&b"{\"method\":\"short\",\"code\":\"3-12345678\"}\n"[..])
            .unwrap()
            .unwrap();
        assert_eq!(claim.slot, 3);
        assert_eq!(*claim.code, 12_345_678);
        let legacy = parse_start(&b"{\"method\":\"short\",\"code\":\"12345678\"}\n"[..])
            .unwrap()
            .unwrap();
        assert_eq!(legacy.slot, 0);
        for input in [
            "{\"method\":\"short\",\"code\":\"03-12345678\"}\n",
            "{\"method\":\"short\",\"code\":\"65536-12345678\"}\n",
            "{\"method\":\"short\",\"code\":\"3-01234567\"}\n",
            "{\"method\":\"qr\"}",
            "{\"method\":\"short\",\"code\":12345678}\n",
            "{\"method\":\"qr\",\"code\":\"12345678\"}\n",
            "{\"method\":\"short\",\"code\":\"01234567\"}\n",
            "{\"method\":\"short\",\"code\":\"1234567x\"}\n",
            "{\"method\":\"short\",\"code\":\"123456789\"}\n",
        ] {
            assert!(parse_start(input.as_bytes()).is_err());
        }
    }
}
