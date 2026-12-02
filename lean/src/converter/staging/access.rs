//! Access metadata for a replacement. Both files stay open through application and readback.
use super::*;
use std::os::unix::fs::PermissionsExt;

fn acl(file: &File) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = vec![0u8; 65_536]; // Linux maximum xattr size
    let n = unsafe { libc::fgetxattr(file.as_raw_fd(), c"system.posix_acl_access".as_ptr(), bytes.as_mut_ptr().cast(), bytes.len()) };
    if n < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENODATA | libc::EOPNOTSUPP) => Ok(None),
            _ => Err(error),
        };
    }
    bytes.truncate(n as usize);
    Ok(Some(bytes))
}

fn access(st: &fs::Metadata) -> (u32, u32, u32) { (st.uid(), st.gid(), st.mode() & 0o7777) }

pub(super) fn check(original: &File, candidate: &File) -> R<()> {
    let same = || -> io::Result<bool> {
        Ok(access(&original.metadata()?) == access(&candidate.metadata()?) && acl(original)? == acl(candidate)?)
    };
    if same().unwrap_or(false) { Ok(()) } else { Err(txe("SOURCE_ACCESS_CHANGED")) }
}

pub(super) fn copy(original: &File, candidate: &File) -> R<()> {
    let st = original.metadata()?;
    let owned = candidate.metadata()?;
    if (st.uid(), st.gid()) != (owned.uid(), owned.gid()) {
        if unsafe { libc::fchown(candidate.as_raw_fd(), st.uid(), st.gid()) } != 0 {
            return Err(txe("REPLACEMENT_OWNERSHIP"));
        }
    }
    candidate.set_permissions(fs::Permissions::from_mode(st.mode() & 0o7777)).or_tx("SOURCE_ACCESS_CHANGED")?;
    let wanted = acl(original).or_tx("SOURCE_ACCESS_CHANGED")?;
    if acl(candidate).or_tx("SOURCE_ACCESS_CHANGED")? != wanted {
        let fd = candidate.as_raw_fd();
        let key = c"system.posix_acl_access".as_ptr();
        let rc = match &wanted {
            Some(a) => unsafe { libc::fsetxattr(fd, key, a.as_ptr().cast(), a.len(), 0) },
            None => unsafe { libc::fremovexattr(fd, key) },
        };
        if rc != 0 { return Err(txe("SOURCE_ACCESS_CHANGED")); }
    }
    check(original, candidate)
}

pub(super) fn open(path: &str) -> R<File> {
    File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).map_err(TxError::from)
}
