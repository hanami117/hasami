//! What kind of disk a file is on, to choose how many reads to run at once: a spinning disk
//! (a USB drive of films) gains little from more than two, a solid-state one takes many.

use std::path::Path;

/// `Some(true)`: a spinning disk. `Some(false)`: solid state, or memory. `None`: unknown (a
/// network share, or a system that doesn't say).
#[cfg(target_os = "linux")]
pub fn rotational(path: &Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    let path = path.canonicalize().ok()?;
    let dev = path.metadata().ok()?.dev();
    if let Some(r) = of_device(dev) {
        return Some(r);
    }
    // btrfs and friends give the file a made-up device number: look up what is mounted there.
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    match mount_source(&mounts, &path)? {
        ("tmpfs" | "ramfs", _) => Some(false),
        (_, source) if source.starts_with("/dev/") => of_device(std::fs::metadata(source).ok()?.rdev()),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
pub fn rotational(_path: &Path) -> Option<bool> {
    None
}

/// The kernel's flag for a block device (for a partition, its disk's).
#[cfg(target_os = "linux")]
fn of_device(dev: u64) -> Option<bool> {
    let (major, minor) = major_minor(dev);
    if major == 0 {
        return None;
    }
    let node = std::fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()?;
    [node.join("queue/rotational"), node.parent()?.join("queue/rotational")].iter().find_map(|f| Some(std::fs::read_to_string(f).ok()?.trim() == "1"))
}

#[cfg(target_os = "linux")]
fn major_minor(dev: u64) -> (u64, u64) {
    (((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff), (dev & 0xff) | ((dev >> 12) & !0xff))
}

/// The filesystem type and source of the mount that holds `path`, from `mountinfo` text.
#[cfg(target_os = "linux")]
fn mount_source<'a>(mountinfo: &'a str, path: &Path) -> Option<(&'a str, &'a str)> {
    mountinfo
        .lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            // Spaces in a mount point are written `\040`.
            let point = left.split(' ').nth(4)?.replace("\\040", " ");
            let mut r = right.split(' ');
            path.starts_with(&point).then_some((point.len(), (r.next()?, r.next()?)))
        })
        // The longest mount point; of two at one place, the later one covers the earlier.
        .max_by_key(|(len, _)| *len)
        .map(|(_, m)| m)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn mounts_and_device_numbers() {
        let info = "22 1 0:20 / / rw shared:1 - btrfs /dev/sda2 rw\n30 22 0:30 / /tmp rw - tmpfs tmpfs rw\n41 22 8:34 / /run/media/u/My\\040Disk rw - fuseblk /dev/sdc2 rw\n";
        assert_eq!(mount_source(info, Path::new("/home/x.mkv")), Some(("btrfs", "/dev/sda2")));
        assert_eq!(mount_source(info, Path::new("/tmp/x.mkv")), Some(("tmpfs", "tmpfs")));
        assert_eq!(mount_source(info, Path::new("/run/media/u/My Disk/x.mkv")), Some(("fuseblk", "/dev/sdc2")));
        // 8:34 and a large minor (259:300 on NVMe), as `st_dev` packs them.
        assert_eq!(major_minor(0x822), (8, 34));
        assert_eq!(major_minor((259 << 8) | (300 & 0xff) | ((300 & !0xff) << 12)), (259, 300));
        // Whatever this machine has: no panic, and a missing file is unknown.
        let _ = rotational(Path::new("."));
        assert_eq!(rotational(Path::new("/nonexistent/x")), None);
    }
}
