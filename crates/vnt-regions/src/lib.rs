//! Region analysis and host policy adapted from uulan (MIT, see LICENSE).
pub mod proto {
    #[derive(Default)]
    pub struct Writer(pub Vec<u8>);
    impl Writer {
        pub fn with_capacity(n: usize) -> Self {
            Self(Vec::with_capacity(n))
        }
        pub fn u8(&mut self, v: u8) -> &mut Self {
            self.0.push(v);
            self
        }
        pub fn u16(&mut self, v: u16) -> &mut Self {
            self.0.extend_from_slice(&v.to_le_bytes());
            self
        }
        pub fn u32(&mut self, v: u32) -> &mut Self {
            self.0.extend_from_slice(&v.to_le_bytes());
            self
        }
        pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
            self.0.extend_from_slice(b);
            self
        }
    }
    pub struct Reader<'a> {
        b: &'a [u8],
        pos: usize,
    }
    impl<'a> Reader<'a> {
        pub fn new(b: &'a [u8]) -> Self {
            Self { b, pos: 0 }
        }
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let end = self.pos.checked_add(n)?;
            if end > self.b.len() {
                return None;
            }
            let out = &self.b[self.pos..end];
            self.pos = end;
            Some(out)
        }
        pub fn u8(&mut self) -> Option<u8> {
            self.take(1).map(|s| s[0])
        }
        pub fn u16(&mut self) -> Option<u16> {
            self.take(2)
                .and_then(|s| s.try_into().ok().map(u16::from_le_bytes))
        }
        pub fn u32(&mut self) -> Option<u32> {
            self.take(4)
                .and_then(|s| s.try_into().ok().map(u32::from_le_bytes))
        }
        pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
            self.take(n)
        }
        pub fn rest(&mut self) -> &'a [u8] {
            let out = &self.b[self.pos..];
            self.pos = self.b.len();
            out
        }
    }
}

pub mod coder;
pub mod regions;
pub mod work;
pub use regions::*;
