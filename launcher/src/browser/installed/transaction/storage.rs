//! Same-volume, no-replace moves. Refuse links at the transaction root and in all
//! managed package slots. Never truncate, replace or unlink the lock file.
use std::fs::{self, File};
use std::io;
use std::path::Path;

fn metadata(path: &Path) -> io::Result<fs::Metadata> {
    let meta = path.symlink_metadata()?;
    if meta.is_symlink() || (!meta.is_file() && !meta.is_dir()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(meta)
}

pub(in crate::browser) fn exists(path: &Path) -> io::Result<bool> {
    match metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(in crate::browser) fn directory(path: &Path) -> io::Result<()> {
    super::require(metadata(path)?.is_dir())
}

pub(super) fn read(path: &Path) -> io::Result<Vec<u8>> {
    super::require(metadata(path)?.is_file())?;
    fs::read(path)
}

pub(super) fn lock(path: &Path) -> io::Result<File> {
    if exists(path)? {
        super::require(metadata(path)?.is_file())?;
    }
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let lock = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    lock.try_lock()?;
    Ok(lock)
}

pub(super) fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(test)]
    super::tests::checkpoint()?;
    Ok(())
}

pub(super) fn sync_tree(path: &Path) -> io::Result<()> {
    if metadata(path)?.is_file() {
        File::options().write(true).open(path)?.sync_all()?;
        #[cfg(test)]
        super::tests::checkpoint()?;
        return Ok(());
    }
    for child in fs::read_dir(path)? {
        sync_tree(&child?.path())?;
    }
    sync_dir(path)
}

pub(in crate::browser) fn move_into_empty(from: &Path, to: &Path) -> io::Result<()> {
    metadata(from)?;
    if exists(to)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    rename(from, to)?;
    #[cfg(test)]
    super::tests::checkpoint()?;
    Ok(())
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let from = CString::new(from.as_os_str().as_bytes())?;
        let to = CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: both zero-terminated paths live throughout the call.
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(target_os = "macos")]
        let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (from, to) = (wide(from), wide(to));
        // SAFETY: both paths are zero-terminated and live for the duration of the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    Err(io::ErrorKind::Unsupported.into())
}
