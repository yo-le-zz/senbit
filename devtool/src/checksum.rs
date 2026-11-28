//! SHA-256 sums of what `devtool` produces (ISO, disk images), in the format of `sha256sum`:
//! `sha256sum -c senbit.iso.sha256` checks a download.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

/// The SHA-256 of a file, as 64 hexadecimal digits (read in blocks: images are big).
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut block = vec![0u8; 1 << 20];

    loop {
        let read = file.read(&mut block).with_context(|| format!("cannot read {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&block[..read]);
    }

    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Writes `<file>.sha256` next to the file and returns its path.
pub fn write_sidecar(path: &Path) -> Result<PathBuf> {
    let sum = sha256_file(path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();

    let mut sidecar = path.as_os_str().to_owned();
    sidecar.push(".sha256");
    let sidecar = PathBuf::from(sidecar);

    std::fs::write(&sidecar, format!("{sum}  {name}\n"))
        .with_context(|| format!("cannot write {}", sidecar.display()))?;
    Ok(sidecar)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sum_of_a_known_text_is_right() {
        let dir = std::env::temp_dir().join(format!("senbit-checksum-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("abc.txt");
        std::fs::write(&file, "abc").unwrap();

        assert_eq!(
            sha256_file(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let sidecar = write_sidecar(&file).unwrap();
        let text = std::fs::read_to_string(&sidecar).unwrap();
        assert!(text.ends_with("  abc.txt\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
