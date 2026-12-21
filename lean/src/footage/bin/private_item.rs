use super::*;
use std::fs::File;
use std::os::unix::fs::MetadataExt;

/// Only this freshly created, owner-only namespace admits a plain shfs rename.
/// All destinations are walked from its live directory descriptor.
pub(super) struct PrivateItem {
    dir: File,
    relative: PathBuf,
}

impl PrivateItem {
    pub(super) fn prepare(root: &Path, id: &str) -> io::Result<Option<Self>> {
        let base = root.join(BIN_DIR);
        safe_fs::mkdirp_inside(root, &base)?;
        let relative = Path::new(BIN_DIR).join(id);
        let slot = safe_fs::pinned(root, &root.join(&relative))?;
        if !journal::on_shfs(slot.path.parent().unwrap()) { return Ok(None); }
        let dir = slot.mkdir_private()?;
        Ok(Some(Self { dir, relative }))
    }

    pub(super) fn destination(&self, root: &Path, rel: &str) -> io::Result<safe_fs::Pinned> {
        self.check(root)?;
        let member = Path::new(rel).strip_prefix(&self.relative).map_err(|_| safe_fs::escape(Path::new(rel)))?;
        let base = PathBuf::from(format!("/proc/self/fd/{}", self.dir.as_raw_fd()));
        let target = base.join(member);
        safe_fs::mkdirp_inside(&base, target.parent().unwrap())?;
        safe_fs::pinned(&base, &target)
    }

    pub(super) fn check(&self, root: &Path) -> io::Result<()> {
        let m = self.dir.metadata()?;
        if safe_fs::directory_id(root, &root.join(&self.relative))? != (m.dev(), m.ino()) {
            return Err(io::Error::from_raw_os_error(libc::ESTALE));
        }
        Ok(())
    }
}
