//! Local shutdown signaling for the original Windows foreground node.

use anyhow::{ensure, Context, Result};
use rand::{rngs::OsRng, RngCore};
use std::{ffi::OsStr, io, ptr};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0,
    },
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    System::Threading::{
        CreateEventExW, OpenEventW, SetEvent, WaitForSingleObject, CREATE_EVENT_MANUAL_RESET,
        EVENT_MODIFY_STATE,
    },
};

const SYNCHRONIZE: u32 = 0x0010_0000;
// OWNER RIGHTS prevents the owner (LocalService) from changing the DACL.
// System and elevated Administrators may signal. LocalService may only wait.
const STOP_DACL: &str =
    "D:P(A;;RC;;;OW)(A;;0x00100000;;;LS)(A;;0x00100002;;;SY)(A;;0x00100002;;;BA)";

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn event_name(instance: &OsStr) -> Result<Vec<u16>> {
    let id = instance
        .to_str()
        .context("invalid foreground instance ID")?;
    ensure!(
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "foreground instance ID must be 32 lowercase hexadecimal characters"
    );
    // The task runs in session 0 and the authorized controller can be in a
    // desktop session. This kernel event stays on the local machine.
    Ok(wide(&format!(r"Global\NOVOVM.NativeForegroundStop.{id}")))
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // This handle is owned and is released exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

pub struct StopEvent {
    instance: String,
    event: Handle,
}

// The handle is created and consumed on the native tick thread.
impl StopEvent {
    pub fn create() -> Result<Self> {
        let mut nonce = [0; 16];
        OsRng
            .try_fill_bytes(&mut nonce)
            .context("generate foreground instance ID")?;
        Self::create_for(format!("{:032x}", u128::from_be_bytes(nonce)))
    }

    fn create_for(instance: String) -> Result<Self> {
        let name = event_name(OsStr::new(&instance))?;
        let mut descriptor = ptr::null_mut();
        let sddl = wide(STOP_DACL);
        // Both UTF-16 inputs are terminated and the API fills a local allocation.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error()).context("build foreground stop ACL");
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        // The descriptor and name remain valid for the duration of creation.
        let raw = unsafe {
            CreateEventExW(
                &attributes,
                name.as_ptr(),
                CREATE_EVENT_MANUAL_RESET,
                SYNCHRONIZE,
            )
        };
        // Capture the result before freeing the Windows-allocated descriptor.
        let error = unsafe { GetLastError() };
        unsafe { LocalFree(descriptor) };
        if raw.is_null() {
            return Err(io::Error::from_raw_os_error(error as i32))
                .context("create foreground stop event");
        }
        let event = Handle(raw);
        ensure!(
            error != ERROR_ALREADY_EXISTS,
            "foreground stop event already exists"
        );
        Ok(Self { instance, event })
    }

    pub fn instance(&self) -> &str {
        &self.instance
    }

    pub fn requested(&self) -> bool {
        // The event handle remains owned throughout this nonblocking poll.
        (unsafe { WaitForSingleObject(self.event.0, 0) }) == WAIT_OBJECT_0
    }
}

pub fn request(instance: &OsStr) -> Result<()> {
    let name = event_name(instance)?;
    // The object name is terminated and the handle requests only signal access.
    let raw = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error()).context("open current foreground stop event");
    }
    let event = Handle(raw);
    // The checked handle stays live throughout the signal.
    if unsafe { SetEvent(event.0) } == 0 {
        return Err(io::Error::last_os_error()).context("signal current foreground stop event");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevated_signal_selects_only_one_instance() -> Result<()> {
        let first = StopEvent::create()?;
        let second = StopEvent::create()?;
        match request(OsStr::new(first.instance())) {
            Ok(()) => assert!(first.requested()),
            Err(error) => {
                // The suite can run unprivileged. In that case the OS
                // must reject a signal even from the event creator.
                assert_eq!(
                    error.downcast_ref::<io::Error>().unwrap().raw_os_error(),
                    Some(5)
                );
                assert!(!first.requested());
            }
        }
        assert!(!second.requested());
        Ok(())
    }
    #[test]
    fn foreground_stop_instance_is_exclusive_and_stale_ids_do_not_open() -> Result<()> {
        let first = StopEvent::create()?;
        let second = StopEvent::create()?;
        assert_ne!(first.instance(), second.instance());
        assert!(!first.requested() && !second.requested());
        assert!(StopEvent::create_for(first.instance.clone()).is_err());
        let stale = first.instance.clone();
        drop(first);
        let error = request(OsStr::new(&stale)).unwrap_err();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().raw_os_error(),
            Some(2)
        );
        assert!(request(OsStr::new(r"Global\other")).is_err());
        assert!(!second.requested());
        Ok(())
    }
}
