//! Resource budgets for untrusted imports. Pure counters; adapters supply time.
use std::{
    fmt,
    io::{self, Write},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitKind {
    InputBytes,
    DecodedBytes,
    RecordBytes,
    Items,
    Elapsed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitExceeded {
    pub kind: LimitKind,
    pub maximum: u64,
}
impl fmt::Display for LimitExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "import {:?} limit exceeded ({})",
            self.kind, self.maximum
        )
    }
}
impl std::error::Error for LimitExceeded {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportLimits {
    pub input_bytes: u64,
    pub decoded_bytes: u64,
    pub record_bytes: usize,
    pub items: u64,
    pub elapsed: Duration,
}
impl Default for ImportLimits {
    fn default() -> Self {
        Self {
            input_bytes: 512 << 20,
            decoded_bytes: 1 << 30,
            record_bytes: 1 << 20,
            items: 10_000_000,
            elapsed: Duration::from_secs(300),
        }
    }
}
impl LimitExceeded {
    pub fn check(kind: LimitKind, actual: u64, maximum: u64) -> Result<(), Self> {
        if actual > maximum {
            Err(Self { kind, maximum })
        } else {
            Ok(())
        }
    }
}

/// An in-memory decoder target. Reject before growing the allocation, including
/// when a single compressed chunk expands beyond the remaining total budget.
pub struct DecodeBuffer {
    bytes: Vec<u8>,
    total: u64,
    limit: u64,
    exceeded: bool,
}
impl DecodeBuffer {
    pub fn new(limit: u64) -> Self {
        Self {
            bytes: Vec::new(),
            total: 0,
            limit,
            exceeded: false,
        }
    }
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
    pub fn limit_error(&self) -> Option<LimitExceeded> {
        self.exceeded.then_some(LimitExceeded {
            kind: LimitKind::DecodedBytes,
            maximum: self.limit,
        })
    }
}
impl Write for DecodeBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.total.saturating_add(bytes.len() as u64) > self.limit {
            self.exceeded = true;
            return Err(io::Error::other("decoded byte budget exceeded"));
        }
        self.total += bytes.len() as u64;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{DecodeBuffer, ImportLimits, LimitExceeded, LimitKind};

    #[test]
    fn limit_exceeded_formats_and_checks_bounds() {
        assert_eq!(LimitExceeded::check(LimitKind::Items, 5, 5), Ok(()));
        let err = LimitExceeded::check(LimitKind::InputBytes, 11, 10).unwrap_err();
        assert_eq!(err.to_string(), "import InputBytes limit exceeded (10)");
        let defaults = ImportLimits::default();
        assert!(defaults.input_bytes > 0 && defaults.decoded_bytes > 0);
    }

    #[test]
    fn decode_buffer_flushes_and_rejects_overflow() {
        let mut buf = DecodeBuffer::new(4);
        assert_eq!(buf.write(b"abc").unwrap(), 3);
        buf.flush().unwrap();
        assert_eq!(buf.limit_error(), None);
        assert!(buf.write(b"de").is_err());
        assert_eq!(
            buf.limit_error(),
            Some(LimitExceeded {
                kind: LimitKind::DecodedBytes,
                maximum: 4,
            })
        );
        assert_eq!(buf.take(), b"abc");
    }
}
