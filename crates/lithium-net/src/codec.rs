//! The byte writer and checked reader the protocol is encoded with
//! (networking-math §2): little endian, `str` as a `u16` length and UTF-8,
//! `bytes` as a `u32` length. A reader never panics on short or junk
//! input: every read returns [`DecodeError`].

use glam::IVec3;

/// A message could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed message: {0}")]
pub struct DecodeError(pub &'static str);

/// Writes a message.
#[derive(Debug, Default)]
pub struct Out(pub Vec<u8>);

impl Out {
    /// A writer starting with message tag `tag`.
    pub fn tagged(tag: u8) -> Self {
        Self(vec![tag])
    }
    /// One byte.
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    /// A little-endian `u16`.
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    /// A little-endian `u32`.
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    /// A little-endian `u64`.
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    /// Three little-endian `i32`.
    pub fn ivec3(&mut self, v: IVec3) -> &mut Self {
        for c in v.to_array() {
            self.0.extend_from_slice(&c.to_le_bytes());
        }
        self
    }
    /// A string: `u16` length, UTF-8 (cut at 65,535 bytes on a char
    /// boundary).
    pub fn str(&mut self, s: &str) -> &mut Self {
        let mut end = s.len().min(u16::MAX as usize);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.u16(end as u16);
        self.0.extend_from_slice(&s.as_bytes()[..end]);
        self
    }
    /// Bytes: `u32` length, then the bytes.
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
        self
    }
    /// The message.
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

/// Reads a message.
#[derive(Debug)]
pub struct In<'a>(pub &'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], DecodeError> {
        if self.0.len() < n {
            return Err(DecodeError(what));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    /// One byte.
    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1, "truncated u8")?[0])
    }
    /// A `u16`.
    pub fn u16(&mut self) -> Result<u16, DecodeError> {
        let b = self.take(2, "truncated u16")?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    /// A `u32`.
    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        let b = self.take(4, "truncated u32")?;
        Ok(u32::from_le_bytes(
            b.try_into().map_err(|_| DecodeError("u32"))?,
        ))
    }
    /// A `u64`.
    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        let b = self.take(8, "truncated u64")?;
        Ok(u64::from_le_bytes(
            b.try_into().map_err(|_| DecodeError("u64"))?,
        ))
    }
    /// Three `i32`.
    pub fn ivec3(&mut self) -> Result<IVec3, DecodeError> {
        Ok(IVec3::new(
            self.u32()? as i32,
            self.u32()? as i32,
            self.u32()? as i32,
        ))
    }
    /// A string.
    pub fn str(&mut self) -> Result<String, DecodeError> {
        let n = self.u16()? as usize;
        let b = self.take(n, "truncated string")?;
        String::from_utf8(b.to_vec()).map_err(|_| DecodeError("string is not UTF-8"))
    }
    /// Bytes.
    pub fn bytes(&mut self) -> Result<&'a [u8], DecodeError> {
        let n = self.u32()? as usize;
        self.take(n, "truncated bytes")
    }
    /// A count of items taking at least `min` bytes each (a corrupt count
    /// cannot reserve more than the message holds).
    pub fn count(&mut self, min: usize) -> Result<usize, DecodeError> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min.max(1)) > self.0.len() {
            return Err(DecodeError("count past the end"));
        }
        Ok(n)
    }
    /// Refuse bytes left over.
    pub fn end(&self) -> Result<(), DecodeError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(DecodeError("trailing bytes"))
        }
    }
}
