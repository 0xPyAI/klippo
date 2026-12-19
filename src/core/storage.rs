use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// Direct file storage allocator for zero-concatenation parallel offset writes.
#[derive(Clone)]
pub struct DirectStorage {
    file_path: PathBuf,
    /// Writers share the lock, so the connections do not wait for each other.
    /// Open, resize and close take it alone.
    file: Arc<RwLock<Option<File>>>,
    total_size: Option<u64>,
}

impl DirectStorage {
    pub fn new<P: AsRef<Path>>(file_path: P, total_size: Option<u64>) -> Self {
        Self {
            file_path: file_path.as_ref().to_path_buf(),
            file: Arc::new(RwLock::new(None)),
            total_size,
        }
    }

    /// Opens the file without discarding existing data (resume-friendly).
    pub fn open(&self) -> io::Result<()> {
        self.open_with(false)
    }

    /// Opens the file; `truncate` discards stale data from an earlier attempt.
    /// The full length is allocated at once. This is correct for one writer
    /// that goes from the start to the end.
    pub fn open_with(&self, truncate: bool) -> io::Result<()> {
        self.open_inner(truncate, false)
    }

    /// As `open_with`, for connections that write at different offsets at the
    /// same time.
    ///
    /// NTFS fills a file with zeros up to the first byte that is written. In a
    /// file of full length, the first write of the last connection thus stops
    /// all writes until the fill is done: 27 seconds for a 4 GiB file on an
    /// NVMe disk. A sparse file has no such fill. A sparse file also reserves
    /// no space, so this function examines the free space instead, and a full
    /// disk still fails before the download starts.
    pub fn open_for_parallel(&self, truncate: bool) -> io::Result<()> {
        self.open_inner(truncate, true)
    }

    fn open_inner(&self, truncate: bool, parallel: bool) -> io::Result<()> {
        let mut lock = self.file.write().unwrap();
        if lock.is_some() {
            return Ok(());
        }

        if let Some(parent) = self.file_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(truncate)
            .open(&self.file_path)?;

        // Give the file its full length if the total size is known, so a full disk fails early
        if let Some(size) = self.total_size {
            if size > 0 {
                #[cfg(windows)]
                if parallel && sparse::set(&file, true) {
                    sparse::check_space(&file, &self.file_path, size)?;
                }
                #[cfg(not(windows))]
                let _ = parallel;
                file.set_len(size)?;
            }
        }

        *lock = Some(file);
        Ok(())
    }

    pub fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }

        let lock = self.file.read().unwrap();
        match *lock {
            Some(ref file) => {
                write_all_at(file, offset, data)?;
                Ok(data.len())
            }
            None => Err(io::Error::new(io::ErrorKind::NotConnected, "storage file is not open")),
        }
    }

    pub fn flush(&self) -> io::Result<()> {
        let lock = self.file.read().unwrap();
        if let Some(ref file) = *lock {
            file.sync_data()?;
        }
        Ok(())
    }

    pub fn close(&self) {
        let mut lock = self.file.write().unwrap();
        *lock = None;
    }

    pub fn truncate_to(&self, size: u64) -> io::Result<()> {
        let lock = self.file.write().unwrap();
        if let Some(ref file) = *lock {
            file.set_len(size)?;
        }
        Ok(())
    }

    /// Makes a complete file a normal file again (see `open_for_parallel`).
    /// Call it after `flush`: then it takes some milliseconds. Before a flush
    /// it writes all the data that is not yet on the disk.
    pub fn clear_sparse(&self) {
        #[cfg(windows)]
        if let Some(ref file) = *self.file.read().unwrap() {
            sparse::set(file, false);
        }
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }
}

#[cfg(windows)]
fn write_all_at(file: &File, mut offset: u64, mut data: &[u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !data.is_empty() {
        let n = file.seek_write(data, offset)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "failed to write to file"));
        }
        data = &data[n..];
        offset += n as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn write_all_at(file: &File, offset: u64, data: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.write_all_at(data, offset)
}

/// Sparse files and free space on Windows.
#[cfg(windows)]
pub(crate) mod sparse {
    use std::fs::File;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::ERROR_DISK_FULL;
    use windows_sys::Win32::Storage::FileSystem::{
        FileStandardInfo, GetDiskFreeSpaceExW, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
    };
    use windows_sys::Win32::System::Ioctl::{FILE_SET_SPARSE_BUFFER, FSCTL_SET_SPARSE};
    use windows_sys::Win32::System::IO::DeviceIoControl;

    /// Sets or removes the sparse mark of the file. False when the file
    /// system has no sparse files (FAT32, exFAT, some network folders).
    pub fn set(file: &File, sparse: bool) -> bool {
        let buffer = FILE_SET_SPARSE_BUFFER { SetSparse: sparse as u8 };
        let mut returned = 0u32;
        // SAFETY: the handle stays open during the call, and the input buffer
        // is valid for the length that is given.
        unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_SET_SPARSE,
                (&buffer as *const FILE_SET_SPARSE_BUFFER).cast(),
                size_of::<FILE_SET_SPARSE_BUFFER>() as u32,
                null_mut(),
                0,
                &mut returned,
                null_mut(),
            ) != 0
        }
    }

    /// The bytes that the file occupies on the disk.
    pub fn allocated(file: &File) -> Option<u64> {
        // SAFETY: FILE_STANDARD_INFO is plain data, and the buffer is valid
        // for the length that is given.
        let mut info: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStandardInfo,
                (&mut info as *mut FILE_STANDARD_INFO).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )
        };
        (ok != 0).then(|| info.AllocationSize.max(0) as u64)
    }

    /// The free bytes that the user can use on the volume of `dir`.
    pub fn free_space(dir: &Path) -> Option<u64> {
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        // SAFETY: `wide` ends with a zero and `free` is a valid output.
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, null_mut(), null_mut()) };
        (ok != 0).then_some(free)
    }

    /// Fails as a full disk does when the volume cannot hold the part of the
    /// file that is not yet on the disk. No answer from Windows is no failure.
    pub fn check_space(file: &File, path: &Path, total: u64) -> io::Result<()> {
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let (Some(free), Some(have)) = (free_space(dir), allocated(file)) else { return Ok(()) };
        if total.saturating_sub(have) > free {
            return Err(io::Error::from_raw_os_error(ERROR_DISK_FULL as i32));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    /// True when the volume of `dir` has sparse files (NTFS and ReFS have, FAT32 and exFAT do not).
    fn volume_has_sparse_files(dir: &Path) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
        const FILE_SUPPORTS_SPARSE_FILES: u32 = 0x40;
        let probe = File::create(dir.join("volume-probe")).unwrap();
        let mut flags = 0u32;
        // SAFETY: the handle is open, `flags` is a valid output and the other outputs are not asked for.
        let ok = unsafe {
            GetVolumeInformationByHandleW(probe.as_raw_handle(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), &mut flags, std::ptr::null_mut(), 0)
        };
        ok != 0 && flags & FILE_SUPPORTS_SPARSE_FILES != 0
    }

    #[test]
    fn offset_writes_in_any_order_give_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        for parallel in [false, true] {
            let path = dir.path().join(format!("file-{}.bin", parallel));
            let storage = DirectStorage::new(&path, Some(300_000));
            if parallel {
                storage.open_for_parallel(true).unwrap();
            } else {
                storage.open_with(true).unwrap();
            }
            // The last part first, as the last connection of a download does.
            assert_eq!(storage.write_at(200_000, &[3u8; 100_000]).unwrap(), 100_000);
            storage.write_at(0, &[1u8; 100_000]).unwrap();
            storage.write_at(100_000, &[2u8; 100_000]).unwrap();
            storage.flush().unwrap();
            storage.clear_sparse();
            storage.close();
            assert!(storage.write_at(0, b"x").is_err(), "a closed file takes no data");

            let data = std::fs::read(&path).unwrap();
            assert_eq!(data.len(), 300_000);
            assert!(data[..100_000].iter().all(|b| *b == 1));
            assert!(data[100_000..200_000].iter().all(|b| *b == 2));
            assert!(data[200_000..].iter().all(|b| *b == 3));
        }
    }

    #[test]
    fn open_keeps_the_data_of_a_paused_download() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("paused.bin");
        let storage = DirectStorage::new(&path, Some(8192));
        storage.open_for_parallel(true).unwrap();
        storage.write_at(4096, &[5u8; 4096]).unwrap();
        storage.close();

        let again = DirectStorage::new(&path, Some(8192));
        again.open_for_parallel(false).unwrap();
        again.write_at(0, &[4u8; 4096]).unwrap();
        again.close();
        let data = std::fs::read(&path).unwrap();
        assert!(data[..4096].iter().all(|b| *b == 4) && data[4096..].iter().all(|b| *b == 5));
    }

    #[cfg(windows)]
    #[test]
    fn parallel_file_is_sparse_during_the_download_and_normal_after_it() {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
        const MIB: u64 = 1024 * 1024;
        let is_sparse = |p: &Path| std::fs::metadata(p).unwrap().file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0;
        let on_disk = |p: &Path| sparse::allocated(&File::open(p).unwrap()).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.bin");
        let size = 16 * MIB;
        let storage = DirectStorage::new(&path, Some(size));
        storage.open_for_parallel(true).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        if !volume_has_sparse_files(dir.path()) {
            return; // FAT32 or exFAT: the file is allocated at once, as for one connection.
        }
        assert!(is_sparse(&path));
        // The last connection writes first: no fill of the 15 MiB before its offset.
        storage.write_at(size - MIB, &vec![7u8; MIB as usize]).unwrap();
        assert!(on_disk(&path) < size / 2, "only the written part is on the disk");
        storage.close();

        // The paused download is opened again: the file stays sparse and keeps its data.
        storage.open_for_parallel(false).unwrap();
        assert!(is_sparse(&path));
        storage.write_at(0, &vec![6u8; (size - MIB) as usize]).unwrap();
        storage.flush().unwrap();
        storage.clear_sparse();
        storage.close();
        assert!(!is_sparse(&path), "the complete file is a normal file");
        assert!(on_disk(&path) >= size);
        let data = std::fs::read(&path).unwrap();
        let split = (size - MIB) as usize;
        assert!(data.len() as u64 == size && data[..split].iter().all(|b| *b == 6) && data[split..].iter().all(|b| *b == 7));

        // One writer from start to end keeps the full allocation.
        let plain = dir.path().join("plain.bin");
        let storage = DirectStorage::new(&plain, Some(MIB));
        storage.open_with(true).unwrap();
        assert!(!is_sparse(&plain) && on_disk(&plain) >= MIB);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_larger_than_the_free_space_is_refused_at_open() {
        let dir = tempfile::tempdir().unwrap();
        if !volume_has_sparse_files(dir.path()) {
            return;
        }
        let free = sparse::free_space(dir.path()).unwrap();
        let path = dir.path().join("too-large.bin");
        let storage = DirectStorage::new(&path, Some(free + (1 << 30)));
        let error = storage.open_for_parallel(true).expect_err("the disk cannot hold this file");
        assert_eq!(error.raw_os_error(), Some(112), "the same error as a full disk");
        assert!(storage.write_at(0, b"x").is_err(), "the file is not open after the failure");
    }
}
