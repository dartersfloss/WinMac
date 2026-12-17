//! Whole-buffer zlib decompression backed by vendored libdeflate 1.27 (Eric Biggers, MIT),
//! behind a small safe wrapper: one decompressor per thread.

use std::ffi::c_void;
use std::mem::MaybeUninit;

unsafe extern "C" {
    fn libdeflate_alloc_decompressor() -> *mut c_void;
    fn libdeflate_free_decompressor(d: *mut c_void);
    fn libdeflate_zlib_decompress_ex(
        d: *mut c_void,
        input: *const c_void,
        in_nbytes: usize,
        out: *mut c_void,
        out_nbytes_avail: usize,
        actual_in_nbytes_ret: *mut usize,
        actual_out_nbytes_ret: *mut usize,
    ) -> i32;
}

/// Decompression status (`enum libdeflate_result`): 1 bad data, 2 short output, 3 insufficient space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error(pub i32);

/// A libdeflate decompressor (a few KiB of scratch tables); not shared between threads.
pub struct Decompressor(*mut c_void);

impl Decompressor {
    pub fn new() -> Option<Decompressor> {
        // SAFETY: allocates a fresh decompressor instance; returns null on OOM.
        let d = unsafe { libdeflate_alloc_decompressor() };
        (!d.is_null()).then_some(Decompressor(d))
    }

    /// Decompresses the RFC 1950 zlib stream at the start of `input` into `out`, returning the
    /// number of bytes written and verifying the Adler-32 trailer. Trailing bytes after the stream
    /// in `input` are ignored.
    pub fn zlib(&mut self, input: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        // SAFETY: MaybeUninit<u8> has the same layout as u8; the decoder only writes bytes.
        let out = unsafe { std::slice::from_raw_parts_mut(out.as_mut_ptr().cast(), out.len()) };
        self.zlib_uninit(input, out)
    }

    /// Like [`Self::zlib`], accepting uninitialized output storage. Only `Ok(n)` guarantees that
    /// the first `n` bytes are initialized and checksum-verified.
    pub fn zlib_uninit(
        &mut self,
        input: &[u8],
        out: &mut [MaybeUninit<u8>],
    ) -> Result<usize, Error> {
        let (mut used, mut written) = (0usize, 0usize);
        // SAFETY: `self.0` is live, `input` is readable for `input.len()`, and `out` is uniquely
        // writable for `out.len()` bytes.
        let r = unsafe {
            libdeflate_zlib_decompress_ex(
                self.0,
                input.as_ptr().cast(),
                input.len(),
                out.as_mut_ptr().cast(),
                out.len(),
                &mut used,
                &mut written,
            )
        };
        if r == 0 {
            Ok(written)
        } else {
            Err(Error(r))
        }
    }
}

impl Drop for Decompressor {
    fn drop(&mut self) {
        // SAFETY: frees the decompressor owned by this wrapper.
        unsafe { libdeflate_free_decompressor(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `zlib.compress(b"hello hello hello hello")` followed by three trailing bytes.
    const HELLO: [u8; 19] = [
        0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x27, 0x01, 0x68, 0x03, 0x08,
        0xb1, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn zlib_uninit_matches_zlib_and_leaves_len_zero_on_error() {
        let mut d = Decompressor::new().unwrap();
        let mut bad = HELLO;
        bad[15] ^= 1;
        let len = b"hello hello hello hello".len();
        for (input, size, expected) in [
            (&HELLO[..], len, Ok(len)),
            (&HELLO[..16], 32, Ok(len)),
            (&HELLO[..15], 32, Err(Error(1))),
            (&HELLO[..], len - 1, Err(Error(3))),
            (&bad[..], 32, Err(Error(1))),
        ] {
            let mut initialized = vec![0; size];
            assert_eq!(d.zlib(input, &mut initialized), expected);
            let mut data = Vec::<u8>::with_capacity(size);
            let result = d.zlib_uninit(input, &mut data.spare_capacity_mut()[..size]);
            assert_eq!(result, expected);
            if let Ok(n) = result {
                assert!(n <= size);
                // SAFETY: zlib_uninit initialized this prefix on success.
                unsafe { data.set_len(n) };
                assert_eq!(data, initialized[..n]);
            } else {
                assert!(data.is_empty());
            }
        }
    }

    #[test]
    fn zlib_stream_and_its_errors() {
        let text = b"hello hello hello hello";
        let stream = &HELLO[..16];
        let mut d = Decompressor::new().unwrap();
        let mut out = [0xaau8; 32];
        assert_eq!(d.zlib(stream, &mut out), Ok(text.len()));
        assert_eq!(&out[..text.len()], text);

        out.fill(0xaa);
        assert_eq!(d.zlib(&HELLO, &mut out[..text.len()]), Ok(text.len()));
        assert_eq!(&out[..text.len()], text);
        assert!(out[text.len()..].iter().all(|&b| b == 0xaa));

        assert_eq!(d.zlib(stream, &mut out[..text.len() - 1]), Err(Error(3)));
        assert_eq!(d.zlib(stream, &mut []), Err(Error(3)));
        assert_eq!(d.zlib(&stream[..15], &mut out), Err(Error(1)));
        assert_eq!(d.zlib(&stream[..5], &mut out), Err(Error(1)));
        let mut wrong = HELLO;
        wrong[15] ^= 1;
        assert_eq!(d.zlib(&wrong, &mut out), Err(Error(1)));
        assert_eq!(d.zlib(&[], &mut out), Err(Error(1)));
        assert_eq!(d.zlib(&[0; 16], &mut out), Err(Error(1)));

        out.fill(0xaa);
        assert_eq!(d.zlib(stream, &mut out), Ok(text.len()));
        assert_eq!(&out[..text.len()], text);
    }
}
