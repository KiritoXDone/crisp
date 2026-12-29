//! Opt-in authenticated storage. Vault metadata holds a format/version,
//! random salt and an authenticated key check. Keep the passphrase in the
//! caller's protected storage and use a high-entropy generated passphrase.
//! The v1 stretching function is CPU-bound, not memory-hard.

use std::{
    fs::File,
    io::{self, Read, Write},
    ops::Deref,
    path::Path,
    sync::Arc,
};

use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use memmap2::MmapMut;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    Error, Hash, Result,
    blobs::{self, Store},
};

const MAGIC: &[u8; 8] = b"CRISPV01";
pub(crate) const PENDING_META: &str = "vault.meta.pending";
pub(crate) const OVERHEAD: usize = 12 + 16; // nonce, authentication tag
const CHUNK: usize = 64 * 1024;

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0; N];
    getrandom::fill(&mut buf).map_err(|_| io::Error::other("OS randomness unavailable"))?;
    Ok(buf)
}

/// No Debug, serialization or unprotected key accessor.
pub struct VaultKey(Zeroizing<[u8; 32]>);

impl VaultKey {
    /// One PBKDF2 block with keyed BLAKE3 as the PRF. Normalize the variable
    /// length password to the PRF's 32-byte key size. Feed the stretched
    /// output, never the password, to the domain-separated BLAKE3 KDF.
    fn derive(password: &[u8], salt: &[u8]) -> Self {
        let key = Zeroizing::new(blake3::hash(password));
        let mut block = [0; 36];
        block[..32].copy_from_slice(salt);
        block[32..].copy_from_slice(&1u32.to_be_bytes());
        let mut u = Zeroizing::new(blake3::keyed_hash(key.as_bytes(), &block));
        let mut sum = Zeroizing::new(*u.as_bytes());
        for _ in 1..600_000 {
            *u = blake3::keyed_hash(key.as_bytes(), u.as_bytes());
            for (dst, src) in sum.iter_mut().zip(u.as_bytes()) {
                *dst ^= src;
            }
        }
        Self(Zeroizing::new(blake3::derive_key(
            "Crisp history vault 2026-12-29 v1",
            sum.as_ref(),
        )))
    }

    /// Publish metadata without replacing another writer's key check.
    pub fn open_or_create(
        directory: impl AsRef<Path>,
        passphrase: impl AsRef<[u8]>,
    ) -> Result<Self> {
        let root = directory.as_ref();
        let allow_create =
            !root.join(PENDING_META).try_exists()? && !root.join("history.vault").try_exists()?;
        Self::metadata(root, passphrase.as_ref(), "vault.meta", allow_create)
    }

    pub(crate) fn metadata(
        root: &Path,
        password: &[u8],
        name: &str,
        allow_create: bool,
    ) -> Result<Self> {
        if password.is_empty() {
            return Err(Error::Invalid("empty vault passphrase"));
        }
        blobs::private_dir(root)?;
        let path = root.join(name);
        if path.try_exists()? {
            if !path.symlink_metadata()?.is_file() {
                return Err(Error::Authentication);
            }
            let mut file = File::open(path)?;
            let mut buf = [0; 40 + OVERHEAD];
            if file.metadata()?.len() != buf.len() as u64 {
                return Err(Error::Authentication);
            }
            file.read_exact(&mut buf)?;
            if &buf[..8] != MAGIC {
                return Err(Error::Authentication);
            }
            let key = Self::derive(password, &buf[8..40]);
            key.open(&buf[..40], &buf[40..])?;
            return Ok(key);
        }
        if !allow_create {
            return Err(Error::Authentication);
        }
        let mut header = [0; 40];
        header[..8].copy_from_slice(MAGIC);
        header[8..].copy_from_slice(&random::<32>()?);
        let key = Self::derive(password, &header[8..]);
        let mut tmp = tempfile::NamedTempFile::new_in(root)?;
        tmp.write_all(&header)?;
        tmp.write_all(&key.seal(&header, &[])?)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(root)?.sync_all()?;
        Ok(key)
    }

    /// A fresh 96-bit nonce is prefixed to each authenticated ciphertext.
    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
        let nonce = random::<12>()?;
        let cipher = ChaCha20Poly1305::new((&*self.0).into());
        let encrypted = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| Error::Authentication)?;
        let mut result = Vec::with_capacity(12 + encrypted.len());
        result.extend_from_slice(&nonce);
        result.extend_from_slice(&encrypted);
        Ok(result)
    }

    pub fn open(&self, aad: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        if ciphertext.len() < OVERHEAD {
            return Err(Error::Authentication);
        }
        let (nonce, msg) = ciphertext.split_at(12);
        ChaCha20Poly1305::new((&*self.0).into())
            .decrypt(Nonce::from_slice(nonce), Payload { msg, aad })
            .map(Zeroizing::new)
            .map_err(|_| Error::Authentication)
    }

    pub fn seal_row(&self, table: &str, id: u64, bytes: &[u8]) -> Result<Vec<u8>> {
        self.seal(&row_aad(table, id), bytes)
    }

    pub fn open_row(&self, table: &str, id: u64, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        self.open(&row_aad(table, id), bytes)
    }
}

fn row_aad(table: &str, id: u64) -> Vec<u8> {
    [b"row/".as_slice(), table.as_bytes(), &id.to_le_bytes()].concat()
}

/// An anonymous mapping. Vault reads never create a decrypted temporary file.
pub struct BlobBytes {
    mapping: MmapMut,
    len: usize,
}

impl BlobBytes {
    pub(crate) fn new(len: usize) -> Result<Self> {
        Ok(Self {
            mapping: MmapMut::map_anon(len.max(1))?,
            len,
        })
    }

    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.mapping[..self.len]
    }
}

impl AsRef<[u8]> for BlobBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl Deref for BlobBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.mapping[..self.len]
    }
}

impl Drop for BlobBytes {
    fn drop(&mut self) {
        self.bytes_mut().zeroize();
    }
}

/// Standalone encrypted content-addressed originals. Identical content
/// deduplicates within the directory. Use a separate directory per key.
pub struct EncryptedBlobStore(Store);

impl EncryptedBlobStore {
    pub fn new(directory: impl AsRef<Path>, key: impl Into<Arc<VaultKey>>) -> Result<Self> {
        Ok(Self(Store::encrypted(
            directory.as_ref().to_owned(),
            key.into(),
            "blobs",
        )?))
    }

    pub fn publish(&self, bytes: &[u8]) -> Result<Hash> {
        self.0.publish(bytes)
    }

    pub fn open(&self, hash: Hash) -> Result<BlobBytes> {
        self.0.read(hash)
    }
}

pub(crate) struct BlobCipher {
    pub key: Arc<VaultKey>,
    pub domain: &'static str,
}

impl BlobCipher {
    fn aad(&self, hash: Hash, len: usize, ordinal: usize) -> Vec<u8> {
        [
            b"file/".as_slice(),
            self.domain.as_bytes(),
            hash.as_bytes(),
            &(len as u64).to_le_bytes(),
            &(ordinal as u64).to_le_bytes(),
        ]
        .concat()
    }

    // Authenticate the length and position of every chunk, including a
    // single empty chunk for zero-byte formats. Keep scratch space bounded.
    pub fn write(&self, out: &mut File, hash: Hash, bytes: &[u8]) -> Result<()> {
        let len = bytes.len();
        out.write_all(&(len as u64).to_le_bytes())?;
        for i in 0..len.div_ceil(CHUNK).max(1) {
            let part = &bytes[i * CHUNK..len.min((i + 1) * CHUNK)];
            out.write_all(&self.key.seal(&self.aad(hash, len, i), part)?)?;
        }
        Ok(())
    }

    pub fn read(&self, mut file: File, hash: Hash) -> Result<BlobBytes> {
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let len = usize::try_from(u64::from_le_bytes(header)).map_err(|_| Error::Authentication)?;
        let chunks = len.div_ceil(CHUNK).max(1);
        let expected = len
            .checked_add(chunks * OVERHEAD)
            .and_then(|n| n.checked_add(8))
            .ok_or(Error::Authentication)?;
        if file.metadata()?.len() != expected as u64 {
            return Err(Error::Authentication);
        }
        let mut buf = vec![0; CHUNK.min(len) + OVERHEAD];
        let mut read_chunk = |i: usize| {
            let part_len = (len - i * CHUNK).min(CHUNK);
            let ciphertext = &mut buf[..part_len + OVERHEAD];
            file.read_exact(ciphertext)?;
            self.key.open(&self.aad(hash, len, i), ciphertext)
        };
        // Authenticate the declared size before reserving a large mapping.
        let first = read_chunk(0)?;
        let mut result = BlobBytes::new(len)?;
        result.bytes_mut()[..first.len()].copy_from_slice(&first);
        for (i, part) in result.bytes_mut().chunks_mut(CHUNK).enumerate().skip(1) {
            part.copy_from_slice(&read_chunk(i)?);
        }
        if blake3::hash(&result) != hash {
            return Err(Error::CorruptBlob(hash));
        }
        Ok(result)
    }
}
