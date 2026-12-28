use crate::Result;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(crate) fn root() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|h| h.join(".local/state")))
        .map(|p| p.join("meshbus-labdock"))
}

pub(crate) fn write_private(dir: &Path, file: &str, bytes: &[u8]) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let tmp = dir.join(format!(".{file}-{}", uuid::Uuid::new_v4()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| -> std::io::Result<()> {
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, dir.join(file))?;
        fs::File::open(dir)?.sync_all()
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(tmp);
        return Err(e.into());
    }
    Ok(())
}

pub(crate) struct Directory {
    path: PathBuf,
    lock: fs::File,
}

impl Directory {
    pub(crate) fn intact(&self) -> bool {
        use std::os::unix::fs::MetadataExt;
        let Ok(dir) = self.path.symlink_metadata() else {
            return false;
        };
        let Ok(current) = self.path.join("service.lock").symlink_metadata() else {
            return false;
        };
        let Ok(held) = self.lock.metadata() else {
            return false;
        };
        use std::os::fd::AsRawFd;
        let mut space = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::fstatvfs(self.lock.as_raw_fd(), space.as_mut_ptr()) } != 0 {
            return false;
        }
        let space = unsafe { space.assume_init() };
        space.f_flag & libc::ST_RDONLY == 0
            && space.f_bavail > 0
            && dir.is_dir()
            && dir.uid() == unsafe { libc::geteuid() }
            && dir.mode() & 0o077 == 0
            && current.is_file()
            && current.nlink() == 1
            && current.dev() == held.dev()
            && current.ino() == held.ino()
            && dir.mode() & 0o200 != 0
    }

    pub(crate) fn lock(path: &Path) -> Result<Self> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
        if !path.try_exists()? {
            fs::DirBuilder::new().mode(0o700).create(path)?;
        }
        let meta = path.symlink_metadata()?;
        if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
            return Err("private state directory required".into());
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600)
            .open(path.join("service.lock"))?;
        if !lock.metadata()?.is_file() {
            return Err("invalid service lock".into());
        }
        lock.try_lock()
            .map_err(|_| "busy: service state already in use")?;
        let guard = Self {
            path: path.to_owned(),
            lock,
        };
        if !guard.intact() {
            return Err("invalid state lock or directory".into());
        }
        Ok(guard)
    }
}
