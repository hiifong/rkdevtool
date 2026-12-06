use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use rand::rngs::SysRng;
use rsa::{
    pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding},
    PrivateKey,
};

use crate::{AdbError, Result};

/// Keep one durable host identity rather than asking Android to authorize a fresh RSA key on every command.
pub(crate) fn ensure_key(directory: &Path) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.is_dir() {
        return Err(AdbError::new(
            "key_store",
            "ADB key directory must be a regular directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    let path = directory.join("adbkey.pem");
    if path_exists(&path)? {
        validate_key(&path)?;
        return Ok(path);
    }
    let key = PrivateKey::new(&mut SysRng, 2048).map_err(|error| {
        AdbError::new("key_store", format!("Cannot generate ADB RSA key: {error}"))
    })?;
    let pem = key.to_pkcs8_pem(LineEnding::LF).map_err(|error| {
        AdbError::new("key_store", format!("Cannot encode ADB RSA key: {error}"))
    })?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".adbkey-")
        .tempfile_in(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    temporary.write_all(pem.as_bytes())?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(&path) {
        Ok(_) => {}
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.error.into()),
    }
    validate_key(&path)?;
    Ok(path)
}

fn path_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn validate_key(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > 32 * 1024 {
        return Err(AdbError::new(
            "key_store",
            "ADB private key must be a regular PKCS8 PEM file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let mut pem = String::new();
    File::open(path)?
        .take(32 * 1024 + 1)
        .read_to_string(&mut pem)?;
    PrivateKey::from_pkcs8_pem(&pem).map_err(|error| {
        AdbError::new(
            "key_store",
            format!("Cannot parse ADB private key: {error}"),
        )
    })?;
    Ok(())
}

pub(crate) fn terminal_signature(path: &Path, token: &[u8]) -> Result<Vec<u8>> {
    if token.len() != 20 {
        return Err(AdbError::new(
            "protocol",
            "ADB authentication token must contain 20 bytes",
        ));
    }
    let key = read_key(path)?;
    key.sign(rsa::Pkcs1v15Sign::new::<sha1::Sha1>(), token)
        .map_err(|error| {
            AdbError::new(
                "key_store",
                format!("Cannot sign ADB authentication token: {error}"),
            )
        })
}

pub(crate) fn terminal_public_key(path: &Path) -> Result<Vec<u8>> {
    use base64::Engine;
    use rsa::traits::PublicKeyParts;
    let key = read_key(path)?;
    let modulus = key.n_bytes();
    if modulus.len() != 256 {
        return Err(AdbError::new(
            "key_store",
            "ADB authentication requires a 2048-bit RSA key",
        ));
    }
    let n = num_bigint::BigUint::from_bytes_be(&modulus);
    let mut little = n.to_bytes_le();
    little.resize(256, 0);
    let low = u32::from_le_bytes(
        little[..4]
            .try_into()
            .map_err(|_| AdbError::new("key_store", "Invalid RSA modulus"))?,
    );
    let mut inverse = 1_u32;
    for _ in 0..5 {
        inverse = inverse.wrapping_mul(2_u32.wrapping_sub(low.wrapping_mul(inverse)));
    }
    let rr = (num_bigint::BigUint::from(1_u8) << 4096_usize) % n;
    let mut rr = rr.to_bytes_le();
    rr.resize(256, 0);
    let exponent = key.e_bytes();
    if exponent.len() > 4 {
        return Err(AdbError::new("key_store", "Unsupported ADB RSA exponent"));
    }
    let exponent = exponent
        .iter()
        .fold(0_u32, |value, byte| value << 8 | u32::from(*byte));
    // Android's android_pubkey_encode format: 64 little-endian words, -N^-1, N, R² mod N, exponent.
    let mut encoded = Vec::with_capacity(524);
    encoded.extend_from_slice(&64_u32.to_le_bytes());
    encoded.extend_from_slice(&inverse.wrapping_neg().to_le_bytes());
    encoded.extend_from_slice(&little);
    encoded.extend_from_slice(&rr);
    encoded.extend_from_slice(&exponent.to_le_bytes());
    Ok(format!(
        "{} rkdevtool@host\0",
        base64::engine::general_purpose::STANDARD.encode(encoded)
    )
    .into_bytes())
}

fn read_key(path: &Path) -> Result<PrivateKey> {
    let pem = fs::read_to_string(path)?;
    PrivateKey::from_pkcs8_pem(&pem).map_err(|error| {
        AdbError::new(
            "key_store",
            format!("Cannot parse ADB private key: {error}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_is_persisted_and_reused_with_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let key = ensure_key(dir.path()).unwrap();
        let first = fs::read(&key).unwrap();
        assert_eq!(ensure_key(dir.path()).unwrap(), key);
        assert_eq!(fs::read(&key).unwrap(), first);
        use base64::Engine;
        let public = terminal_public_key(&key).unwrap();
        let public = std::str::from_utf8(&public)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        let public = base64::engine::general_purpose::STANDARD
            .decode(public)
            .unwrap();
        assert_eq!(public.len(), 524);
        assert_eq!(u32::from_le_bytes(public[..4].try_into().unwrap()), 64);
        assert_eq!(
            u32::from_le_bytes(public[520..524].try_into().unwrap()),
            65537
        );
        let low = u32::from_le_bytes(public[8..12].try_into().unwrap());
        let inverse = u32::from_le_bytes(public[4..8].try_into().unwrap());
        assert_eq!(low.wrapping_mul(inverse), u32::MAX);
        assert_eq!(terminal_signature(&key, &[0; 20]).unwrap().len(), 256);
        assert!(terminal_signature(&key, &[0; 19]).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&key).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn invalid_existing_key_is_rejected_without_replacing_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("adbkey.pem");
        fs::write(&path, b"invalid key").unwrap();
        assert_eq!(ensure_key(dir.path()).unwrap_err().code, "key_store");
        assert_eq!(fs::read(path).unwrap(), b"invalid key");
    }
}
