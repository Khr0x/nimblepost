use std::ops::Deref;

use crate::http::MAX_RESPONSE_BYTES;

/// Owned HTTP response bytes. On macOS, large desktop responses use
/// anonymous pages that are returned to the OS when the body is dropped.
pub struct ResponseBody {
    storage: Storage,
    #[cfg(target_os = "macos")]
    reclaimable: bool,
}

enum Storage {
    Heap(Vec<u8>),
    #[cfg(target_os = "macos")]
    Mapped(AnonymousBody),
}

impl ResponseBody {
    pub(crate) fn new(expected: usize, reclaimable: bool) -> Self {
        #[cfg(not(target_os = "macos"))]
        let _ = reclaimable;
        let mut body = Self {
            storage: Storage::Heap(Vec::new()),
            #[cfg(target_os = "macos")]
            reclaimable,
        };
        body.reserve(expected);
        body
    }

    fn reserve(&mut self, required: usize) {
        #[cfg(target_os = "macos")]
        let bytes = match &mut self.storage {
            Storage::Heap(bytes) => bytes,
            Storage::Mapped(_) => return,
        };
        #[cfg(not(target_os = "macos"))]
        let Storage::Heap(bytes) = &mut self.storage;

        #[cfg(target_os = "macos")]
        if self.reclaimable && required >= 1024 * 1024 {
            if let Some(mut mapping) = AnonymousBody::new() {
                mapping.append(bytes);
                self.storage = Storage::Mapped(mapping);
                return;
            }
            self.reclaimable = false;
        }
        if required > bytes.capacity() {
            let capacity = bytes
                .capacity()
                .saturating_mul(2)
                .max(required)
                .min(MAX_RESPONSE_BYTES);
            bytes.reserve_exact(capacity - bytes.len());
        }
    }

    pub(crate) fn append(&mut self, chunk: &[u8]) {
        self.reserve(self.len() + chunk.len());
        match &mut self.storage {
            Storage::Heap(bytes) => bytes.extend_from_slice(chunk),
            #[cfg(target_os = "macos")]
            Storage::Mapped(mapping) => mapping.append(chunk),
        }
    }

    pub fn capacity(&self) -> usize {
        match &self.storage {
            Storage::Heap(bytes) => bytes.capacity(),
            #[cfg(target_os = "macos")]
            Storage::Mapped(_) => MAX_RESPONSE_BYTES,
        }
    }

    pub(crate) fn into_vec(self) -> Vec<u8> {
        match self.storage {
            Storage::Heap(bytes) => bytes,
            #[cfg(target_os = "macos")]
            Storage::Mapped(mapping) => mapping.as_slice().to_vec(),
        }
    }
}

impl Deref for ResponseBody {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match &self.storage {
            Storage::Heap(bytes) => bytes,
            #[cfg(target_os = "macos")]
            Storage::Mapped(mapping) => mapping.as_slice(),
        }
    }
}

#[cfg(target_os = "macos")]
struct AnonymousBody {
    address: std::ptr::NonNull<u8>,
    len: usize,
}

// SAFETY: The mapping belongs exclusively to this value. Moving ownership
// across threads cannot invalidate the address or expose a mutable alias.
#[cfg(target_os = "macos")]
unsafe impl Send for AnonymousBody {}

#[cfg(target_os = "macos")]
impl AnonymousBody {
    fn new() -> Option<Self> {
        use rustix::mm::{MapFlags, ProtFlags, mmap_anonymous, munmap};

        // SAFETY: A private anonymous mapping with no requested address
        // reserves a fresh region. Only the written prefix will be accessed.
        let address = unsafe {
            mmap_anonymous(
                std::ptr::null_mut(),
                MAX_RESPONSE_BYTES,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::PRIVATE,
            )
        }
        .ok()?;
        let Some(nonnull) = std::ptr::NonNull::new(address.cast()) else {
            // SAFETY: mmap returned this address for the stated length.
            let _ = unsafe { munmap(address, MAX_RESPONSE_BYTES) };
            return None;
        };
        Some(Self {
            address: nonnull,
            len: 0,
        })
    }

    fn append(&mut self, chunk: &[u8]) {
        assert!(chunk.len() <= MAX_RESPONSE_BYTES - self.len);
        // SAFETY: The private mapping is writable, the ranges do not overlap,
        // and the destination stays within the mapping.
        unsafe {
            self.address
                .as_ptr()
                .add(self.len)
                .copy_from_nonoverlapping(chunk.as_ptr(), chunk.len())
        };
        self.len += chunk.len();
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: len describes the initialized prefix of the live mapping.
        unsafe { std::slice::from_raw_parts(self.address.as_ptr(), self.len) }
    }
}

#[cfg(target_os = "macos")]
impl Drop for AnonymousBody {
    fn drop(&mut self) {
        // SAFETY: The address and length are from mmap; no borrow survives Drop.
        let _ = unsafe { rustix::mm::munmap(self.address.as_ptr().cast(), MAX_RESPONSE_BYTES) };
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::{MAX_RESPONSE_BYTES, ResponseBody, Storage};

    #[test]
    fn chunked_body_crosses_into_mapped_storage_without_changing_bytes() {
        let mut body = ResponseBody::new(0, true);
        let prefix = vec![11; 512 * 1024];
        body.append(&prefix);
        assert!(matches!(body.storage, Storage::Heap(_)));
        let rest = vec![29; MAX_RESPONSE_BYTES - prefix.len()];
        body.append(&rest);
        assert!(matches!(body.storage, Storage::Mapped(_)));
        assert_eq!(body.capacity(), MAX_RESPONSE_BYTES);
        assert_eq!(&body[..prefix.len()], prefix);
        assert_eq!(&body[prefix.len()..], rest);
        assert!(matches!(
            ResponseBody::new(MAX_RESPONSE_BYTES, false).storage,
            Storage::Heap(_)
        ));
    }
}
