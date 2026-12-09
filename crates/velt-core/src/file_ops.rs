//! Exclusive staging and atomic replacement shared with the standalone installer.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::PCWSTR;

pub(crate) fn random_name() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    // SAFETY: the OS RNG writes only within bytes; no algorithm handle is needed with this flag.
    unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
        .ok()
        .map_err(io::Error::other)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) fn reject_reparse_path(path: &Path) -> io::Result<()> {
    for part in path.ancestors() {
        if part.as_os_str().is_empty() {
            continue;
        }
        let metadata = fs::symlink_metadata(part)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(io::Error::other("不支持链接或重解析点路径"));
        }
    }
    Ok(())
}

pub(crate) struct StagingDir {
    pub path: PathBuf,
    _lock: File,
}

impl StagingDir {
    pub fn create(parent: &Path) -> io::Result<Self> {
        reject_reparse_path(parent)?;
        let path = parent.join(format!("Velt-{}", random_name()?));
        fs::create_dir(&path)?;
        Self::open(&path)
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        reject_reparse_path(path)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)?;
        if lock.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(io::Error::other("不支持链接或重解析点路径"));
        }
        Ok(Self {
            path: path.to_owned(),
            _lock: lock,
        })
    }
}

pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("缺少目标目录"))?;
    let staging = StagingDir::create(parent)?;
    let temp = staging.path.join("replacement");
    let result = (|| {
        write_new(&temp, bytes)?;
        if path.try_exists()? {
            reject_reparse_path(path)?;
        }
        move_file(&temp, path, true)
    })();
    let dir = staging.path.clone();
    drop(staging);
    let _ = fs::remove_file(temp);
    let _ = fs::remove_dir(dir);
    result
}

pub(crate) fn move_file(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    let flags = if replace {
        MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING
    } else {
        MOVEFILE_WRITE_THROUGH
    };
    // SAFETY: both path buffers are NUL-terminated and remain live during the call.
    unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), flags) }
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_is_exclusive_and_atomic_write_preserves_old_file_on_failure() -> io::Result<()> {
        let staging = StagingDir::create(&std::env::temp_dir())?;
        let other = StagingDir::create(&std::env::temp_dir())?;
        assert_ne!(staging.path, other.path);
        let target = staging.path.join("test.bin");
        write_new(&target, b"old")?;
        assert!(write_new(&target, b"truncated").is_err());
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&target)?;
        assert!(atomic_write(&target, b"new").is_err());
        assert_eq!(fs::read(&target)?, b"old");
        drop(held);
        atomic_write(&target, b"new")?;
        assert_eq!(fs::read(&target)?, b"new");
        let (first, second) = (staging.path.clone(), other.path.clone());
        drop((staging, other));
        fs::remove_dir_all(first)?;
        fs::remove_dir(second)?;
        Ok(())
    }
}
