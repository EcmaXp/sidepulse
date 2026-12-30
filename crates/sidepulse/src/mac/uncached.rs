use std::fs::File;
use std::io;
use std::num::NonZeroUsize;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::slice;

use sidepulse_device::read2me::{BLOCK_BYTES, CONTROL_BLOCKS, ControlFile};

struct PageBuffer {
    start: NonNull<u8>,
    size: NonZeroUsize,
}

impl PageBuffer {
    fn new() -> io::Result<Self> {
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        let size = usize::try_from(size)
            .ok()
            .and_then(NonZeroUsize::new)
            .filter(|size| size.get() >= BLOCK_BYTES)
            .ok_or(io::ErrorKind::Unsupported)?;
        let mut start = ptr::null_mut();
        let error = unsafe { libc::posix_memalign(&raw mut start, size.get(), size.get()) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        let start = NonNull::new(start.cast()).ok_or(io::ErrorKind::OutOfMemory)?;
        Ok(Self { start, size })
    }
}

impl Drop for PageBuffer {
    fn drop(&mut self) {
        unsafe { libc::free(self.start.as_ptr().cast()) };
    }
}

pub struct UncachedFile {
    file: File,
    buffer: PageBuffer,
}

fn checked(result: libc::c_int) -> io::Result<()> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl UncachedFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        unsafe {
            checked(libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1))?;
            checked(libc::fcntl(file.as_raw_fd(), libc::F_RDAHEAD, 0))?;
        }
        Ok(Self {
            file,
            buffer: PageBuffer::new()?,
        })
    }

    pub fn control_file(path: &Path) -> io::Result<Self> {
        let opened = Self::open(path)?;
        if opened.file.metadata()?.len() != (CONTROL_BLOCKS * BLOCK_BYTES) as u64 {
            return Err(io::Error::other("unexpected size of the control file"));
        }
        Ok(opened)
    }

    fn drop_cached_pages(&self) -> io::Result<()> {
        let size = usize::try_from(self.file.metadata()?.len()).map_err(io::Error::other)?;
        if size == 0 {
            return Ok(());
        }
        unsafe {
            let mapping = libc::mmap(
                ptr::null_mut(),
                size,
                libc::PROT_READ,
                libc::MAP_SHARED,
                self.file.as_raw_fd(),
                0,
            );
            if mapping == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            let dropped = checked(libc::msync(mapping, size, libc::MS_INVALIDATE));
            checked(libc::munmap(mapping, size))?;
            dropped
        }
    }

    fn read_at(&mut self, offset: usize) -> io::Result<&[u8]> {
        let offset = libc::off_t::try_from(offset).map_err(io::Error::other)?;
        debug_assert!(self.buffer.size.get() >= BLOCK_BYTES);
        let start = self.buffer.start.as_ptr();
        let count =
            unsafe { libc::pread(self.file.as_raw_fd(), start.cast(), BLOCK_BYTES, offset) };
        let count = usize::try_from(count).map_err(|_| io::Error::last_os_error())?;
        Ok(unsafe { slice::from_raw_parts(start, count) })
    }

    pub fn read_start(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        self.drop_cached_pages()?;
        let mut data = Vec::new();
        for offset in (0..limit).step_by(BLOCK_BYTES) {
            let block = self.read_at(offset)?;
            data.extend(block);
            if block.len() < BLOCK_BYTES {
                break;
            }
        }
        data.truncate(limit);
        Ok(data)
    }
}

impl ControlFile for UncachedFile {
    fn read_block(&mut self, block: usize) -> io::Result<Vec<u8>> {
        self.drop_cached_pages()?;
        let data = self.read_at(block * BLOCK_BYTES)?;
        if data.len() == BLOCK_BYTES {
            Ok(data.to_vec())
        } else {
            Err(io::Error::other("short control-file read"))
        }
    }
}
