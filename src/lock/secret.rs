//! A password in memory: it never goes to the disk or into a core dump, and is wiped.

use std::{ptr, slice};

/// Longer ones are cut off by PAM too (`PAM_MAX_RESP_SIZE` is 512).
const MOST: usize = 512;
const PAGE: usize = 16384;

/// It has pages of its own, which never move, so no copy stays behind as it grows.
pub struct Secret {
    at: *mut u8,
    len: usize,
}

// SAFETY: nothing else has the pointer.
unsafe impl Send for Secret {}

impl Secret {
    pub fn new() -> Self {
        // SAFETY: new pages, used only here and given back in `drop`.
        let at = unsafe {
            libc::mmap(
                ptr::null_mut(),
                PAGE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert!(at != libc::MAP_FAILED, "no memory for a password");
        // SAFETY: the pages from above.
        unsafe {
            if libc::mlock(at, PAGE) != 0 {
                eprintln!("the password could be swapped out: mlock is not allowed");
            }
            libc::madvise(at, PAGE, libc::MADV_DONTDUMP);
            // A process that is forked from this one gets zeros.
            libc::madvise(at, PAGE, libc::MADV_WIPEONFORK);
        }
        Self {
            at: at.cast(),
            len: 0,
        }
    }

    pub fn copy(&self) -> Self {
        let mut copy = Self::new();
        copy.push(self.bytes());
        copy
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: `len` bytes were written.
        unsafe { slice::from_raw_parts(self.at, self.len) }
    }

    pub fn text(&self) -> &str {
        std::str::from_utf8(self.bytes()).unwrap_or_default()
    }

    pub fn letters(&self) -> usize {
        self.text().chars().count()
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// `false` if there is no room.
    pub fn push(&mut self, bytes: &[u8]) -> bool {
        if self.len + bytes.len() > MOST {
            return false;
        }
        // SAFETY: it fits, as MOST is less than PAGE.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), self.at.add(self.len), bytes.len()) };
        self.len += bytes.len();
        true
    }

    /// Takes the last letter away.
    pub fn pop(&mut self) {
        let last = self.text().chars().next_back().map_or(0, char::len_utf8);
        self.cut(self.len - last);
    }

    pub fn clear(&mut self) {
        self.cut(0);
    }

    fn cut(&mut self, len: usize) {
        // SAFETY: all of it was written before.
        wipe(unsafe { slice::from_raw_parts_mut(self.at, self.len) }, len);
        self.len = len;
    }

    /// Reads to the end. More than a password can have is an error.
    pub fn read(&mut self, mut from: impl std::io::Read) -> std::io::Result<()> {
        loop {
            // SAFETY: the pages are zeroed from the start and larger than MOST.
            let room =
                unsafe { slice::from_raw_parts_mut(self.at.add(self.len), MOST + 1 - self.len) };
            match from.read(room)? {
                0 => return Ok(()),
                n => self.len += n,
            }
            if self.len > MOST {
                self.clear();
                return Err(std::io::ErrorKind::InvalidData.into());
            }
        }
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.clear();
        // SAFETY: from mmap in `new`.
        unsafe { libc::munmap(self.at.cast(), PAGE) };
    }
}

/// Zeros after `from`, which the compiler may not leave out.
pub fn wipe(bytes: &mut [u8], from: usize) {
    for b in &mut bytes[from..] {
        // SAFETY: a valid place.
        unsafe { ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_come_and_go() {
        let mut s = Secret::new();
        assert!(s.push("aé".as_bytes()) && s.push("س".as_bytes()));
        assert_eq!(s.letters(), 3);
        s.pop();
        assert_eq!(s.bytes(), "aé".as_bytes());
        s.pop();
        s.pop();
        s.pop();
        assert!(s.is_empty());
    }

    #[test]
    fn nothing_is_left() {
        let mut s = Secret::new();
        s.push(b"hunter2");
        s.pop();
        s.clear();
        // SAFETY: the pages are there as long as `s`.
        let all = unsafe { slice::from_raw_parts(s.at, PAGE) };
        assert!(all.iter().all(|b| *b == 0));
    }

    #[test]
    fn has_an_end() {
        let mut s = Secret::new();
        assert!(s.push(&[b'a'; MOST]));
        assert!(!s.push(b"b"));
        assert_eq!(s.letters(), MOST);
        s.clear();
        assert!(s.read(&[b'a'; MOST + 1][..]).is_err());
        assert!(s.is_empty());
        s.read(&b"abc"[..]).unwrap();
        assert_eq!(s.bytes(), b"abc");
    }
}
