#![forbid(unsafe_code)]

use std::{fs, path::Path, sync::Arc};

use crisp_history::*;

fn assert_no_cleartext(root: &Path, markers: &[&[u8]]) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            assert_no_cleartext(&path, markers)?;
        } else {
            let bytes = fs::read(&path)?;
            for marker in markers {
                assert!(
                    !bytes.windows(marker.len()).any(|w| w == *marker),
                    "cleartext in {path:?}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn key_check_and_row_binding_reject_wrong_password_and_substitution() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let key = VaultKey::open_or_create(dir.path(), "sample high entropy key material")?;
    let secret = b"private payload 64b5";
    let sealed = key.seal_row("native", 17, secret)?;
    assert_ne!(key.seal_row("native", 17, secret)?, sealed);
    assert!(key.open_row("ocr", 17, &sealed).is_err());
    assert!(key.open_row("native", 18, &sealed).is_err());
    assert!(key.open_row("native", 17, &sealed[..12]).is_err());
    let other = VaultKey::open_or_create(dir.path(), "sample high entropy key material")?;
    assert_eq!(other.open_row("native", 17, &sealed)?.as_slice(), secret);
    assert!(matches!(
        VaultKey::open_or_create(dir.path(), "different"),
        Err(Error::Authentication)
    ));
    assert!(VaultKey::open_or_create(dir.path(), "").is_err());
    assert_no_cleartext(dir.path(), &[b"sample high entropy key material"])
}

#[test]
fn encrypted_blobs_authenticate_every_chunk_and_deduplicate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let key = Arc::new(VaultKey::open_or_create(dir.path(), "test key")?);
    let store = EncryptedBlobStore::new(dir.path().join("blobs"), key)?;
    let secret = b"private capture 8938";
    let bytes = secret.repeat(7000);
    let hash = store.publish(&bytes)?;
    assert_eq!(store.publish(&bytes)?, hash);
    assert_eq!(fs::read_dir(dir.path().join("blobs"))?.count(), 1);
    assert_eq!(&*store.open(hash)?, bytes);
    assert!(store.open(store.publish(&[])?)?.is_empty());
    assert_no_cleartext(dir.path(), &[secret])?;
    let path = dir.path().join("blobs").join(hash.to_hex().as_str());
    let mut encrypted = fs::read(&path)?;
    let end = encrypted.len() - 1;
    encrypted[end] ^= 1;
    fs::write(&path, &encrypted)?;
    assert!(matches!(store.open(hash), Err(Error::Authentication)));
    assert!(store.publish(&bytes).is_err());
    fs::write(&path, &encrypted[..end])?;
    assert!(store.open(hash).is_err());
    Ok(())
}
