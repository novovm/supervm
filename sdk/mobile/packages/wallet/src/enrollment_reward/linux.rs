//! Isolated V4 enrollment under the node owner's existing Linux credential.
//! Private records use the same encrypted journal as the purpose keys.
use anyhow::{ensure, Context, Result};
use novovm_relay::{linux_custody, linux_owner_files as files};
use std::{
    fs::{File, Metadata, OpenOptions, Permissions},
    io::{Seek, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

fn check_file(meta: &Metadata) -> Result<()> {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        meta.is_file() && meta.uid() == uid && meta.mode() & 0o7777 == 0o600 && meta.nlink() == 1,
        "expected single-link owner file with mode 0600"
    );
    Ok(())
}

pub(super) fn require_isolated() -> Result<()> {
    ensure!(
        novovm_protocol::nov_network::ISOLATED_V4,
        "Linux enrollment requires an isolated V4 build"
    );
    Ok(())
}

pub(super) fn check_private_path(path: &Path) -> Result<()> {
    files::check_private_root(path.parent().context("missing enrollment directory")?)?;
    files::check_path(path)?;
    match path.symlink_metadata() {
        Ok(meta) => check_file(&meta),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn check_custody(path: &Path) -> Result<()> {
    require_isolated()?;
    check_private_path(path)?;
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    let lock = Path::new(&name);
    check_private_path(lock)?;
    ensure!(
        path.try_exists()? == lock.try_exists()?,
        "incomplete protected enrollment journal"
    );
    Ok(())
}

pub(super) fn read_protected_packet(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    check_custody(path)?;
    let raw = linux_custody::read_existing_custody(path)?;
    ensure!(
        raw.len() <= novovm_protocol::native_economics::reward::packet::MAX_PACKET,
        "oversized protected enrollment"
    );
    Ok(raw)
}

pub(super) fn store_protected(path: &Path, raw: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    check_custody(path)?;
    if !path.try_exists()? {
        linux_custody::create_custody(path, raw)?;
    }
    let saved = read_protected_packet(path)?;
    ensure!(
        saved.as_slice() == raw,
        "different protected enrollment record"
    );
    Ok(saved)
}

/// Reopen only the reviewed packet, checking the original recipient opening.
/// The caller still needs the independently certified issuance and inventory.
pub fn reopen_linux_enrollment(
    path: &Path,
    reviewed: &[u8],
    view: &crate::NovNoteViewingKeyV1,
) -> Result<Zeroizing<Vec<u8>>> {
    let raw = read_protected_packet(path)?;
    super::check_recovered_enrollment(&raw, reviewed, view)?;
    Ok(raw)
}

/// Read an existing single-owner record or reserve a missing lock exclusively.
/// Existing files are always opened read-only and never truncated.
pub fn open_owner_file(path: &Path, create: bool) -> Result<File> {
    check_private_path(path)?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    if create && !path.try_exists()? {
        options.write(true).create_new(true).mode(0o600);
    }
    let file = options.open(path)?;
    check_file(&file.metadata()?)?;
    Ok(file)
}

pub(super) fn write_marker(path: &Path, digest: &[u8; 32]) -> Result<()> {
    check_private_path(path)?;
    files::create(path, digest)?;
    check_private_path(path)
}

pub(super) fn handoff(directory: &Path, digest: &[u8; 32], packet: &[u8]) -> Result<()> {
    let out = directory.join("enrollment.nuir08");
    check_private_path(&out)?;
    ensure!(!out.try_exists()?, "node handoff already exists");
    // Fence before any transaction bytes are released. An interrupted handoff
    // must be reconciled from the original digest, never retried as a send.
    write_marker(&directory.join("enrollment.delivery"), digest)?;
    files::create(&out, packet)?;
    check_private_path(&out)
}

/// The operator takes a path and reopens it for the status check and submit.
/// Keep the exact same immutable bytes available without a plaintext disk file.
pub(super) fn transport(raw: &[u8]) -> Result<(PathBuf, File)> {
    // SAFETY: fixed NUL-terminated name and valid memfd flags. Use the syscall
    // directly for Linux hosts predating the glibc memfd_create wrapper.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            c"nuir".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: this successful memfd_create transferred a new descriptor to us.
    let mut file = unsafe { File::from_raw_fd(fd as _) };
    file.set_permissions(Permissions::from_mode(0o600))?;
    file.write_all(raw)?;
    file.rewind()?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: the owned descriptor is live and F_ADD_SEALS takes an integer.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok((PathBuf::from(format!("/proc/self/fd/{fd}")), file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn owner_files_reject_replacement_links_and_loose_modes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::set_permissions(dir.path(), Permissions::from_mode(0o700))?;
        let path = dir.path().join("enrollment.delivery");
        assert!(open_owner_file(&path, false).is_err());
        assert!(!path.try_exists()?);
        write_marker(&path, &[1; 32])?;
        assert!(write_marker(&path, &[2; 32]).is_err());
        assert_eq!(fs::read(&path)?, [1; 32]);
        let link = dir.path().join("alias");
        std::os::unix::fs::symlink(&path, &link)?;
        assert!(open_owner_file(&link, false).is_err());
        fs::remove_file(&link)?;
        fs::hard_link(&path, &link)?;
        assert!(open_owner_file(&path, false).is_err());
        fs::remove_file(&link)?;
        fs::set_permissions(&path, Permissions::from_mode(0o640))?;
        assert!(open_owner_file(&path, false).is_err());
        fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        open_owner_file(&path, false)?;
        fs::set_permissions(dir.path(), Permissions::from_mode(0o750))?;
        assert!(open_owner_file(&path, false).is_err());
        Ok(())
    }

    #[test]
    fn handoff_and_direct_delivery_share_one_fence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::set_permissions(dir.path(), Permissions::from_mode(0o700))?;
        let marker = dir.path().join("enrollment.delivery");
        let out = dir.path().join("enrollment.nuir08");
        handoff(dir.path(), &[1; 32], b"wire")?;
        assert_eq!(fs::read(&out)?, b"wire");
        assert!(write_marker(&marker, &[2; 32]).is_err());
        assert!(handoff(dir.path(), &[2; 32], b"other").is_err());
        assert_eq!(fs::read(&marker)?, [1; 32]);
        fs::remove_file(&out)?;
        assert!(handoff(dir.path(), &[1; 32], b"wire").is_err());
        assert!(!out.try_exists()?);
        Ok(())
    }

    #[test]
    fn sealed_transport_survives_reopens_and_rejects_writes() -> Result<()> {
        let original = b"immutable transport";
        let (path, mut held) = transport(original)?;
        assert_eq!(fs::read(&path)?, original);
        assert!(held.write_all(b"x").is_err());
        assert!(held.set_len(0).is_err());
        assert!(held.set_len(4096).is_err());
        assert_eq!(fs::read(&path)?, original);
        Ok(())
    }
}
