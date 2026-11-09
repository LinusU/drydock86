//! advapi32: the CryptoAPI with the Microsoft Base Cryptographic Provider.
//!
//! Programs use it to check signatures: they import an RSA public key, hash data
//! (or set a hash value they computed), and verify a PKCS #1 v1.5 signature over it.
//! Hashes are MD5 and SHA-1. The emulated machine has no key containers with key
//! pairs, so signing, encryption and key generation are not offered.

use crate::api::*;
use crate::export;
use crate::session::Session;
use md5::Digest;
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const PROV_RSA_FULL: u32 = 1;
const CRYPT_VERIFYCONTEXT: u32 = 0xf000_0000;
const CRYPT_NEWKEYSET: u32 = 0x8;
const CRYPT_DELETEKEYSET: u32 = 0x10;
const CRYPT_MACHINE_KEYSET: u32 = 0x20;
const CRYPT_SILENT: u32 = 0x40;

const CALG_MD5: u32 = 0x8003;
const CALG_SHA1: u32 = 0x8004;
const CALG_RSA_SIGN: u32 = 0x2400;
const CALG_RSA_KEYX: u32 = 0xa400;

const HP_ALGID: u32 = 1;
const HP_HASHVAL: u32 = 2;
const HP_HASHSIZE: u32 = 4;

const PUBLICKEYBLOB: u8 = 6;
const RSA1: u32 = 0x3141_5352;
const CRYPT_NOHASHOID: u32 = 1;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_MORE_DATA: u32 = 234;
const NTE_BAD_KEY: u32 = 0x8009_0003;
const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;
const NTE_BAD_ALGID: u32 = 0x8009_0008;
const NTE_BAD_FLAGS: u32 = 0x8009_0009;
const NTE_BAD_TYPE: u32 = 0x8009_000a;
const NTE_BAD_HASH_STATE: u32 = 0x8009_000c;
const NTE_BAD_PROV_TYPE: u32 = 0x8009_0014;
const NTE_BAD_KEYSET: u32 = 0x8009_0016;
const NTE_PROV_TYPE_NOT_DEF: u32 = 0x8009_0017;
const NTE_EXISTS: u32 = 0x8009_000f;
const NTE_KEYSET_NOT_DEF: u32 = 0x8009_0019;

const PROVIDERS: &[&str] = &[
    "Microsoft Base Cryptographic Provider v1.0",
    "Microsoft Enhanced Cryptographic Provider v1.0",
    "Microsoft Strong Cryptographic Provider",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
enum HashState {
    /// Data hashed so far (the digest is computed when the value is read).
    Open(Vec<u8>),
    /// The value is fixed: read once, or set with HP_HASHVAL.
    Final(Vec<u8>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum CryptObj {
    Provider,
    Hash { alg: u32, state: HashState },
    PublicKey { modulus: Vec<u8>, exponent: u32 },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CryptState {
    objs: BTreeMap<u32, CryptObj>,
    next: u32,
    /// Key containers created with CRYPT_NEWKEYSET (they hold no key pairs).
    containers: BTreeSet<String>,
}

impl CryptState {
    fn add(&mut self, o: CryptObj) -> u32 {
        // Handles are opaque, non-zero and never reused.
        self.next += 1;
        let h = 0x00c0_0000 + self.next * 8;
        self.objs.insert(h, o);
        h
    }
}

fn digest(alg: u32, data: &[u8]) -> Vec<u8> {
    match alg {
        CALG_MD5 => md5::Md5::digest(data).to_vec(),
        CALG_SHA1 => sha1::Sha1::digest(data).to_vec(),
        _ => unreachable!("hash objects have a supported algorithm"),
    }
}

fn hash_size(alg: u32) -> usize {
    if alg == CALG_MD5 { 16 } else { 20 }
}

/// The DER DigestInfo prefix that precedes the hash in a PKCS #1 v1.5 signature.
fn digest_info(alg: u32) -> &'static [u8] {
    match alg {
        CALG_MD5 => &[
            0x30, 0x20, 0x30, 0x0c, 0x06, 0x08, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x05, 0x05, 0x00, 0x04, 0x10,
        ],
        _ => &[
            0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14,
        ],
    }
}

/// Verify a PKCS #1 v1.5 signature. `modulus` and `sig` are little-endian, as
/// CryptoAPI stores them.
fn rsa_verify(modulus: &[u8], exponent: u32, sig: &[u8], alg: u32, hash: &[u8], no_oid: bool) -> bool {
    let k = modulus.len();
    if sig.len() != k || k < 11 {
        return false;
    }
    let n = BigUint::from_bytes_le(modulus);
    let s = BigUint::from_bytes_le(sig);
    if s >= n {
        return false;
    }
    let m = s.modpow(&BigUint::from(exponent), &n).to_bytes_be();
    let mut em = vec![0u8; k - m.len()];
    em.extend(m);
    let mut t = if no_oid { Vec::new() } else { digest_info(alg).to_vec() };
    t.extend_from_slice(hash);
    if em.len() < t.len() + 11 {
        return false;
    }
    let ps = em.len() - t.len() - 3;
    em[0] == 0 && em[1] == 1 && em[2..2 + ps].iter().all(|&b| b == 0xff) && em[2 + ps] == 0 && em[3 + ps..] == t[..]
}

fn fail(s: &mut Session, err: u32) -> ApiResult {
    s.set_last_error(err);
    Ok(ApiRet::Ret(0))
}

fn ok(s: &mut Session) -> ApiResult {
    s.set_last_error(0);
    Ok(ApiRet::Ret(1))
}

fn is_provider(s: &Session, h: u32) -> bool {
    matches!(s.process.crypt.objs.get(&h), Some(CryptObj::Provider))
}

fn crypt_acquire_context_a(s: &mut Session) -> ApiResult {
    let [out, container, provider, ptype, flags] = s.args::<5>()?;
    let container = s.read_str_opt(container)?;
    let provider = s.read_str_opt(provider)?;
    if flags & !(CRYPT_VERIFYCONTEXT | CRYPT_NEWKEYSET | CRYPT_DELETEKEYSET | CRYPT_MACHINE_KEYSET | CRYPT_SILENT) != 0
    {
        return fail(s, NTE_BAD_FLAGS);
    }
    if let Some(p) = &provider
        && !PROVIDERS.iter().any(|n| n.eq_ignore_ascii_case(p))
    {
        return fail(s, NTE_KEYSET_NOT_DEF);
    }
    if ptype != PROV_RSA_FULL {
        return fail(
            s,
            if provider.is_some() {
                NTE_BAD_PROV_TYPE
            } else {
                NTE_PROV_TYPE_NOT_DEF
            },
        );
    }
    if flags & CRYPT_VERIFYCONTEXT == 0 {
        // Without a name the container is the user's default one.
        let name = format!(
            "{}{}",
            if flags & CRYPT_MACHINE_KEYSET != 0 {
                "machine:"
            } else {
                "user:"
            },
            container.unwrap_or_default().to_ascii_lowercase()
        );
        let exists = s.process.crypt.containers.contains(&name);
        if flags & CRYPT_DELETEKEYSET != 0 {
            if !s.process.crypt.containers.remove(&name) {
                return fail(s, NTE_BAD_KEYSET);
            }
            return ok(s);
        }
        if flags & CRYPT_NEWKEYSET != 0 {
            if exists {
                return fail(s, NTE_EXISTS);
            }
            s.process.crypt.containers.insert(name);
        } else if !exists {
            return fail(s, NTE_BAD_KEYSET);
        }
    }
    let h = s.process.crypt.add(CryptObj::Provider);
    s.mem.write_u32(out, h)?;
    ok(s)
}

fn crypt_release_context(s: &mut Session) -> ApiResult {
    let [h, flags] = s.args::<2>()?;
    if !is_provider(s, h) {
        return fail(s, ERROR_INVALID_HANDLE);
    }
    if flags != 0 {
        return fail(s, NTE_BAD_FLAGS);
    }
    s.process.crypt.objs.remove(&h);
    ok(s)
}

fn crypt_create_hash(s: &mut Session) -> ApiResult {
    let [prov, alg, key, flags, out] = s.args::<5>()?;
    if !is_provider(s, prov) {
        return fail(s, ERROR_INVALID_HANDLE);
    }
    if !matches!(alg, CALG_MD5 | CALG_SHA1) {
        return fail(s, NTE_BAD_ALGID);
    }
    if key != 0 {
        return fail(s, NTE_BAD_KEY);
    }
    if flags != 0 {
        return fail(s, NTE_BAD_FLAGS);
    }
    let h = s.process.crypt.add(CryptObj::Hash {
        alg,
        state: HashState::Open(Vec::new()),
    });
    s.mem.write_u32(out, h)?;
    ok(s)
}

fn crypt_hash_data(s: &mut Session) -> ApiResult {
    let [h, data, len, _flags] = s.args::<4>()?;
    let bytes = s.mem.read_vec(data, len)?;
    match s.process.crypt.objs.get_mut(&h) {
        Some(CryptObj::Hash {
            state: HashState::Open(buf),
            ..
        }) => {
            buf.extend(bytes);
            ok(s)
        }
        Some(CryptObj::Hash { .. }) => fail(s, NTE_BAD_HASH_STATE),
        _ => fail(s, ERROR_INVALID_HANDLE),
    }
}

/// The hash's value; reading it finishes the hash.
fn hash_value(s: &mut Session, h: u32) -> Option<(u32, Vec<u8>)> {
    let Some(CryptObj::Hash { alg, state, .. }) = s.process.crypt.objs.get_mut(&h) else {
        return None;
    };
    if let HashState::Open(buf) = state {
        *state = HashState::Final(digest(*alg, buf));
    }
    let HashState::Final(v) = state else { unreachable!() };
    Some((*alg, v.clone()))
}

fn crypt_get_hash_param(s: &mut Session) -> ApiResult {
    let [h, param, data, plen, flags] = s.args::<5>()?;
    let Some(CryptObj::Hash { alg, .. }) = s.process.crypt.objs.get(&h) else {
        return fail(s, ERROR_INVALID_HANDLE);
    };
    let alg = *alg;
    if flags != 0 {
        return fail(s, NTE_BAD_FLAGS);
    }
    let value = match param {
        HP_ALGID => alg.to_le_bytes().to_vec(),
        HP_HASHSIZE => (hash_size(alg) as u32).to_le_bytes().to_vec(),
        HP_HASHVAL => hash_value(s, h).unwrap().1,
        _ => return fail(s, NTE_BAD_TYPE),
    };
    let cap = s.mem.read_u32(plen)?;
    s.mem.write_u32(plen, value.len() as u32)?;
    if data == 0 {
        return ok(s);
    }
    if (cap as usize) < value.len() {
        return fail(s, ERROR_MORE_DATA);
    }
    s.mem.write(data, &value)?;
    ok(s)
}

fn crypt_set_hash_param(s: &mut Session) -> ApiResult {
    let [h, param, data, flags] = s.args::<4>()?;
    let Some(CryptObj::Hash { alg, .. }) = s.process.crypt.objs.get(&h) else {
        return fail(s, ERROR_INVALID_HANDLE);
    };
    let alg = *alg;
    if flags != 0 {
        return fail(s, NTE_BAD_FLAGS);
    }
    if param != HP_HASHVAL {
        return fail(s, NTE_BAD_TYPE);
    }
    let v = s.mem.read_vec(data, hash_size(alg) as u32)?;
    if let Some(CryptObj::Hash { state, .. }) = s.process.crypt.objs.get_mut(&h) {
        *state = HashState::Final(v);
    }
    ok(s)
}

fn crypt_destroy_hash(s: &mut Session) -> ApiResult {
    let [h] = s.args::<1>()?;
    match s.process.crypt.objs.get(&h) {
        Some(CryptObj::Hash { .. }) => {
            s.process.crypt.objs.remove(&h);
            ok(s)
        }
        _ => fail(s, ERROR_INVALID_HANDLE),
    }
}

/// Parse a PUBLICKEYBLOB: BLOBHEADER, RSAPUBKEY, then the little-endian modulus.
fn parse_public_key(blob: &[u8]) -> Result<(u32, Vec<u8>, u32), u32> {
    if blob.len() < 20 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let u32_at = |o: usize| u32::from_le_bytes(blob[o..o + 4].try_into().unwrap());
    if blob[0] != PUBLICKEYBLOB {
        return Err(NTE_BAD_TYPE);
    }
    let alg = u32_at(4);
    if !matches!(alg, CALG_RSA_SIGN | CALG_RSA_KEYX) {
        return Err(NTE_BAD_ALGID);
    }
    if u32_at(8) != RSA1 {
        return Err(NTE_BAD_KEY);
    }
    let bits = u32_at(12) as usize;
    let len = bits.div_ceil(8);
    if bits == 0 || blob.len() < 20 + len {
        return Err(NTE_BAD_KEY);
    }
    Ok((alg, blob[20..20 + len].to_vec(), u32_at(16)))
}

fn crypt_import_key(s: &mut Session) -> ApiResult {
    let [prov, data, len, pubkey, _flags, out] = s.args::<6>()?;
    if !is_provider(s, prov) {
        return fail(s, ERROR_INVALID_HANDLE);
    }
    if pubkey != 0 {
        // Public key blobs are not encrypted.
        return fail(s, NTE_BAD_KEY);
    }
    let blob = s.mem.read_vec(data, len)?;
    match parse_public_key(&blob) {
        Ok((_alg, modulus, exponent)) => {
            let h = s.process.crypt.add(CryptObj::PublicKey { modulus, exponent });
            s.mem.write_u32(out, h)?;
            ok(s)
        }
        Err(e) => fail(s, e),
    }
}

fn crypt_destroy_key(s: &mut Session) -> ApiResult {
    let [h] = s.args::<1>()?;
    match s.process.crypt.objs.get(&h) {
        Some(CryptObj::PublicKey { .. }) => {
            s.process.crypt.objs.remove(&h);
            ok(s)
        }
        _ => fail(s, ERROR_INVALID_HANDLE),
    }
}

fn crypt_verify_signature_a(s: &mut Session) -> ApiResult {
    let [h, sig, sig_len, key, desc, flags] = s.args::<6>()?;
    if desc != 0 {
        // The obsolete description string is hashed into the signature by the
        // provider; no program is known to rely on it.
        s.missing("CryptVerifySignature", "signature description strings".to_string());
        return fail(s, NTE_BAD_SIGNATURE);
    }
    let Some(CryptObj::PublicKey { modulus, exponent, .. }) = s.process.crypt.objs.get(&key).cloned() else {
        return fail(s, ERROR_INVALID_HANDLE);
    };
    if flags & !CRYPT_NOHASHOID != 0 {
        return fail(s, NTE_BAD_FLAGS);
    }
    let Some((alg, value)) = hash_value(s, h) else {
        return fail(s, ERROR_INVALID_HANDLE);
    };
    let sig = s.mem.read_vec(sig, sig_len)?;
    if rsa_verify(&modulus, exponent, &sig, alg, &value, flags & CRYPT_NOHASHOID != 0) {
        ok(s)
    } else {
        fail(s, NTE_BAD_SIGNATURE)
    }
}

pub static ADVAPI32_CRYPT_EXPORTS: &[ExportDef] = &[
    export!("CryptAcquireContextA", 5, crypt_acquire_context_a),
    export!("CryptCreateHash", 5, crypt_create_hash),
    export!("CryptDestroyHash", 1, crypt_destroy_hash),
    export!("CryptDestroyKey", 1, crypt_destroy_key),
    export!("CryptGetHashParam", 5, crypt_get_hash_param),
    export!("CryptHashData", 4, crypt_hash_data),
    export!("CryptImportKey", 6, crypt_import_key),
    export!("CryptReleaseContext", 2, crypt_release_context),
    export!("CryptSetHashParam", 4, crypt_set_hash_param),
    export!("CryptVerifySignatureA", 6, crypt_verify_signature_a),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Sign with a small textbook RSA key and check that verification accepts the
    /// signature and rejects a modified hash.
    #[test]
    fn pkcs1_signature() {
        // p = 2^521 - 1 and q = 2^607 - 1 are Mersenne primes; e = 65537.
        let p = (BigUint::from(1u8) << 521u32) - 1u32;
        let q = (BigUint::from(1u8) << 607u32) - 1u32;
        let n = &p * &q;
        let phi = (&p - 1u32) * (&q - 1u32);
        let e = BigUint::from(65537u32);
        let d = e.modinv(&phi).unwrap();
        let k = n.to_bytes_be().len();
        let hash = md5::Md5::digest(b"component").to_vec();
        let mut em = vec![0, 1];
        let t: Vec<u8> = digest_info(CALG_MD5).iter().chain(&hash).copied().collect();
        em.extend(std::iter::repeat_n(0xff, k - t.len() - 3));
        em.push(0);
        em.extend(&t);
        let sig = BigUint::from_bytes_be(&em).modpow(&d, &n);
        let mut sig_le = sig.to_bytes_le();
        sig_le.resize(k, 0);
        let mut n_le = n.to_bytes_le();
        n_le.resize(k, 0);
        assert!(rsa_verify(&n_le, 65537, &sig_le, CALG_MD5, &hash, false));
        let mut bad = hash.clone();
        bad[0] ^= 1;
        assert!(!rsa_verify(&n_le, 65537, &sig_le, CALG_MD5, &bad, false));
        assert!(!rsa_verify(&n_le, 65537, &sig_le, CALG_MD5, &hash, true));
    }

    #[test]
    fn public_key_blob() {
        let mut b = vec![PUBLICKEYBLOB, 2, 0, 0];
        b.extend(CALG_RSA_SIGN.to_le_bytes());
        b.extend(RSA1.to_le_bytes());
        b.extend(64u32.to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend([7u8; 8]);
        assert_eq!(parse_public_key(&b), Ok((CALG_RSA_SIGN, vec![7; 8], 3)));
        b[0] = 7;
        assert_eq!(parse_public_key(&b), Err(NTE_BAD_TYPE));
    }

    #[test]
    fn hashes() {
        assert_eq!(
            hex::encode(digest(CALG_MD5, b"abc")),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hex::encode(digest(CALG_SHA1, b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }
}
