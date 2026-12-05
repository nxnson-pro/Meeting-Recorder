//! Pinned model files. Downloads happen elsewhere (only when the user asks); here we only
//! know what each file must be and verify it before use.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{AiError, Result};

/// A model file with its expected size and SHA-256 (from the Hugging Face LFS metadata).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: &'static str,
    pub file_name: &'static str,
    pub url: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
}

/// Default speech-to-text model: whisper large-v3-turbo, 5-bit quantised.
pub const WHISPER_TURBO_Q5: ModelSpec = ModelSpec {
    id: "whisper-large-v3-turbo-q5_0",
    file_name: "ggml-large-v3-turbo-q5_0.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
    size_bytes: 574_041_195,
    sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
};

/// Voice activity detection model used to skip silence.
pub const SILERO_VAD: ModelSpec = ModelSpec {
    id: "silero-vad-v5.1.2",
    file_name: "ggml-silero-v5.1.2.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin",
    size_bytes: 885_098,
    sha256: "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf",
};

/// Path of `spec` inside `models_dir`, after checking it exists with the expected size.
/// (Full hashing is slow for 574 MB, so call [`verify_sha256`] once after download.)
pub fn locate(models_dir: &Path, spec: &ModelSpec) -> Result<PathBuf> {
    let path = models_dir.join(spec.file_name);
    match std::fs::metadata(&path) {
        Ok(m) if m.len() == spec.size_bytes => Ok(path),
        Ok(_) => Err(AiError::ModelChecksum(path)),
        Err(_) => Err(AiError::ModelMissing(path)),
    }
}

/// Hex SHA-256 of a file, streamed.
pub fn sha256_hex(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Errors unless the file's SHA-256 equals the pinned value.
pub fn verify_sha256(path: &Path, spec: &ModelSpec) -> Result<()> {
    if sha256_hex(path)?.eq_ignore_ascii_case(spec.sha256) {
        Ok(())
    } else {
        Err(AiError::ModelChecksum(path.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: ModelSpec = ModelSpec {
        id: "t",
        file_name: "abc.bin",
        url: "https://example.invalid/abc.bin",
        size_bytes: 3,
        // sha256("abc")
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    };

    #[test]
    fn sha256_of_known_content() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("abc.bin");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(sha256_hex(&p).unwrap(), ABC.sha256);
        verify_sha256(&p, &ABC).unwrap();
    }

    #[test]
    fn checksum_mismatch_is_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("abc.bin");
        std::fs::write(&p, b"abd").unwrap();
        assert!(matches!(
            verify_sha256(&p, &ABC),
            Err(AiError::ModelChecksum(_))
        ));
    }

    #[test]
    fn locate_checks_presence_and_size() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            locate(dir.path(), &ABC),
            Err(AiError::ModelMissing(_))
        ));
        std::fs::write(dir.path().join("abc.bin"), b"ab").unwrap();
        assert!(matches!(
            locate(dir.path(), &ABC),
            Err(AiError::ModelChecksum(_))
        ));
        std::fs::write(dir.path().join("abc.bin"), b"abc").unwrap();
        assert_eq!(
            locate(dir.path(), &ABC).unwrap(),
            dir.path().join("abc.bin")
        );
    }

    #[test]
    fn pinned_specs_are_https_and_hex() {
        for spec in [WHISPER_TURBO_Q5, SILERO_VAD] {
            assert!(spec.url.starts_with("https://huggingface.co/"));
            assert_eq!(spec.sha256.len(), 64);
            assert!(spec.sha256.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }
}
