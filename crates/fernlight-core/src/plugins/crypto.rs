//! The cryptography that sites ask of their visitors, in the forms that plugins ask for it. Sites choose these, so the old ones
//! have to work too.

use aes::cipher::block_padding::{NoPadding, Pkcs7};
use aes::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyInit, KeyIvInit};
use aes_gcm::aead::Aead;
use hmac::{Hmac, Mac};
use md5::Md5;
use rand::RngCore;
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

pub type Outcome = Result<Vec<u8>, String>;

const MOST_ITERATIONS: u32 = 2_000_000;
const MOST_RANDOM: usize = 65536;

fn plain(name: &str) -> String {
    name.to_uppercase().chars().filter(char::is_ascii_alphanumeric).collect()
}

/// Does the same with whichever hash is named.
macro_rules! with_hash {
    ($name:expr, $hash:ident => $work:expr) => {
        match plain($name).replace("HMAC", "").as_str() {
            "MD5" => { type $hash = Md5; $work }
            "SHA1" => { type $hash = Sha1; $work }
            "" | "SHA256" => { type $hash = Sha256; $work }
            "SHA384" => { type $hash = Sha384; $work }
            "SHA512" => { type $hash = Sha512; $work }
            _ => Err(format!("Unsupported hash: {}", $name)),
        }
    };
}

pub fn digest(algorithm: &str, data: &[u8]) -> Outcome {
    with_hash!(algorithm, H => Ok(H::digest(data).to_vec()))
}

pub fn hmac(algorithm: &str, key: &[u8], data: &[u8]) -> Outcome {
    with_hash!(algorithm, H => {
        let mut mac = <Hmac<H> as KeyInit>::new_from_slice(key).map_err(|e| e.to_string())?;
        mac.update(data);
        Ok(mac.finalize().into_bytes().to_vec())
    })
}

pub fn pbkdf2(password: &[u8], salt: &[u8], iterations: u32, bits: usize, algorithm: &str) -> Outcome {
    if !(1..=MOST_ITERATIONS).contains(&iterations) || !(8..=8192).contains(&bits) || bits % 8 != 0 {
        return Err("Unsupported PBKDF2 settings.".into());
    }
    let mut key = vec![0; bits / 8];
    with_hash!(algorithm, H => {
        ::pbkdf2::pbkdf2::<Hmac<H>>(password, salt, iterations, &mut key).map_err(|e| e.to_string())?;
        Ok(key)
    })
}

macro_rules! with_aes {
    ($key:expr, $aes:ident => $work:expr) => {
        match $key.len() {
            16 => { type $aes = ::aes::Aes128; $work }
            24 => { type $aes = ::aes::Aes192; $work }
            32 => { type $aes = ::aes::Aes256; $work }
            _ => Err("The key has a wrong length.".to_string()),
        }
    };
}

pub fn aes(encrypt: bool, mode: &str, key: &[u8], iv: &[u8], data: &[u8]) -> Outcome {
    const WRONG: &str = "The data or key is wrong.";
    let name = plain(mode);
    if name.contains("GCM") {
        return gcm(encrypt, key, iv, data);
    }
    let unpadded = name.contains("NOPADDING");
    if unpadded && data.len() % 16 != 0 {
        return Err("The data has a wrong length.".into());
    }
    let wrong = |_| WRONG.to_string();
    with_aes!(key, A => if name.contains("ECB") {
        if encrypt {
            let cipher = ecb::Encryptor::<A>::new_from_slice(key).map_err(|e| e.to_string())?;
            Ok(if unpadded { cipher.encrypt_padded_vec::<NoPadding>(data) } else { cipher.encrypt_padded_vec::<Pkcs7>(data) })
        } else {
            let cipher = ecb::Decryptor::<A>::new_from_slice(key).map_err(|e| e.to_string())?;
            if unpadded { cipher.decrypt_padded_vec::<NoPadding>(data).map_err(wrong) } else { cipher.decrypt_padded_vec::<Pkcs7>(data).map_err(wrong) }
        }
    } else if encrypt {
        let cipher = cbc::Encryptor::<A>::new_from_slices(key, iv).map_err(|e| e.to_string())?;
        Ok(if unpadded { cipher.encrypt_padded_vec::<NoPadding>(data) } else { cipher.encrypt_padded_vec::<Pkcs7>(data) })
    } else {
        let cipher = cbc::Decryptor::<A>::new_from_slices(key, iv).map_err(|e| e.to_string())?;
        if unpadded { cipher.decrypt_padded_vec::<NoPadding>(data).map_err(wrong) } else { cipher.decrypt_padded_vec::<Pkcs7>(data).map_err(wrong) }
    })
}

/// The tag follows the data, as in browsers.
fn gcm(encrypt: bool, key: &[u8], iv: &[u8], data: &[u8]) -> Outcome {
    let nonce = iv.try_into().map_err(|_| "The nonce has a wrong length.".to_string())?;
    with_aes!(key, A => {
        let cipher = aes_gcm::AesGcm::<A, aes_gcm::aead::consts::U12>::new_from_slice(key).map_err(|e| e.to_string())?;
        if encrypt { cipher.encrypt(nonce, data) } else { cipher.decrypt(nonce, data) }.map_err(|_| "The data or key is wrong.".to_string())
    })
}

fn is_ecdsa(algorithm: &str) -> bool {
    algorithm.to_uppercase().starts_with("ECDSA")
}

fn signature_hash(algorithm: &str) -> &str {
    let last = algorithm.rsplit('-').next().unwrap_or_default();
    if last.to_uppercase().starts_with("SHA") { last } else { "SHA256" }
}

pub fn sign(algorithm: &str, key: &[u8], data: &[u8]) -> Outcome {
    let hashed = digest(signature_hash(algorithm), data)?;
    if is_ecdsa(algorithm) {
        use p256::ecdsa::signature::hazmat::PrehashSigner;
        if let Ok(key) = p256::ecdsa::SigningKey::from_pkcs8_der(key) {
            let signature: p256::ecdsa::Signature = key.sign_prehash(&hashed).map_err(|e| e.to_string())?;
            return Ok(signature.to_bytes().to_vec());
        }
        let key = p384::ecdsa::SigningKey::from_pkcs8_der(key).map_err(|e| e.to_string())?;
        let signature: p384::ecdsa::Signature = key.sign_prehash(&hashed).map_err(|e| e.to_string())?;
        return Ok(signature.to_bytes().to_vec());
    }
    let key = rsa::PrivateKey::from_pkcs8_der(key).map_err(|e| e.to_string())?;
    key.sign(padding(signature_hash(algorithm))?, &hashed).map_err(|e| e.to_string())
}

pub fn verify(algorithm: &str, key: &[u8], signature: &[u8], data: &[u8]) -> Result<bool, String> {
    let hashed = digest(signature_hash(algorithm), data)?;
    if is_ecdsa(algorithm) {
        use p256::ecdsa::signature::hazmat::PrehashVerifier;
        if let Ok(key) = p256::ecdsa::VerifyingKey::from_public_key_der(key) {
            return Ok(p256::ecdsa::Signature::from_slice(signature).is_ok_and(|s| key.verify_prehash(&hashed, &s).is_ok()));
        }
        let key = p384::ecdsa::VerifyingKey::from_public_key_der(key).map_err(|e| e.to_string())?;
        return Ok(p384::ecdsa::Signature::from_slice(signature).is_ok_and(|s| key.verify_prehash(&hashed, &s).is_ok()));
    }
    let key = rsa::PublicKey::from_public_key_der(key).map_err(|e| e.to_string())?;
    Ok(key.verify(padding(signature_hash(algorithm))?, &hashed, signature).is_ok())
}

/// How a hash is written into an RSA signature: a fixed beginning for each kind.
fn padding(hash: &str) -> Result<rsa::Pkcs1v15Sign, String> {
    let (prefix, length): (&[u8], usize) = match plain(hash).as_str() {
        "SHA1" => (b"\x30\x21\x30\x09\x06\x05\x2b\x0e\x03\x02\x1a\x05\x00\x04\x14", 20),
        "SHA256" => (b"\x30\x31\x30\x0d\x06\x09\x60\x86\x48\x01\x65\x03\x04\x02\x01\x05\x00\x04\x20", 32),
        "SHA384" => (b"\x30\x41\x30\x0d\x06\x09\x60\x86\x48\x01\x65\x03\x04\x02\x02\x05\x00\x04\x30", 48),
        "SHA512" => (b"\x30\x51\x30\x0d\x06\x09\x60\x86\x48\x01\x65\x03\x04\x02\x03\x05\x00\x04\x40", 64),
        _ => return Err(format!("Unsupported hash: {hash}")),
    };
    Ok(rsa::Pkcs1v15Sign { hash_len: Some(length), prefix: prefix.into() })
}

pub fn random(count: usize) -> Outcome {
    if count > MOST_RANDOM {
        return Err("Too many random bytes.".into());
    }
    let mut bytes = vec![0; count];
    rand::rng().fill_bytes(&mut bytes);
    Ok(bytes)
}

pub fn from_hex(text: &str) -> Outcome {
    let text = if text.len() % 2 == 0 { text.to_owned() } else { format!("0{text}") };
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8).ok_or_else(|| "That is not hexadecimal.".to_string());
    text.as_bytes().chunks(2).map(|pair| Ok(digit(pair[0])? << 4 | digit(pair[1])?)).collect()
}
