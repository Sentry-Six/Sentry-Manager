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

// Linux encodes POSIX ACL xattrs as a little-endian version followed by
// eight-byte entries. A mask is extended even if all its permissions match.
fn base_acl(file: &File, mode: u32) -> io::Result<bool> {
    let Some(bytes) = acl(file)? else { return Ok(true) };
    if bytes.len() != 28 || bytes[..4] != 2u32.to_le_bytes() { return Ok(false); }
    Ok(bytes[4..].chunks_exact(8).zip([(1u16, 6), (4, 3), (32, 0)]).all(|(e, (tag, shift))| {
        e[..2] == tag.to_le_bytes() && e[2..4] == (((mode >> shift) & 7) as u16).to_le_bytes()
            && e[4..] == u32::MAX.to_le_bytes()
    }))
}

fn uniform(mode: u32) -> bool {
    mode & 0o7000 == 0 && (mode >> 6) & 7 == mode & 7 && (mode >> 3) & 7 == mode & 7
}

fn uniform_access(original: &File, candidate: &File) -> io::Result<bool> {
    let mode = access(&original.metadata()?).2;
    Ok(uniform(mode) && access(&candidate.metadata()?).2 == mode
        && base_acl(original, mode)? && base_acl(candidate, mode)?)
}

pub(super) fn check(original: &File, candidate: &File) -> R<()> {
    let same = || -> io::Result<bool> {
        let (uid, gid, mode) = access(&original.metadata()?);
        let (cu, cg, cm) = access(&candidate.metadata()?);
        if (uid, gid) != (cu, cg) { return uniform_access(original, candidate); }
        Ok(mode == cm && acl(original)? == acl(candidate)?)
    };
    if same().unwrap_or(false) { Ok(()) } else { Err(txe("SOURCE_ACCESS_CHANGED")) }
}

pub(super) fn copy(original: &File, candidate: &File) -> R<()> {
    let st = original.metadata()?;
    let owned = candidate.metadata()?;
    if (st.uid(), st.gid()) != (owned.uid(), owned.gid()) {
        if unsafe { libc::fchown(candidate.as_raw_fd(), st.uid(), st.gid()) } != 0 {
            let mode = st.mode() & 0o7777;
            let owned_mode = owned.mode() & 0o7777;
            if !uniform(mode) || !base_acl(original, mode).unwrap_or(false)
                || !base_acl(candidate, owned_mode).unwrap_or(false) {
                return Err(txe("REPLACEMENT_OWNERSHIP"));
            }
            candidate.set_permissions(fs::Permissions::from_mode(mode)).or_tx("REPLACEMENT_OWNERSHIP")?;
            return if uniform_access(original, candidate).unwrap_or(false) {
                Ok(())
            } else {
                Err(txe("REPLACEMENT_OWNERSHIP"))
            };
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
