use sha2::{Digest, Sha256};
pub(crate) const C6_FIXTURE_SIZE: usize = 142688;
pub(crate) const C6_FIXTURE_SHA256: &str =
    "34283b6c36edf5fc3d6c39c43b8a59e20aa6845b1f3dade724390886f6988c5a";

pub(crate) fn is_c6_fixture(bytes: &[u8]) -> bool {
    bytes.len() == C6_FIXTURE_SIZE && crate::hex(&Sha256::digest(bytes)) == C6_FIXTURE_SHA256
}

pub fn boot(bytes: &[u8], id: u8) -> bool {
    if bytes.len() < 24
        || bytes[0] != 0xe9
        || !(1..=16).contains(&bytes[1])
        || bytes[3] >> 4 != 2
        || bytes[12..14] != [id, 0]
        || bytes[23] > 1
    {
        return false;
    }
    let mut pos = 24;
    let mut checksum = 0xef;
    for _ in 0..bytes[1] {
        let Some(header) = bytes.get(pos..pos + 8) else {
            return false;
        };
        let size = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        if !size.is_multiple_of(4) {
            return false;
        }
        pos += 8;
        let Some(data) = bytes.get(pos..pos + size) else {
            return false;
        };
        for b in data {
            checksum ^= *b
        }
        pos += size;
    }
    let end = pos | 15;
    bytes.get(end) == Some(&checksum)
        && (bytes[23] == 0
            || bytes.get(end + 1..end + 33) == Some(&Sha256::digest(&bytes[..=end])[..]))
}
