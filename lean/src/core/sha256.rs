//! SHA-256 for whole files, by the library that already does HTTPS here: the same digests as the
//! sha2 crate, about twice as fast on a processor without SHA instructions.
use aws_lc_rs::digest::{Context, SHA256};

#[derive(Clone)]
pub struct Sha256(Context);

impl Sha256 {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self { Self(Context::new(&SHA256)) }
    pub fn update(&mut self, bytes: impl AsRef<[u8]>) { self.0.update(bytes.as_ref()); }
    pub fn finalize(self) -> [u8; 32] { self.0.finish().as_ref().try_into().expect("a SHA-256 is 32 bytes") }
    pub fn digest(bytes: impl AsRef<[u8]>) -> [u8; 32] {
        let mut h = Self::new();
        h.update(bytes);
        h.finalize()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    #[test]
    fn the_same_digests_as_before_in_any_pieces() {
        let data: Vec<u8> = (0..200_003u32).map(|i| (i * 31 >> 3) as u8).collect();
        for len in [0, 1, 55, 56, 63, 64, 65, 4096, 65_537, data.len()] {
            let want: [u8; 32] = sha2::Sha256::digest(&data[..len]).into();
            assert_eq!(Sha256::digest(&data[..len]), want, "{len} bytes");
            for piece in [1, 63, 64, 1000, 65_536] {
                let mut h = Sha256::new();
                for (i, part) in data[..len].chunks(piece).enumerate() {
                    if i % 97 == 0 { assert_eq!(h.clone().finalize(), <[u8; 32]>::from(sha2::Sha256::digest(&data[..i * piece])), "so far"); }
                    h.update(part);
                }
                assert_eq!(h.finalize(), want, "{len} bytes by {piece}");
            }
        }
    }
}
