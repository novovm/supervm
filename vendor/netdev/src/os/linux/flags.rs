use crate::interface::interface::Interface;
pub use libc::IFF_LOWER_UP;

pub fn has_native_device(interface: &Interface) -> bool {
    use std::path::Path;

    Path::new("/sys/class/net")
        .join(&interface.name)
        .join("device")
        .canonicalize()
        .is_ok_and(|path| {
            path.starts_with("/sys/devices") && !path.starts_with("/sys/devices/virtual")
        })
}

pub fn is_physical_interface(interface: &Interface) -> bool {
    (interface.flags & (IFF_LOWER_UP as u32) != 0)
        || (!interface.is_loopback() && !super::sysfs::is_virtual_interface(&interface.name))
}
