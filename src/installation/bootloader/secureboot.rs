//! Secure Boot (x86_64 UEFI, docs/SECUREBOOT.md): shim + MOK.
//!
//! The machine's firmware trusts Microsoft's keys, and Debian's shim is signed by them. The shim
//! trusts what the Machine Owner Key (MOK) list holds. `devtool secureboot-keys` makes a key,
//! the kernel and a standalone GRUB are signed with it at build time, and the installer asks the
//! shim to enroll the public part: at the next boot the shim's blue screen (MokManager) asks to
//! "Enroll MOK", and the one-time password shown at the end of the installation.
//!
//! The files are staged in the root filesystem by the build (devtool/src/secureboot.rs):
//! /usr/lib/senbit/secureboot/{shimx64.efi, mmx64.efi, grubx64.efi, senbit-mok.der}. The ISO
//! itself is NOT covered: start it with Secure Boot turned off.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use crate::installation::bootloader::platform;
use crate::log_info;

const DIRECTORY: &str = "usr/lib/senbit/secureboot";
const EFIVAR: &str = "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";

/// The one-time password of the MOK enrollment, shown at the end of the installation.
static PASSWORD: Mutex<Option<String>> = Mutex::new(None);

pub fn take_password() -> Option<String> {
    PASSWORD.lock().ok().and_then(|mut password| password.take())
}

/// Pure: the SecureBoot variable is 4 bytes of attributes then one byte, 1 when it is on.
pub fn is_enabled(variable: &[u8]) -> bool {
    variable.get(4) == Some(&1)
}

/// Secure Boot is on in the firmware (the EFI variables must be mounted).
pub fn firmware_enabled() -> bool {
    fs::read(EFIVAR).map(|bytes| is_enabled(&bytes)).unwrap_or(false)
}

fn staged(mount_point: &Path, name: &str) -> PathBuf {
    mount_point.join(DIRECTORY).join(name)
}

/// The signed files are in the new system (the build made them with a key).
pub fn available(mount_point: &Path) -> bool {
    [platform::SHIM, platform::MOK_MANAGER, platform::GRUB_EFI, "senbit-mok.der"]
        .iter()
        .all(|name| staged(mount_point, name).is_file())
}

/// Pure: "/dev/nvme0n1p1" -> ("/dev/nvme0n1", 1), "/dev/sda2" -> ("/dev/sda", 2).
pub fn split_partition(partition: &str) -> Option<(String, u32)> {
    let digits = partition.chars().rev().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits == partition.len() {
        return None;
    }
    let (head, number) = partition.split_at(partition.len() - digits);
    let number: u32 = number.parse().ok()?;
    let disk = if head.contains("nvme") || head.contains("mmcblk") {
        head.strip_suffix('p')?.to_string()
    } else {
        head.to_string()
    };
    Some((disk, number))
}

fn random_password() -> String {
    // 8 digits, from the kernel: typed once on the MokManager screen, then useless.
    let mut bytes = [0u8; 8];
    if let Ok(mut random) = fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = random.read_exact(&mut bytes);
    }
    bytes.iter().map(|b| char::from(b'0' + b % 10)).collect()
}

/// Puts the signed boot chain on the mounted ESP and asks the shim to enroll our key.
///
/// `dedicated`: the ESP is Senbit's, so the shim is also the fallback loader (EFI/BOOT/BOOTX64.EFI).
/// On a shared ESP the other systems' fallback is left alone and a firmware entry is added.
pub fn install(mount_point: &Path, esp: &Path, esp_partition: &Path, dedicated: bool) -> Result<()> {
    if !available(mount_point) {
        bail!(
            "Secure Boot is on, but this Senbit was built without a signing key \
             (devtool secureboot-keys, then rebuild). Turn Secure Boot off to install."
        );
    }

    let senbit = esp.join("EFI/Senbit");
    fs::create_dir_all(&senbit)?;
    for name in [platform::SHIM, platform::MOK_MANAGER, platform::GRUB_EFI] {
        fs::copy(staged(mount_point, name), senbit.join(name)).with_context(|| format!("cannot copy {name} to the ESP"))?;
    }

    if dedicated {
        let boot = esp.join("EFI/BOOT");
        fs::create_dir_all(&boot)?;
        fs::copy(staged(mount_point, platform::SHIM), boot.join(platform::FALLBACK_LOADER)).context("cannot write the fallback loader")?;
        fs::copy(staged(mount_point, platform::MOK_MANAGER), boot.join(platform::MOK_MANAGER)).context("cannot write MokManager")?;
    } else if let Some((disk, number)) = split_partition(&esp_partition.to_string_lossy()) {
        // The firmware entry points at the shim, not at GRUB (GRUB alone would not be trusted).
        let _ = Command::new("efibootmgr")
            .args(["--create", "--disk", &disk, "--part", &number.to_string(), "--label", "Senbit (Secure Boot)", "--loader", &format!("\\EFI\\Senbit\\{}", platform::SHIM)])
            .status();
    }

    // The key: `mokutil --import` asks twice for a one-time password.
    let password = random_password();
    let mut child = Command::new("mokutil")
        .arg("--import")
        .arg(staged(mount_point, "senbit-mok.der"))
        .stdin(Stdio::piped())
        .spawn()
        .context("cannot run mokutil (is it in the system?)")?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = write!(stdin, "{password}\n{password}\n");
    }
    if !child.wait()?.success() {
        bail!("mokutil could not enroll the key (are the EFI variables available?)");
    }

    log_info!("Secure Boot: the key is queued for enrollment.");
    if let Ok(mut slot) = PASSWORD.lock() {
        *slot = Some(password);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_secure_boot_variable_is_read() {
        assert!(is_enabled(&[6, 0, 0, 0, 1]));
        assert!(!is_enabled(&[6, 0, 0, 0, 0]));
        assert!(!is_enabled(&[]));
    }

    #[test]
    fn partitions_are_split() {
        assert_eq!(split_partition("/dev/sda2"), Some(("/dev/sda".into(), 2)));
        assert_eq!(split_partition("/dev/nvme0n1p1"), Some(("/dev/nvme0n1".into(), 1)));
        assert_eq!(split_partition("/dev/mmcblk0p12"), Some(("/dev/mmcblk0".into(), 12)));
        assert_eq!(split_partition("/dev/sda"), None);
    }

    #[test]
    fn the_password_is_eight_digits() {
        let password = random_password();
        assert_eq!(password.len(), 8);
        assert!(password.chars().all(|c| c.is_ascii_digit()));
    }
}
