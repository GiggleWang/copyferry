//! The key pair of this computer. The public half is its name on the network.

use std::io::ErrorKind;
use std::path::Path;

use copyferry_core::fsutil::write_private;
use copyferry_core::{Error, Result};
use iroh::SecretKey;

const FILE: &str = "device.key";

/// Reads the key, or makes one the first time. A damaged file is an error: a
/// new key would silently end the pairing.
pub fn identity(dir: &Path) -> Result<SecretKey> {
    let path = dir.join(FILE);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let bytes: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
                Error::Config(format!(
                    "{FILE} 已损坏。删除 {} 后会生成新的密钥，需要重新配对",
                    path.display()
                ))
            })?;
            Ok(SecretKey::from_bytes(&bytes))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let key = SecretKey::from_bytes(&rand::random());
            write_private(&path, &key.to_bytes())?;
            Ok(key)
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_key_stays_the_same_and_private() {
        let d = tempfile::tempdir().unwrap();
        let first = identity(d.path()).unwrap();
        assert_eq!(identity(d.path()).unwrap().public(), first.public());
        let mode = std::fs::metadata(d.path().join(FILE)).unwrap();
        assert_eq!(mode.permissions().mode() & 0o777, 0o600);
        let other = tempfile::tempdir().unwrap();
        assert_ne!(identity(other.path()).unwrap().public(), first.public());
    }

    #[test]
    fn a_damaged_key_is_reported_and_left_alone() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(FILE), "short").unwrap();
        assert!(matches!(identity(d.path()), Err(Error::Config(_))));
        assert_eq!(std::fs::read(d.path().join(FILE)).unwrap(), b"short");
    }
}
