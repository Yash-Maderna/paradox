use anyhow::{Context, Result, ensure};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Storage boundary for a future remote implementation. Values are original bytes.
pub trait BlobStore {
    fn put(&self, hash: &str, bytes: &[u8]) -> Result<u64>;
    fn get(&self, hash: &str) -> Result<Vec<u8>>;
    fn delete(&self, hash: &str) -> Result<()>;
    fn exists(&self, hash: &str) -> Result<bool>;
}

pub struct LocalStore {
    pub root: PathBuf,
    pub size_limit: u64,
}

pub(crate) fn directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "storage directory must be a real directory"
            );
            return Ok(());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    fs::create_dir_all(path)?;
    ensure!(
        !fs::symlink_metadata(path)?.file_type().is_symlink(),
        "storage directory must not be a symlink"
    );
    Ok(())
}

pub(crate) fn reject_link(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) => ensure!(
            !m.file_type().is_symlink(),
            "storage file must not be a symlink"
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    atomic_write_file(path, bytes, true).map(|_| ())
}

/// Windows takes names above 260 characters only in their long form.
fn long(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if path.as_os_str().len() > 160
        && let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(parent) = fs::canonicalize(parent)
    {
        return parent.join(name);
    }
    path.to_path_buf()
}

/// On macOS waiting until the drive itself has written everything is slow. For
/// many files it is enough to hand each over and to wait once at the end.
fn flush(file: &File, _wait: bool) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    if !_wait {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn fsync(file: std::ffi::c_int) -> std::ffi::c_int;
        }
        return if unsafe { fsync(file.as_raw_fd()) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        };
    }
    file.sync_all()
}

fn atomic_write_file(path: &Path, bytes: &[u8], wait: bool) -> Result<File> {
    let parent = path.parent().context("missing parent directory")?;
    directory(parent)?;
    let path = &long(path);
    let parent = path.parent().context("missing parent directory")?;
    reject_link(path)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".pending-")
        .tempfile_in(parent)?;
    if let Ok(metadata) = fs::metadata(path) {
        temp.as_file().set_permissions(metadata.permissions())?;
    }
    let middle = bytes.len() / 2;
    temp.write_all(&bytes[..middle])?;
    crate::fault("during_blob_write");
    temp.write_all(&bytes[middle..])?;
    flush(temp.as_file(), wait)?;
    let file = temp.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    flush(&File::open(parent)?, wait)?;
    Ok(file)
}

/// Swap two files in one step, so a save made at that very moment is not lost.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::ffi::{CString, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    let result = {
        use std::ffi::c_char;
        unsafe extern "C" {
            fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
        }
        unsafe { renamex_np(a.as_ptr(), b.as_ptr(), 2) as i64 }
    };
    #[cfg(target_os = "linux")]
    let result = {
        use std::ffi::c_long;
        unsafe extern "C" {
            fn syscall(number: c_long, ...) -> c_long;
        }
        // renameat2 from the current folder, with RENAME_EXCHANGE.
        let number: c_long = if cfg!(target_arch = "x86_64") {
            316
        } else if cfg!(target_arch = "aarch64") {
            276
        } else {
            return Err(std::io::ErrorKind::Unsupported.into());
        };
        let here: c_int = -100;
        let flags: c_uint = 2;
        unsafe { syscall(number, here, a.as_ptr(), here, b.as_ptr(), flags) as i64 }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn exchange(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

fn plain_bytes(path: &Path) -> Option<Vec<u8>> {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file())
        .then(|| fs::read(path).ok())
        .flatten()
}

/// Write a file that must not exist yet, where it cannot be moved into place.
fn create_new(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            anyhow::bail!(CHANGED)
        }
        Err(error) => return Err(error.into()),
    };
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = mode;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}

const CHANGED: &str = "file changed after its safety loop; rewind stopped";

/// Put a file of the project back, unless somebody saved it in the meantime.
/// `expected` is what it must hold now, `None` when it must not exist.
pub(crate) fn replace_expected(
    path: &Path,
    temp_name: &str,
    bytes: &[u8],
    mode: Option<u32>,
    expected: Option<&[u8]>,
) -> Result<()> {
    let parent = path.parent().context("missing parent directory")?;
    directory(parent)?;
    let path = &long(path);
    let parent = path.parent().context("missing parent directory")?;
    reject_link(path)?;
    let mut temp = tempfile::Builder::new()
        .prefix(temp_name)
        .rand_bytes(0)
        .tempfile_in(parent)?;
    if expected.is_some() {
        temp.as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
    } else if let Some(mode) = mode {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
    }
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    let Some(expected) = expected else {
        if let Err(error) = temp.persist_noclobber(path) {
            ensure!(
                error.error.kind() != std::io::ErrorKind::AlreadyExists,
                CHANGED
            );
            // Some USB sticks and network folders cannot do that in one step.
            create_new(path, bytes, mode)?;
        }
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        return Ok(());
    };
    ensure!(plain_bytes(path).as_deref() == Some(expected), CHANGED);
    crate::fault("during_rewind_replace");
    if exchange(temp.path(), path).is_err() {
        temp.persist(path).map_err(|error| error.error)?;
    } else {
        let mut out = plain_bytes(temp.path());
        // On some disks macOS replaces the file instead of exchanging the two.
        let replaced = fs::symlink_metadata(temp.path())
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        if !replaced && out.as_deref() != Some(expected) {
            // Somebody saved just now. Give their newest version its place back.
            let mut placed = Some(bytes.to_vec());
            loop {
                let back = out;
                if let Err(error) = exchange(temp.path(), path) {
                    let kept = temp.into_temp_path().keep()?;
                    return Err(error).context(format!(
                        "file changed during the rewind; the newer version is in {}",
                        kept.display()
                    ));
                }
                out = plain_bytes(temp.path());
                if out == placed {
                    break;
                }
                placed = back;
            }
            anyhow::bail!(CHANGED);
        }
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

/// Delete a file of the project, unless somebody saved it in the meantime.
pub(crate) fn remove_expected(path: &Path, temp_name: &str, expected: &[u8]) -> Result<()> {
    let parent = path.parent().context("missing parent directory")?;
    let aside = parent.join(temp_name);
    fs::rename(path, &aside)?;
    if plain_bytes(&aside).as_deref() != Some(expected) {
        if fs::symlink_metadata(path).is_err() {
            fs::rename(&aside, path)?;
        }
        anyhow::bail!(CHANGED);
    }
    fs::remove_file(&aside)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

impl LocalStore {
    pub fn new(root: PathBuf, size_limit: u64) -> Result<Self> {
        directory(&root)?;
        Ok(Self { root, size_limit })
    }

    pub fn path(&self, hash: &str) -> Result<PathBuf> {
        ensure!(
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "invalid blob hash"
        );
        let parent = self.root.join(&hash[..2]);
        if parent.exists() {
            reject_link(&parent)?;
        }
        Ok(parent.join(&hash[2..]))
    }
}

impl LocalStore {
    /// Returns once the drive itself has everything that `write` handed to it
    /// without waiting. An error means that none of it counts as kept.
    pub(crate) fn settle(&self) -> Result<()> {
        #[cfg(unix)]
        flush(&File::open(&self.root)?, false)?;
        // A file that really changed, so that nothing can skip the flush. It
        // empties the cache of the whole drive, as Git's batch mode does it.
        #[cfg(target_os = "macos")]
        {
            let mut file = tempfile::Builder::new()
                .prefix(".pending-")
                .tempfile_in(&self.root)?;
            file.write_all(b"flush")?;
            file.as_file().sync_all()?;
        }
        Ok(())
    }

    /// Without `wait`, call `settle` before anything relies on the copy.
    pub(crate) fn write(&self, hash: &str, bytes: &[u8], wait: bool) -> Result<u64> {
        ensure!(
            bytes.len() as u64 <= self.size_limit,
            "blob exceeds file size limit"
        );
        ensure!(
            blake3::hash(bytes).to_hex().as_str() == hash,
            "blob content does not match hash"
        );
        let path = self.path(hash)?;
        reject_link(&path)?;
        // A damaged copy is replaced: the right bytes are at hand.
        let file = if !path.exists() || self.get(hash).is_err() {
            let compressed = zstd::stream::encode_all(bytes, 3)?;
            let file = atomic_write_file(&path, &compressed, wait)?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // NTFS releases the writer's extra allocation reservation on
                // close. Query retained allocation afterwards without asking
                // for file-content access.
                drop(file);
                const FILE_READ_ATTRIBUTES: u32 = 0x80;
                fs::OpenOptions::new()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .open(&path)?
            }
            #[cfg(not(windows))]
            file
        } else {
            let file = File::open(&path)?;
            // It can stem from a run that was ended before it was on the disk.
            #[cfg(unix)]
            {
                flush(&file, wait)?;
                let parent = path.parent().context("missing parent directory")?;
                flush(&File::open(parent)?, wait)?;
            }
            file
        };
        let logical = file.metadata()?.len();
        let allocated = fs2::FileExt::allocated_size(&file)
            .unwrap_or(logical.div_ceil(4096).saturating_mul(4096));
        // Charge at least a block plus a directory allowance per object. Tiny
        // compressed versions must not evade the cap through allocation slack.
        Ok(allocated.max(logical).max(4096).saturating_add(4096))
    }
}

impl BlobStore for LocalStore {
    fn put(&self, hash: &str, bytes: &[u8]) -> Result<u64> {
        self.write(hash, bytes, true)
    }

    fn get(&self, hash: &str) -> Result<Vec<u8>> {
        use std::io::Read;
        let path = self.path(hash)?;
        reject_link(&path)?;
        let mut bytes = Vec::new();
        zstd::stream::read::Decoder::new(File::open(path)?)?
            .take(self.size_limit.saturating_add(1))
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= self.size_limit,
            "blob exceeds file size limit"
        );
        ensure!(
            blake3::hash(&bytes).to_hex().as_str() == hash,
            "stored blob failed integrity verification"
        );
        Ok(bytes)
    }

    fn delete(&self, hash: &str) -> Result<()> {
        let path = self.path(hash)?;
        reject_link(&path)?;
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn exists(&self, hash: &str) -> Result<bool> {
        let path = self.path(hash)?;
        reject_link(&path)?;
        Ok(path.is_file())
    }
}
