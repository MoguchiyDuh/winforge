use std::ptr;

use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_AES_CBC_ALG_HANDLE, BCRYPT_ALG_HANDLE, BCRYPT_HMAC_SHA512_ALG_HANDLE, BCRYPT_KEY_HANDLE,
    BCRYPT_SHA1_ALG_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptDecrypt, BCryptDestroyKey,
    BCryptGenerateSymmetricKey, BCryptHash,
};

use crate::deploy::disks::read_u32;

const CALG_SHA_512: u32 = 0x800e;
const CALG_AES_256: u32 = 0x6610;
const AES_KEY_BYTES: usize = 32;
const AES_BLOCK_BYTES: usize = 16;
const SHA512_BYTES: usize = 64;
const MASTER_KEY_BYTES: usize = 64;
const MASTER_KEY_HEADER_BYTES: usize = 128;
const LSA_HEADER_BYTES: usize = 28;
const LSA_ROUNDS: usize = 1000;
const BOOT_KEY_ORDER: [usize; 16] = [8, 5, 4, 2, 11, 9, 13, 3, 0, 6, 1, 12, 14, 10, 15, 7];

fn digest(
    algorithm: BCRYPT_ALG_HANDLE,
    secret: &[u8],
    data: &[u8],
    size: usize,
) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; size];
    let status = unsafe {
        BCryptHash(
            algorithm,
            if secret.is_empty() {
                ptr::null()
            } else {
                secret.as_ptr()
            },
            secret.len() as u32,
            data.as_ptr(),
            data.len() as u32,
            out.as_mut_ptr(),
            size as u32,
        )
    };
    if status != 0 {
        return Err(format!("BCryptHash failed with 0x{status:08X}"));
    }
    return Ok(out);
}

fn sha1(data: &[u8]) -> Result<Vec<u8>, String> {
    return digest(BCRYPT_SHA1_ALG_HANDLE, &[], data, 20);
}

fn sha256(data: &[u8]) -> Result<Vec<u8>, String> {
    return digest(BCRYPT_SHA256_ALG_HANDLE, &[], data, 32);
}

fn hmac_sha512(key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    return digest(BCRYPT_HMAC_SHA512_ALG_HANDLE, key, data, SHA512_BYTES);
}

fn aes_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() || !data.len().is_multiple_of(AES_BLOCK_BYTES) {
        return Err(String::from("the encrypted data has an invalid length"));
    }
    let mut handle: BCRYPT_KEY_HANDLE = ptr::null_mut();
    let status = unsafe {
        BCryptGenerateSymmetricKey(
            BCRYPT_AES_CBC_ALG_HANDLE,
            &raw mut handle,
            ptr::null_mut(),
            0,
            key.as_ptr(),
            key.len() as u32,
            0,
        )
    };
    if status != 0 {
        return Err(format!(
            "BCryptGenerateSymmetricKey failed with 0x{status:08X}"
        ));
    }
    let mut iv = iv.to_vec();
    let mut out = vec![0u8; data.len()];
    let mut written = 0u32;
    let status = unsafe {
        BCryptDecrypt(
            handle,
            data.as_ptr(),
            data.len() as u32,
            ptr::null(),
            iv.as_mut_ptr(),
            iv.len() as u32,
            out.as_mut_ptr(),
            out.len() as u32,
            &raw mut written,
            0,
        )
    };
    unsafe { BCryptDestroyKey(handle) };
    if status != 0 {
        return Err(format!("BCryptDecrypt failed with 0x{status:08X}"));
    }
    out.truncate(written as usize);
    return Ok(out);
}

pub(super) fn boot_key(class_names: &str) -> Option<[u8; 16]> {
    let scrambled = hex_bytes(class_names)?;
    if scrambled.len() != 16 {
        return None;
    }
    return Some(BOOT_KEY_ORDER.map(|index| scrambled[index]));
}

pub(super) fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let text = text.trim().as_bytes();
    if text.is_empty() || !text.len().is_multiple_of(2) {
        return None;
    }
    return text
        .chunks(2)
        .map(|pair| {
            let high = (pair[0] as char).to_digit(16)?;
            let low = (pair[1] as char).to_digit(16)?;
            return Some((high * 16 + low) as u8);
        })
        .collect();
}

fn lsa_decrypt(key: &[u8], record: &[u8]) -> Result<Vec<u8>, String> {
    let body = record
        .get(LSA_HEADER_BYTES..)
        .filter(|body| body.len() > 32)
        .ok_or("an LSA record is too short")?;
    let (salt, encrypted) = body.split_at(32);
    let mut material = key.to_vec();
    for _ in 0..LSA_ROUNDS {
        material.extend_from_slice(salt);
    }
    let round_key = sha256(&material)?;
    let mut plain = Vec::with_capacity(encrypted.len());
    for block in encrypted.chunks(AES_BLOCK_BYTES) {
        let mut padded = [0u8; AES_BLOCK_BYTES];
        padded[..block.len()].copy_from_slice(block);
        plain.extend(aes_cbc_decrypt(
            &round_key,
            &[0u8; AES_BLOCK_BYTES],
            &padded,
        )?);
    }
    let length = read_u32(&plain, 0).ok_or("an LSA record is too short")? as usize;
    return plain
        .get(16..16 + length)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| String::from("an LSA record didn't decrypt"));
}

pub(super) fn system_keys(
    boot_key: &[u8],
    policy_keys: &[u8],
    dpapi_secret: &[u8],
) -> Result<[Vec<u8>; 2], String> {
    let keys = lsa_decrypt(boot_key, policy_keys)?;
    let lsa_key = keys
        .get(52..52 + AES_KEY_BYTES)
        .ok_or("the LSA key is too short")?;
    let secret = lsa_decrypt(lsa_key, dpapi_secret)?;
    let machine = secret.get(4..24).ok_or("the DPAPI secret is too short")?;
    let user = secret.get(24..44).ok_or("the DPAPI secret is too short")?;
    return Ok([machine.to_vec(), user.to_vec()]);
}

pub(super) fn master_key(file: &[u8], keys: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let short = "the master key file is too short";
    let length = read_u32(file, 96).ok_or(short)? as usize;
    let record = file
        .get(MASTER_KEY_HEADER_BYTES..MASTER_KEY_HEADER_BYTES + length)
        .ok_or(short)?;
    let salt = record.get(4..20).ok_or(short)?;
    let rounds = read_u32(record, 20).ok_or(short)?;
    let hash = read_u32(record, 24).ok_or(short)?;
    let cipher = read_u32(record, 28).ok_or(short)?;
    if hash != CALG_SHA_512 || cipher != CALG_AES_256 {
        return Err(format!(
            "the master key uses unsupported algorithms 0x{hash:x} and 0x{cipher:x}"
        ));
    }
    let encrypted = record.get(32..).ok_or(short)?;
    for key in keys {
        let mut block = salt.to_vec();
        block.extend_from_slice(&1u32.to_be_bytes());
        let mut derived = hmac_sha512(key, &block)?;
        for _ in 1..rounds {
            let next = hmac_sha512(key, &derived)?;
            for (left, right) in derived.iter_mut().zip(next) {
                *left ^= right;
            }
        }
        let iv = &derived[AES_KEY_BYTES..AES_KEY_BYTES + AES_BLOCK_BYTES];
        let plain = aes_cbc_decrypt(&derived[..AES_KEY_BYTES], iv, encrypted)?;
        if plain.len() < AES_BLOCK_BYTES + SHA512_BYTES + MASTER_KEY_BYTES {
            return Err(String::from(short));
        }
        let candidate = &plain[plain.len() - MASTER_KEY_BYTES..];
        let check_key = hmac_sha512(key, &plain[..AES_BLOCK_BYTES])?;
        if hmac_sha512(&check_key, candidate)?
            == plain[AES_BLOCK_BYTES..AES_BLOCK_BYTES + SHA512_BYTES]
        {
            return Ok(candidate.to_vec());
        }
    }
    return Err(String::from("no system key opens this master key"));
}

pub(super) struct Blob<'a> {
    pub(super) master_key: String,
    salt: &'a [u8],
    data: &'a [u8],
}

impl Blob<'_> {
    pub(super) fn parse(blob: &[u8]) -> Result<Blob<'_>, String> {
        return Blob::fields(blob)
            .ok_or_else(|| String::from("the encrypted password is truncated"))?;
    }

    fn fields(blob: &[u8]) -> Option<Result<Blob<'_>, String>> {
        let master_key = guid_text(blob.get(24..40)?);
        let (_, offset) = chunk(blob, 44)?;
        let cipher = read_u32(blob, offset)?;
        let (salt, offset) = chunk(blob, offset + 8)?;
        let (_, offset) = chunk(blob, offset)?;
        let hash = read_u32(blob, offset)?;
        let (_, offset) = chunk(blob, offset + 8)?;
        let (data, _) = chunk(blob, offset)?;
        if hash != CALG_SHA_512 || cipher != CALG_AES_256 {
            return Some(Err(format!(
                "the password uses unsupported algorithms 0x{hash:x} and 0x{cipher:x}"
            )));
        }
        return Some(Ok(Blob {
            master_key,
            salt,
            data,
        }));
    }

    pub(super) fn decrypt(&self, master_key: &[u8]) -> Result<Vec<u8>, String> {
        let session = hmac_sha512(&sha1(master_key)?, self.salt)?;
        let mut plain = aes_cbc_decrypt(
            &session[..AES_KEY_BYTES],
            &[0u8; AES_BLOCK_BYTES],
            self.data,
        )?;
        let padding = plain.last().copied().unwrap_or(0) as usize;
        if padding == 0
            || padding > AES_BLOCK_BYTES
            || !plain.ends_with(&vec![padding as u8; padding])
        {
            return Err(String::from("the password didn't decrypt"));
        }
        plain.truncate(plain.len() - padding);
        return Ok(plain);
    }
}

fn chunk(blob: &[u8], offset: usize) -> Option<(&[u8], usize)> {
    let start = offset + 4;
    let end = start + read_u32(blob, offset)? as usize;
    return Some((blob.get(start..end)?, end));
}

fn guid_text(bytes: &[u8]) -> String {
    let order = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    let mut text = String::with_capacity(36);
    for (index, position) in order.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        text.push_str(&format!("{:02x}", bytes[*position]));
    }
    return text;
}
