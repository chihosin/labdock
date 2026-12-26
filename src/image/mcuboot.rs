use sha2::{Digest, Sha256};
pub(crate) fn mcuboot_end(header: &[u8]) -> Option<usize> {
    if !header.starts_with(&[0x3d, 0xb8, 0xf3, 0x96])
        || header.get(8..12)? != [0, 8, 0, 0]
        || header.get(16..20)? != [0; 4]
    {
        return None;
    }
    let length = u32::from_le_bytes(header.get(12..16)?.try_into().ok()?) as usize;
    // Both the incoming and the installed trailer must be readable as SWD words.
    ((8..=0xcf800).contains(&length) && length.is_multiple_of(4)).then_some(0x800 + length)
}

pub(crate) fn tlv_size(bytes: &[u8]) -> Option<usize> {
    if bytes.get(..2)? != [7, 0x69] || bytes.get(4..8)? != [16, 0, 32, 0] {
        return None;
    }
    let n = u16::from_le_bytes(bytes[2..4].try_into().ok()?) as usize;
    (40..=160).contains(&n).then_some(n)
}
pub(crate) fn layout(tlv: &[u8]) -> Option<Option<u8>> {
    let len = tlv_size(tlv)?;
    if tlv.len() != len {
        return None;
    }
    if len == 40 {
        return Some(None);
    }
    if tlv.get(40..44)? != [1, 0, 32, 0] {
        return None;
    }
    let sig = tlv.get(76..)?;
    match sig {
        [kind @ 0x24, 0, 64, 0, bytes @ ..] if bytes.len() == 64 => Some(Some(*kind)),
        [kind @ 0x22, 0, n @ 68..=72, 0, bytes @ ..] if bytes.len() == *n as usize => {
            Some(Some(*kind))
        }
        _ => None,
    }
}
pub(crate) fn compatible(old: &[u8], new: &[u8]) -> bool {
    match (layout(old), layout(new)) {
        (Some(None), Some(None)) => true,
        (Some(Some(a)), Some(Some(b))) => a == b && old[44..76] == new[44..76],
        _ => false,
    }
}
pub(crate) fn verified_tlv(image: &[u8]) -> Option<&[u8]> {
    let n = mcuboot_end(image)?;
    let end = n + tlv_size(image.get(n..)?)?;
    if image.len() != end.next_multiple_of(16) || image[end..].iter().any(|&v| v != 255) {
        return None;
    }
    let tlv = &image[n..end];
    layout(tlv)?;

    let sp = u32::from_le_bytes(image[0x800..0x804].try_into().unwrap());
    let reset = u32::from_le_bytes(image[0x804..0x808].try_into().unwrap());
    (sp.is_multiple_of(8)
        && (0x20000000..=0x20040000).contains(&sp)
        && reset & 1 == 1
        && (0x20800..0x20000 + n).contains(&(reset as usize))
        && Sha256::digest(&image[..n])[..] == tlv[8..40])
        .then_some(tlv)
}

fn verify_signature(tlv: &[u8], der: &[u8]) -> bool {
    use p256::{
        ecdsa::{Signature, VerifyingKey, signature::hazmat::PrehashVerifier},
        pkcs8::DecodePublicKey,
    };
    let Some(Some(kind)) = layout(tlv) else {
        return false;
    };
    if Sha256::digest(der)[..] != tlv[44..76] {
        return false;
    }
    let hash = &tlv[8..40];
    let sig = &tlv[80..];
    match kind {
        0x24 => {
            let Ok(key) = ed25519_dalek::VerifyingKey::from_public_key_der(der) else {
                return false;
            };
            ed25519_dalek::Signature::from_slice(sig)
                .is_ok_and(|s| key.verify_strict(hash, &s).is_ok())
        }
        0x22 => {
            let Ok(key) = VerifyingKey::from_public_key_der(der) else {
                return false;
            };
            Signature::from_der(sig).is_ok_and(|s| key.verify_prehash(hash, &s).is_ok())
        }
        _ => false,
    }
}

pub(crate) fn authenticated(image: &[u8], key: &str) -> bool {
    if !matches!(key.len(), 88 | 182) || !key.is_ascii() {
        return false;
    }
    let Some(tlv) = verified_tlv(image) else {
        return false;
    };
    let der = (0..key.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&key[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>();
    der.is_ok_and(|d| verify_signature(tlv, &d))
}

#[cfg(test)]
#[test]
fn check_mcuboot_extent_and_hash() {
    let mut app = vec![0u8; 0x810];
    app[..4].copy_from_slice(&[0x3d, 0xb8, 0xf3, 0x96]);
    app[9] = 8;
    app[12] = 16;
    app[0x800..0x804].copy_from_slice(&0x20010000u32.to_le_bytes());
    app[0x804..0x808].copy_from_slice(&0x20809u32.to_le_bytes());
    let hash = Sha256::digest(&app);
    app.extend([7, 0x69, 40, 0, 16, 0, 32, 0]);
    app.extend(hash);
    app.extend([255; 8]);
    assert!(verified_tlv(&app).is_some());
    // Valid payload hash and padding, but a trailer that SWD cannot read by word.
    let mut unaligned = app[..0x811].to_vec();
    unaligned[12] = 17;
    let digest = Sha256::digest(&unaligned);
    unaligned.extend(&app[0x810..0x818]);
    unaligned.extend(digest);
    unaligned.resize(app.len(), 255);
    assert!(verified_tlv(&unaligned).is_none());
    for n in 0..app.len() {
        assert!(verified_tlv(&app[..n]).is_none())
    }
    for i in [0, 8, 12, 0x804, 0x810, 0x814, 0x818, 0x83f] {
        app[i] ^= 1;
        assert!(verified_tlv(&app).is_none());
        app[i] ^= 1;
    }
}
#[test]
fn signed_tlv_is_bounded_and_cannot_downgrade() {
    let mut tlv = vec![7, 0x69, 144, 0, 16, 0, 32, 0];
    tlv.extend([1; 32]);
    tlv.extend([1, 0, 32, 0]);
    tlv.extend([2; 32]);
    tlv.extend([0x24, 0, 64, 0]);
    tlv.extend([3; 64]);
    assert_eq!(layout(&tlv), Some(Some(0x24)));
    assert!(!compatible(&tlv, &[7, 0x69, 40, 0, 16, 0, 32, 0]));
    assert!(compatible(&tlv, &tlv));
    for i in 0..tlv.len() {
        assert_eq!(layout(&tlv[..i]), None)
    }
    tlv[78] = 65;
    assert!(layout(&tlv).is_none());
}

#[cfg(test)]
#[test]
fn verification_binds_the_operator_key_and_payload_digest() {
    use ed25519_dalek::{Signer, SigningKey};
    let key = SigningKey::from_bytes(&[7; 32]);
    let mut der = vec![0x30, 0x2a, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 3, 0x21, 0];
    der.extend(key.verifying_key().to_bytes());
    let mut tlv = vec![7, 0x69, 144, 0, 16, 0, 32, 0];
    tlv.extend([1; 32]);
    tlv.extend([1, 0, 32, 0]);
    tlv.extend(Sha256::digest(&der));
    tlv.extend([0x24, 0, 64, 0]);
    tlv.extend(key.sign(&[1; 32]).to_bytes());
    assert!(verify_signature(&tlv, &der));
    assert!(!verify_signature(&tlv, &[]));
    for n in [8, 44, 80, 143] {
        tlv[n] ^= 1;
        assert!(!verify_signature(&tlv, &der));
        tlv[n] ^= 1;
    }
    der[14] ^= 1;
    assert!(!verify_signature(&tlv, &der));
}

#[test]
fn p256_uses_the_mcuboot_prehash() {
    use p256::ecdsa::{Signature, SigningKey, signature::hazmat::PrehashSigner};
    let key = SigningKey::from_slice(&[3; 32]).unwrap();
    let mut der = vec![
        0x30, 0x59, 0x30, 0x13, 6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1, 6, 8, 0x2a, 0x86, 0x48,
        0xce, 0x3d, 3, 1, 7, 3, 0x42, 0,
    ];
    der.extend(key.verifying_key().to_encoded_point(false).as_bytes());
    let sig: Signature = key.sign_prehash(&[1; 32]).unwrap();
    let sig = sig.to_der();
    let n = sig.as_bytes().len() as u8;
    let mut tlv = vec![7, 0x69, 80 + n, 0, 16, 0, 32, 0];
    tlv.extend([1; 32]);
    tlv.extend([1, 0, 32, 0]);
    tlv.extend(Sha256::digest(&der));
    tlv.extend([0x22, 0, n, 0]);
    tlv.extend(sig.as_bytes());
    assert!(verify_signature(&tlv, &der));
    tlv[80] ^= 1;
    assert!(!verify_signature(&tlv, &der));
}
