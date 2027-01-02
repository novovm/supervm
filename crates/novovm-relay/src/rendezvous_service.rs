//! Windows SCM host for the existing NOVOVM rendezvous runtime. Foreground mode
//! uses the same owner for bounded, independent-process acceptance tests.
// Direct Windows task/service execution must not open an interactive console.
// Redirected CLI handles continue to carry process-test diagnostics.
#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(not(test))]
use novovm_relay::transport_identity;
#[cfg(test)]
mod transport_identity_fixture;
#[cfg(test)]
mod transport_identity {
    pub(crate) use super::transport_identity_fixture::component_identity;
    pub use novovm_relay::transport_identity::load_transport_identity;
    #[cfg(feature = "tls-transport")]
    pub use novovm_relay::transport_identity::load_transport_verifier;
}
#[cfg(target_os = "linux")]
mod linux_custody;
#[cfg(target_os = "linux")]
mod linux_owner_files;
#[cfg(target_os = "linux")]
mod linux_rendezvous;
#[cfg(windows)]
mod rendezvous_owner;
#[cfg(any(windows, target_os = "linux"))]
mod rendezvous_self_owned_owner;
#[cfg(windows)]
mod windows_owner_files;
#[cfg(windows)]
use novovm_relay::windows_custody;

#[cfg(windows)]
mod windows {
    use super::rendezvous_owner::{Config, Owner};
    use anyhow::{ensure, Context, Result};
    use std::{
        ffi::OsString,
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, OnceLock,
        },
        time::Duration,
    };
    use windows_service::{
        define_windows_service,
        service::{
            ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
            ServiceType,
        },
        service_control_handler::{self, ServiceControlHandlerResult},
        service_dispatcher,
    };
    pub const NAME: &str = "NOVOVMRendezvous";
    static CONFIG: OnceLock<PathBuf> = OnceLock::new();
    define_windows_service!(service_entry, service_main);

    #[derive(Debug, PartialEq, Eq)]
    enum NativeCarrierSelection {
        Off,
        V7,
        V8,
    }
    impl NativeCarrierSelection {
        fn parse(value: &std::ffi::OsStr) -> Result<Self> {
            match value.to_str() {
                Some("off") => Ok(Self::Off),
                Some("on" | "v7") => Ok(Self::V7),
                Some("v8") => Ok(Self::V8),
                _ => anyhow::bail!("native carrier selection must be on, off, v7 or v8"),
            }
        }
    }

    fn execute(config: &std::path::Path, stop: Arc<AtomicBool>, epochs: Option<u64>) -> Result<()> {
        let version = serde_json::from_slice::<serde_json::Value>(
            &super::windows_owner_files::read_bounded(config, 1024 * 1024)?,
        )?["version"]
            .as_u64();
        if uses_self_owned_identity(version)? {
            ensure!(
                epochs.is_none(),
                "self-owned service uses local stop, not endpoint epochs"
            );
            return execute_owned(config, stop, false, None);
        }
        let config = Config::load(config)?;
        let result = (|| {
            let owner = Owner::open(config.clone())?;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(owner.run(stop, epochs))
        })();
        if result.is_err() {
            config.record_start_failure();
        }
        result
    }

    fn uses_self_owned_identity(version: Option<u64>) -> Result<bool> {
        match version {
            Some(3) => Ok(true),
            Some(2) => Ok(false),
            _ => anyhow::bail!(
                "incompatible rendezvous owner version; explicit ML-DSA-65 configuration required"
            ),
        }
    }
    fn execute_owned(
        config: &std::path::Path,
        stop: Arc<AtomicBool>,
        provision: bool,
        legacy: Option<super::rendezvous_owner::Config>,
    ) -> Result<()> {
        let config = super::rendezvous_self_owned_owner::Config::load(config)?;
        let owner = super::rendezvous_self_owned_owner::Owner::open(config, provision, legacy)?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(owner.run(stop))
    }
    // A per-launch, current-user pipe belongs to the Windows ASAS supervisor.
    // Closing it requests the same drain as SCM Stop, including on parent loss.
    // Manual stop therefore needs no network command, PID file or saved token.
    async fn supervise_asas(path: &std::path::Path, name: &std::ffi::OsStr) -> Result<()> {
        use super::rendezvous_self_owned_owner::{Config, Owner};
        use tokio::io::AsyncReadExt;
        let name = name.to_str().context("ASAS lifetime pipe")?;
        ensure!(
            name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid ASAS lifetime pipe"
        );
        let mut lifetime = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(format!(r"\\.\pipe\novonet-asas-life-{name}"))?;
        let config = Config::load(path)?;
        let owner = Owner::open(config, false, None)?;
        let stop = Arc::new(AtomicBool::new(false));
        let serving = owner.run(stop.clone());
        tokio::pin!(serving);
        let mut byte = [0u8; 1];
        tokio::select! {
            result = &mut serving => result,
            _ = lifetime.read(&mut byte) => {
                stop.store(true, Ordering::Release);
                serving.await
            }
        }
    }

    fn service_main(_: Vec<OsString>) {
        let _ = run_service();
    }
    fn run_service() -> Result<()> {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let handle = service_control_handler::register(NAME, move |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                signal.store(true, Ordering::Release);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;
        let mut status = ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: ServiceState::StartPending,
            controls_accepted: ServiceControlAccept::empty(),
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 1,
            wait_hint: Duration::from_secs(10),
            process_id: None,
        };
        handle.set_service_status(status.clone())?;
        status.current_state = ServiceState::Running;
        status.controls_accepted = ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN;
        status.checkpoint = 0;
        status.wait_hint = Duration::ZERO;
        handle.set_service_status(status.clone())?;
        // SCM Running means the owner process is alive, not that its external
        // authorization has been granted. status.json reports that distinction.
        let result = execute(CONFIG.get().context("service configuration")?, stop, None);
        status.current_state = ServiceState::Stopped;
        status.controls_accepted = ServiceControlAccept::empty();
        status.exit_code = if result.is_ok() {
            ServiceExitCode::Win32(0)
        } else {
            ServiceExitCode::ServiceSpecific(1)
        };
        handle.set_service_status(status.clone())?;
        // No key, address, client identifier, error chain or ciphertext logging.
        result
    }
    pub fn main() -> Result<()> {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        #[cfg(feature = "tls-transport")]
        if args
            .first()
            .is_some_and(|arg| arg == "--verify-private-apfl-announcement")
        {
            ensure!(
                args.len() == 4,
                "usage: --verify-private-apfl-announcement CONFIG RECORD PIN"
            );
            return crate::rendezvous_self_owned_owner::verify_private_apfl_announcement(
                PathBuf::from(&args[1]).as_path(),
                PathBuf::from(&args[2]).as_path(),
                PathBuf::from(&args[3]).as_path(),
            );
        }
        if args.len() == 1 && args[0] == "--configure-recovery" {
            use windows_service::service::{
                ServiceAccess, ServiceAction, ServiceActionType, ServiceFailureActions,
                ServiceFailureResetPeriod,
            };
            use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
            let manager =
                ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
            let service =
                manager.open_service(NAME, ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)?;
            service.update_failure_actions(ServiceFailureActions {
                reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86400)),
                reboot_msg: None,
                command: None,
                actions: Some(vec![
                    ServiceAction {
                        action_type: ServiceActionType::Restart,
                        delay: Duration::from_secs(15),
                    },
                    ServiceAction {
                        action_type: ServiceActionType::Restart,
                        delay: Duration::from_secs(60),
                    },
                    ServiceAction {
                        action_type: ServiceActionType::None,
                        delay: Duration::ZERO,
                    },
                ]),
            })?;
            service.set_failure_actions_on_non_crash_failures(false)?;
            return Ok(());
        }
        ensure!(
            args.len() == 2 || args.len() == 3,
            "usage: --check CONFIG | --provision CONFIG | --service CONFIG | --foreground CONFIG EPOCHS"
        );
        let path = PathBuf::from(&args[1]);
        ensure!(path.is_absolute(), "absolute configuration path required");
        if args[0] == "--prepare-self-owned-native" || args[0] == "--check-self-owned-native" {
            use super::rendezvous_self_owned_owner::{Config, NativeListenerConfig, Owner};
            ensure!(
                args.len() == 3,
                "native mailbox requires CONFIG LISTENER_JSON"
            );
            let listener = PathBuf::from(&args[2]);
            ensure!(
                listener.is_absolute(),
                "absolute listener settings path required"
            );
            let config = Config::load(&path)?;
            let listener = NativeListenerConfig::load(&listener)?;
            ensure!(
                !config.relay_only,
                "native listener conflicts with relay-only policy"
            );
            if args[0] == "--prepare-self-owned-native" {
                Owner::prepare_native(config, listener)?;
            }
            return Ok(());
        }
        if args[0] == "--set-self-owned-storage" {
            use super::rendezvous_self_owned_owner::{Config, Owner};
            ensure!(
                args.len() == 3,
                "usage: --set-self-owned-storage CONFIG unlimited|MIB"
            );
            let limit = if args[2] == "unlimited" {
                None
            } else {
                Some(
                    args[2]
                        .to_str()
                        .context("storage limit encoding")?
                        .parse()?,
                )
            };
            return Owner::open(Config::load(&path)?, false, None)?.set_storage_limit_mib(limit);
        }
        if args[0] == "--set-self-owned-native-carrier" {
            use super::rendezvous_self_owned_owner::{Config, Owner};
            ensure!(
                args.len() == 3,
                "usage: --set-self-owned-native-carrier CONFIG on|off|v7|v8"
            );
            let selection = NativeCarrierSelection::parse(&args[2])?;
            let owner = Owner::open(Config::load(&path)?, false, None)?;
            return match selection {
                NativeCarrierSelection::Off => owner.set_native_carrier_mailbox_v7(false),
                NativeCarrierSelection::V7 => owner.set_native_carrier_mailbox_v7(true),
                NativeCarrierSelection::V8 => owner.set_native_carrier_mailbox_v8(true),
            };
        }
        if args[0] == "--set-self-owned-native" {
            use super::rendezvous_self_owned_owner::{Config, NativeListenerConfig, Owner};
            ensure!(
                args.len() == 3,
                "usage: --set-self-owned-native CONFIG LISTENER_JSON|off"
            );
            let listener = if args[2] == "off" {
                None
            } else {
                let settings = PathBuf::from(&args[2]);
                ensure!(
                    settings.is_absolute(),
                    "absolute listener settings path required"
                );
                Some(NativeListenerConfig::load(&settings)?)
            };
            return Owner::open(Config::load(&path)?, false, None)?.set_native_listener(listener);
        }
        if args[0] == "--set-self-owned-tls" {
            use super::rendezvous_self_owned_owner::{Config, Owner, TlsListenerConfig};
            ensure!(
                args.len() == 3,
                "usage: --set-self-owned-tls CONFIG LISTENER_JSON|off"
            );
            let listener = if args[2] == "off" {
                None
            } else {
                let settings = PathBuf::from(&args[2]);
                ensure!(
                    settings.is_absolute(),
                    "absolute listener settings path required"
                );
                Some(TlsListenerConfig::load(&settings)?)
            };
            return Owner::open(Config::load(&path)?, false, None)?.set_tls_listener(listener);
        }
        if args[0] == "--set-self-owned-carrier" {
            use super::rendezvous_self_owned_owner::{CarrierMode, Config, Owner};
            ensure!(
                args.len() == 3,
                "usage: --set-self-owned-carrier CONFIG automatic|relay-only|direct-only"
            );
            let mode = match args[2].to_str() {
                Some("automatic") => CarrierMode::Automatic,
                Some("relay-only") => CarrierMode::RelayOnly,
                Some("direct-only") => CarrierMode::DirectOnly,
                _ => anyhow::bail!("unknown carrier mode"),
            };
            return Owner::open(Config::load(&path)?, false, None)?.set_carrier_mode(mode);
        }
        if args[0] == "--migrate-self-owned" {
            ensure!(
                args.len() == 3,
                "usage: --migrate-self-owned OLD_CONFIG NEW_CONFIG"
            );
            let old = Config::load(&path)?;
            return execute_owned(
                &PathBuf::from(&args[2]),
                Arc::new(AtomicBool::new(false)),
                true,
                Some(old),
            );
        }
        if args[0] == "--provision-self-owned" {
            ensure!(args.len() == 2, "usage: --provision-self-owned CONFIG");
            return execute_owned(&path, Arc::new(AtomicBool::new(false)), true, None);
        }
        if args[0] == "--foreground" && args.len() == 2 {
            return execute_owned(&path, Arc::new(AtomicBool::new(false)), false, None);
        }
        if args[0] == "--supervised-asas" {
            ensure!(args.len() == 3, "ASAS lifetime pipe required");
            return tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(supervise_asas(&path, &args[2]));
        }
        if args[0] == "--check" {
            ensure!(args.len() == 2, "check arguments");
            let version = serde_json::from_slice::<serde_json::Value>(
                &super::windows_owner_files::read_bounded(&path, 1024 * 1024)?,
            )?["version"]
                .as_u64();
            if uses_self_owned_identity(version)? {
                super::rendezvous_self_owned_owner::Config::load(&path)?;
            } else {
                Config::load(&path)?;
            }
        } else if args[0] == "--provision" {
            ensure!(args.len() == 2, "provision arguments");
            let config = Config::load(&path)?;
            // Creates/restores custody and exports only the public identity.
            // No carrier is opened and no service authority is granted here.
            let _owner = Owner::open(config.clone())?;
            config.status("provisioned", 0)?;
        } else if args[0] == "--service" {
            ensure!(args.len() == 2, "service arguments");
            CONFIG
                .set(path)
                .map_err(|_| anyhow::anyhow!("service already initialized"))?;
            service_dispatcher::start(NAME, service_entry)?;
        } else {
            ensure!(
                args[0] == "--foreground" && args.len() == 3,
                "explicit bounded foreground required"
            );
            let epochs: u64 = args[2].to_str().context("epoch count")?.parse()?;
            ensure!((1..=100).contains(&epochs), "foreground epoch limit");
            execute(&path, Arc::new(AtomicBool::new(false)), Some(epochs))?;
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn owner_selector_requires_current_explicit_identity_contract() {
            assert!(uses_self_owned_identity(Some(3)).unwrap());
            assert!(!uses_self_owned_identity(Some(2)).unwrap());
            for version in [None, Some(0), Some(1), Some(4)] {
                assert!(uses_self_owned_identity(version).is_err());
            }
        }

        #[test]
        fn native_carrier_cli_requires_explicit_version_and_preserves_on() -> Result<()> {
            for (input, expected) in [
                ("off", NativeCarrierSelection::Off),
                ("on", NativeCarrierSelection::V7),
                ("v7", NativeCarrierSelection::V7),
                ("v8", NativeCarrierSelection::V8),
            ] {
                assert_eq!(NativeCarrierSelection::parse(input.as_ref())?, expected);
            }
            for invalid in ["", "V8", "v9", "automatic", "v7,v8"] {
                assert!(NativeCarrierSelection::parse(invalid.as_ref()).is_err());
            }
            Ok(())
        }
    }
}
fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        windows::main()
    }
    #[cfg(target_os = "linux")]
    {
        linux_rendezvous::main()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        anyhow::bail!("Unsupported service platform")
    }
}
