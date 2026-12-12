//! Raspberry Pi 5 (arm64): no GRUB, no UEFI. The firmware of the Pi reads a FAT partition
//! (/boot/firmware) holding config.txt, cmdline.txt, the kernel, the device tree and the initramfs
//! (docs/ARCH.md). The root filesystem is ext4 on partition 2, as everywhere else.
//!
//! Rollback: the firmware's `tryboot` mode reads the `[tryboot]` section of config.txt, so the
//! previous kernel and initramfs (`*.old`) are the one-shot fallback (`reboot "0 tryboot"`).
//!
//! The files of the firmware partition (start*.elf, the device trees, the kernel) come from the
//! live system's own /boot/firmware: the Pi image of Senbit carries them. Written, not tested on
//! a real Pi.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::log_info;

pub const FIRMWARE_DIR: &str = "boot/firmware";
const LIVE_FIRMWARE: &str = "/boot/firmware";
const KERNEL: &str = "Image";
const INITRAMFS: &str = "initramfs.cpio.gz";

/// A Raspberry Pi: the device tree says so. (The Pi has no /sys/firmware/efi.)
pub fn is_raspberry_pi() -> bool {
    fs::read("/proc/device-tree/model")
        .map(|model| model_is_pi(&model))
        .unwrap_or(false)
}

/// Pure: the model is a NUL-terminated string, "Raspberry Pi 5 Model B Rev 1.0".
pub fn model_is_pi(model: &[u8]) -> bool {
    String::from_utf8_lossy(model).contains("Raspberry Pi")
}

pub fn config_txt() -> String {
    format!(
        "# Written by the Senbit installer\n\
         arm_64bit=1\n\
         kernel={KERNEL}\n\
         initramfs {INITRAMFS} followkernel\n\
         enable_uart=1\n\
         disable_splash=1\n\
         \n\
         # `reboot \"0 tryboot\"`: boots the previous version once (rollback).\n\
         [tryboot]\n\
         kernel={KERNEL}.old\n\
         initramfs {INITRAMFS}.old followkernel\n\
         [all]\n"
    )
}

pub fn cmdline_txt(root_uuid: &str) -> String {
    format!(
        "root=UUID={root_uuid} rw rootwait console=serial0,115200 console=tty1 loglevel=3 net.ifnames=0 panic=10\n"
    )
}

/// Copies the firmware files of the live system, then writes config.txt and cmdline.txt.
pub fn install(mount_point: &Path, root_uuid: &str) -> Result<()> {
    let target = mount_point.join(FIRMWARE_DIR);
    fs::create_dir_all(&target)?;

    let source = Path::new(LIVE_FIRMWARE);
    if !source.is_dir() {
        bail!("{LIVE_FIRMWARE} not found: the Raspberry Pi image of Senbit must carry the firmware files");
    }

    for entry in fs::read_dir(source)?.flatten() {
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if name_text == "config.txt" || name_text == "cmdline.txt" || !entry.path().is_file() {
            continue;
        }
        fs::copy(entry.path(), target.join(&name)).with_context(|| format!("cannot copy {name_text}"))?;
    }

    for needed in [KERNEL, INITRAMFS] {
        if !target.join(needed).is_file() {
            bail!("{needed} is missing from {LIVE_FIRMWARE}: nothing to boot");
        }
    }

    fs::write(target.join("config.txt"), config_txt())?;
    fs::write(target.join("cmdline.txt"), cmdline_txt(root_uuid))?;
    log_info!("Raspberry Pi firmware partition written ({})", target.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_is_recognised() {
        assert!(model_is_pi(b"Raspberry Pi 5 Model B Rev 1.0\0"));
        assert!(!model_is_pi(b"QEMU virt\0"));
    }

    #[test]
    fn config_has_the_tryboot_fallback() {
        let text = config_txt();
        assert!(text.contains("arm_64bit=1"));
        assert!(text.contains("[tryboot]\nkernel=Image.old"));
        assert!(text.trim_end().ends_with("[all]"));
    }

    #[test]
    fn cmdline_names_the_root() {
        let text = cmdline_txt("abcd-1234");
        assert!(text.starts_with("root=UUID=abcd-1234 rw rootwait"));
        assert!(text.ends_with('\n'));
    }
}
