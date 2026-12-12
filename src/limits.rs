use std::io::{self, Read};

use crate::error::UnveilError;

/// Resource caps enforced during extraction to guard against huge files and zip bombs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractLimits {
    pub max_rows: usize,
    pub max_cols: usize,
    pub max_bytes: usize,
    pub max_entries: usize,
    pub max_pages: usize,
    pub max_image_pixels: u64,
    pub max_decompress_bytes: u64,
    pub max_hash_bytes: u64,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        Self {
            max_rows: 1_000,
            max_cols: 128,
            max_bytes: 512 * 1024,        // 512 KiB canonical text cap
            max_entries: 10_000,          // Archive entry cap
            max_pages: 200,               // PDF page cap
            max_image_pixels: 16_777_216, // 16 MP cap for pixel decode
            max_decompress_bytes: 64 * 1024 * 1024, // 64 MiB cumulative zip/tar decompression cap
            max_hash_bytes: 16 * 1024 * 1024, // 16 MiB per archive entry SHA-256 cap
        }
    }
}

/// Wrapper around any `Read` that enforces a cumulative byte budget across reads
/// to protect against decompression bombs (ZIP bombs / gzip bombs).
pub struct BudgetedReader<R> {
    inner: R,
    remaining: u64,
    total_read: u64,
    exceeded: bool,
}

impl<R: Read> BudgetedReader<R> {
    #[must_use]
    pub fn new(inner: R, max_bytes: u64) -> Self {
        Self {
            inner,
            remaining: max_bytes,
            total_read: 0,
            exceeded: false,
        }
    }

    #[must_use]
    pub fn total_read(&self) -> u64 {
        self.total_read
    }

    #[must_use]
    pub fn exceeded(&self) -> bool {
        self.exceeded
    }

    /// Reads all bytes up to the budget, returning `UnveilError::LimitExceeded`
    /// if the underlying stream attempts to yield more than `max_bytes`.
    pub fn read_to_end_strict(&mut self) -> Result<Vec<u8>, UnveilError> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = self.inner.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            let n_u64 = n as u64;
            if n_u64 > self.remaining {
                self.exceeded = true;
                return Err(UnveilError::LimitExceeded {
                    limit: "max_decompress_bytes",
                    detail: format!(
                        "decompressed stream exceeded budget of {} bytes",
                        self.total_read + self.remaining
                    ),
                });
            }
            self.remaining -= n_u64;
            self.total_read += n_u64;
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok(buf)
    }
}

impl<R: Read> Read for BudgetedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            let mut probe = [0u8; 1];
            if self.inner.read(&mut probe)? > 0 {
                self.exceeded = true;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "decompression byte budget exceeded",
                ));
            }
            return Ok(0);
        }

        let cap = (buf.len() as u64).min(self.remaining) as usize;
        let n = self.inner.read(&mut buf[..cap])?;
        self.remaining -= n as u64;
        self.total_read += n as u64;
        Ok(n)
    }
}

/// Shared byte budget tracker for multi-entry archive scans.
#[derive(Debug, Clone)]
pub struct SharedByteBudget {
    remaining: u64,
    limit: u64,
}

impl SharedByteBudget {
    #[must_use]
    pub fn new(limit: u64) -> Self {
        Self {
            remaining: limit,
            limit,
        }
    }

    #[must_use]
    pub fn remaining(&self) -> u64 {
        self.remaining
    }

    pub fn consume(&mut self, bytes: u64) -> Result<(), UnveilError> {
        if bytes > self.remaining {
            self.remaining = 0;
            return Err(UnveilError::LimitExceeded {
                limit: "max_decompress_bytes",
                detail: format!("cumulative decompressed size exceeded {} bytes", self.limit),
            });
        }
        self.remaining -= bytes;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgeted_reader_allows_within_limit() {
        let data = b"hello world";
        let mut reader = BudgetedReader::new(&data[..], 16);
        let out = reader.read_to_end_strict().expect("should succeed");
        assert_eq!(out, data);
        assert_eq!(reader.total_read(), 11);
        assert!(!reader.exceeded());
    }

    #[test]
    fn budgeted_reader_blocks_excess_stream() {
        let data = [b'A'; 100];
        let mut reader = BudgetedReader::new(&data[..], 32);
        let err = reader.read_to_end_strict().expect_err("must reject excess");
        assert!(matches!(err, UnveilError::LimitExceeded { .. }));
        assert!(reader.exceeded());
    }

    #[test]
    fn shared_budget_tracks_cumulative_consumption() {
        let mut budget = SharedByteBudget::new(100);
        budget.consume(60).expect("60 <= 100");
        assert_eq!(budget.remaining(), 40);
        let err = budget.consume(41).expect_err("101 > 100");
        assert!(matches!(err, UnveilError::LimitExceeded { .. }));
    }
}
