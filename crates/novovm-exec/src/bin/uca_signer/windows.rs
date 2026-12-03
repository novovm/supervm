use anyhow::{ensure, Context, Result};
use std::{
    net::{SocketAddr, TcpStream},
    ptr::null_mut,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Security::{GetTokenInformation, TokenCapabilities, TokenIsAppContainer, TOKEN_QUERY},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

pub fn require_isolation(ports: [u16; 2]) -> Result<()> {
    let mut token = null_mut();
    let mut appcontainer = 0u32;
    let mut size = 0;
    unsafe {
        ensure!(
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0,
            "Windows could not query signer token"
        );
        let ok = GetTokenInformation(
            token,
            TokenIsAppContainer,
            (&mut appcontainer as *mut u32).cast(),
            size_of::<u32>() as u32,
            &mut size,
        );
        let mut cap = [0usize; 2];
        let groups = GetTokenInformation(
            token,
            TokenCapabilities,
            cap.as_mut_ptr().cast(),
            size_of_val(&cap) as u32,
            &mut size,
        );
        CloseHandle(token);
        ensure!(
            groups != 0 && cap[0] == 0,
            "signer token has AppContainer capabilities"
        );
        ensure!(
            ok != 0 && appcontainer == 1,
            "Windows AppContainer is required"
        );
    }
    for address in [
        SocketAddr::from(([127, 0, 0, 1], ports[0])),
        SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], ports[1])),
    ] {
        let error = TcpStream::connect_timeout(&address, Duration::from_secs(1))
            .err()
            .context("sandbox unexpectedly reached loopback")?;
        ensure!(
            error.raw_os_error() == Some(10013) || error.kind() == std::io::ErrorKind::TimedOut,
            "Windows did not deny sandbox network access: {error}"
        );
    }
    Ok(())
}
