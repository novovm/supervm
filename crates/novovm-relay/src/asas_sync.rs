//! Negative control reply on the already authenticated ASAS transport.
//! Never a grant, a successful login, or permission to replay an RPC.
use anyhow::Result;

#[derive(Debug)]
pub(crate) struct AuthoritySyncing;

impl std::fmt::Display for AuthoritySyncing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ASAS authority state syncing")
    }
}

impl std::error::Error for AuthoritySyncing {}

const WAIT: &[u8] = br#"{"novonetAsasStatus":"authority_state_syncing","version":1}"#;

fn auth_read(operation: &str) -> bool {
    matches!(
        operation,
        "network_attach" | "login_begin" | "login_complete" | "login_resume" | "capabilities"
    )
}

pub(crate) fn waiting_reply(
    operation: &str,
    stage: &str,
    result: &Result<Vec<u8>>,
) -> Option<Vec<u8>> {
    (stage == "authorization"
        && auth_read(operation)
        && result.as_ref().is_err_and(|e| e.is::<AuthoritySyncing>()))
    .then(|| WAIT.to_vec())
}

pub(crate) fn check_reply(operation: &str, bytes: &[u8]) -> Result<()> {
    if bytes == WAIT {
        anyhow::ensure!(auth_read(operation), "unexpected ASAS status");
        return Err(AuthoritySyncing.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asas_client::{public_failure_stage, ClientFailureStage};

    #[test]
    fn authority_syncing_survives_login_and_stdio_context_only_for_auth_reads() {
        let sync = Err(anyhow::Error::new(AuthoritySyncing).context("local authority"));
        for op in [
            "network_attach",
            "login_begin",
            "login_complete",
            "login_resume",
            "capabilities",
        ] {
            let frame = waiting_reply(op, "authorization", &sync).unwrap();
            let error = check_reply(op, &frame)
                .unwrap_err()
                .context(ClientFailureStage::LoginBegin);
            assert_eq!(public_failure_stage(&error), "authority_syncing");
            assert!(waiting_reply(op, "worker", &sync).is_none());
            let rejected = Err(anyhow::anyhow!("authority_state_syncing"));
            assert!(waiting_reply(op, "authorization", &rejected).is_none());
            assert!(check_reply(op, br#"{"error":"authority_state_syncing"}"#).is_ok());
        }
        for op in ["submit", "claude_input", "cancel", "events", "result"] {
            assert!(waiting_reply(op, "authorization", &sync).is_none());
            assert!(!check_reply(op, WAIT).unwrap_err().is::<AuthoritySyncing>());
        }
    }
}
