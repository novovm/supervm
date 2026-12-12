//! Convert Linux foreground signals into requests for the native tick owner.
use anyhow::{Context, Result};
use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
};
use tokio::{
    signal::unix::{signal, SignalKind},
    sync::oneshot,
};

pub(super) struct Signals {
    requested: Arc<AtomicU8>,
    cancel: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl Signals {
    pub(super) fn start() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .context("initialize Linux foreground stop reactor")?;
        let (mut terminate, mut interrupt) = {
            let _enter = runtime.enter();
            (
                signal(SignalKind::terminate())?,
                signal(SignalKind::interrupt())?,
            )
        };
        let (cancel, mut cancelled) = oneshot::channel();
        let requested = Arc::new(AtomicU8::new(0));
        let request = Arc::clone(&requested);
        let worker = thread::Builder::new()
            .name("novovm-linux-foreground-stop".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let stop = tokio::select! {
                        Some(()) = terminate.recv() => 1,
                        Some(()) = interrupt.recv() => 2,
                        _ = &mut cancelled => return,
                    };
                    request.store(stop, Ordering::Release);
                    // Keep both handlers registered until the native owner finishes.
                    let _ = cancelled.await;
                });
            })
            .context("start Linux foreground stop reactor")?;
        Ok(Self {
            requested,
            cancel: Some(cancel),
            worker: Some(worker),
        })
    }

    pub(super) fn requested(&self) -> Option<&'static str> {
        match self.requested.load(Ordering::Acquire) {
            1 => Some("SIGTERM"),
            2 => Some("SIGINT"),
            _ => None,
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Signals;
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Child, Command, Stdio},
        sync::mpsc,
        time::Duration,
    };

    struct TestProcess(Child);

    impl Drop for TestProcess {
        fn drop(&mut self) {
            if self.0.try_wait().ok().flatten().is_none() {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }

    #[test]
    #[ignore = "child process driven by linux_foreground_signals_request_drain"]
    fn signal_child() -> anyhow::Result<()> {
        let stop = Signals::start()?;
        println!("signal-child-ready");
        std::io::stdout().flush()?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(signal) = stop.requested() {
                println!("signal-child-requested:{signal}");
                return Ok(());
            }
            anyhow::ensure!(std::time::Instant::now() < deadline, "signal not delivered");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn linux_foreground_signals_request_drain() -> anyhow::Result<()> {
        for signal in ["SIGTERM", "SIGINT"] {
            let mut child = TestProcess(
                Command::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "linux_foreground_stop::tests::signal_child",
                        "--ignored",
                        "--nocapture",
                    ])
                    .stdout(Stdio::piped())
                    .spawn()?,
            );
            let stdout = BufReader::new(child.0.stdout.take().unwrap());
            let (send, receive) = mpsc::channel();
            let output = std::thread::spawn(move || {
                for line in stdout.lines().map_while(Result::ok) {
                    if send.send(line).is_err() {
                        break;
                    }
                }
            });
            let deadline = Duration::from_secs(5);
            let expected = format!("signal-child-requested:{signal}");
            loop {
                if receive
                    .recv_timeout(deadline)?
                    .contains("signal-child-ready")
                {
                    break;
                }
            }
            anyhow::ensure!(
                Command::new("kill")
                    .args(["-s", signal, &child.0.id().to_string()])
                    .status()?
                    .success(),
                "send signal to owned test child"
            );
            loop {
                if receive.recv_timeout(deadline)?.contains(&expected) {
                    break;
                }
            }
            anyhow::ensure!(child.0.wait()?.success(), "child did not exit normally");
            output.join().unwrap();
        }
        Ok(())
    }
}
