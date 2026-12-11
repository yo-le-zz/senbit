//! `devtool pi-image`: a disk image of an INSTALLED Senbit that a Raspberry Pi 5 boots from an SD
//! card or a USB drive (docs/ARCH.md). It is not the installer: the system is written directly.
//!
//! No root and no loop mount: the filesystems are made from directories (`mke2fs -d`, `mcopy`)
//! and put in the image at fixed offsets.
//!
//!   partition 1  FAT32, 512 MiB  /boot/firmware: the Pi firmware, the kernel, the device trees,
//!                                the initramfs, config.txt and cmdline.txt
//!   partition 2  ext4, the rest  the root filesystem (build/rootfs)
//!
//! The firmware files are Raspberry Pi's own (not redistributed here):
//!   git clone --depth 1 https://github.com/raspberrypi/firmware third_party/rpi-firmware
//! (or $SENBIT_RPI_FIRMWARE). Build first, natively or with the cross compiler:
//!   devtool --arch aarch64 build kernel   (and the rest of the arm64 build, docs/ARCH.md)

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::host;
use crate::paths::Paths;
use crate::proc;
use crate::ui;

const FIRMWARE_ENV: &str = "SENBIT_RPI_FIRMWARE";
const BOOT_MIB: u64 = 512;
const START_MIB: u64 = 4;
/// MBR disk identifier: lets cmdline.txt say root=PARTUUID=<this>-02 without knowing the device.
const DISK_ID: &str = "5e4b17b1";
const DEFAULT_SIZE_MIB: u64 = 4096;

pub fn config_txt() -> String {
    "# Written by devtool pi-image\n\
     arm_64bit=1\n\
     kernel=Image\n\
     initramfs initramfs.cpio.gz followkernel\n\
     enable_uart=1\n\
     disable_splash=1\n\
     \n\
     # `reboot \"0 tryboot\"`: boots the previous version once (rollback).\n\
     [tryboot]\n\
     kernel=Image.old\n\
     initramfs initramfs.cpio.gz.old followkernel\n\
     [all]\n"
        .to_string()
}

pub fn cmdline_txt() -> String {
    format!("root=PARTUUID={DISK_ID}-02 rw rootwait console=serial0,115200 console=tty1 loglevel=3 net.ifnames=0 panic=10\n")
}

/// Pure: where each partition starts and how big it is, in MiB, for an image of `total` MiB.
pub fn layout(total_mib: u64) -> Result<[(u64, u64); 2]> {
    let root_start = START_MIB + BOOT_MIB;
    if total_mib < root_start + 512 {
        bail!("the image is too small: {total_mib} MiB (at least {} MiB)", root_start + 512);
    }
    Ok([(START_MIB, BOOT_MIB), (root_start, total_mib - root_start)])
}

fn firmware_dir(p: &Paths) -> Result<PathBuf> {
    let dir = std::env::var_os(FIRMWARE_ENV).map(PathBuf::from).unwrap_or_else(|| p.r("third_party/rpi-firmware"));
    let boot = dir.join("boot");
    if !boot.join("start4.elf").is_file() {
        bail!(
            "the Raspberry Pi firmware is not at {}.\n  git clone --depth 1 https://github.com/raspberrypi/firmware {}\n(or set ${FIRMWARE_ENV})",
            dir.display(),
            p.r("third_party/rpi-firmware").display()
        );
    }
    Ok(boot)
}

/// What the Pi firmware needs from the `boot/` of Raspberry Pi's repository: the stage files, the
/// device trees of the Pi 4 and 5, the overlays. Their own kernels are not copied.
fn stage_firmware(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let wanted = (name.starts_with("start") || name.starts_with("fixup") || name == "bootcode.bin")
            || (name.starts_with("bcm27") || name.starts_with("bcm2712")) && name.ends_with(".dtb");
        if path.is_file() && wanted {
            fs::copy(&path, target.join(&name))?;
        }
    }
    let overlays = source.join("overlays");
    if overlays.is_dir() {
        fs::create_dir_all(target.join("overlays"))?;
        for entry in fs::read_dir(&overlays)?.flatten() {
            if entry.path().is_file() {
                fs::copy(entry.path(), target.join("overlays").join(entry.file_name()))?;
            }
        }
    }
    Ok(())
}

pub fn build(p: &Paths) -> Result<()> {
    for tool in ["mke2fs", "mkfs.vfat", "mcopy", "parted", "truncate", "dd", "fakeroot", "fdisk"] {
        if !host::has_tool(tool) {
            bail!("{tool} is needed (packages e2fsprogs, dosfstools, mtools, parted, fakeroot, fdisk)");
        }
    }

    let rootfs = p.rootfs_dir();
    let kernel = p.kernel_image();
    let initramfs = p.initramfs();
    for (what, path) in [("the root filesystem (devtool build rootfs)", &rootfs), ("the kernel image", &kernel), ("the initramfs", &initramfs)] {
        if !path.exists() {
            bail!("{what} not found: {}", path.display());
        }
    }

    let total_mib: u64 = std::env::var("SENBIT_IMAGE_SIZE_MIB").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_SIZE_MIB);
    let [(boot_start, boot_size), (root_start, root_size)] = layout(total_mib)?;

    let work = p.r("build/pi-image");
    let _ = fs::remove_dir_all(&work);
    let stage = work.join("firmware");
    stage_firmware(&firmware_dir(p)?, &stage)?;
    fs::copy(&kernel, stage.join("Image")).context("cannot copy the kernel")?;
    fs::copy(&initramfs, stage.join("initramfs.cpio.gz")).context("cannot copy the initramfs")?;
    fs::write(stage.join("config.txt"), config_txt())?;
    fs::write(stage.join("cmdline.txt"), cmdline_txt())?;

    ui::info("Making the filesystems...");
    let boot_img = work.join("boot.img");
    let root_img = work.join("root.img");
    proc::run(host::command("mkfs.vfat").args(["-F", "32", "-C"]).arg(&boot_img).arg((boot_size * 1024).to_string()))?;
    for entry in fs::read_dir(&stage)?.flatten() {
        proc::run(host::command("mcopy").args(["-i"]).arg(&boot_img).arg("-s").arg(entry.path()).arg("::"))?;
    }
    proc::run(host::command("truncate").args(["-s", &format!("{root_size}M")]).arg(&root_img))?;
    // The files of the build belong to whoever ran it: under fakeroot they are root's, and
    // mke2fs -d writes that into the image (login, sudo and sshd refuse anything else).
    proc::run(host::command("fakeroot").arg("sh").arg("-c").arg(format!(
        "chown -R 0:0 '{rootfs}' && mke2fs -t ext4 -F -q -d '{rootfs}' '{image}'",
        rootfs = rootfs.display(),
        image = root_img.display()
    )))?;

    ui::info("Assembling the image...");
    let image = p.r("dist/senbit-pi.img");
    fs::create_dir_all(image.parent().unwrap())?;
    let _ = fs::remove_file(&image);
    proc::run(host::command("truncate").args(["-s", &format!("{total_mib}M")]).arg(&image))?;
    proc::run(host::command("parted").args(["-s"]).arg(&image).args([
        "mklabel", "msdos", "mkpart", "primary", "fat32", &format!("{boot_start}MiB"), &format!("{}MiB", boot_start + boot_size),
        "set", "1", "lba", "on", "mkpart", "primary", "ext4", &format!("{root_start}MiB"), "100%",
    ]))?;
    proc::run(host::command("sh").arg("-c").arg(format!("printf 'x\\ni\\n0x{DISK_ID}\\nr\\nw\\n' | fdisk '{}' >/dev/null", image.display())))?;
    for (file, start) in [(&boot_img, boot_start), (&root_img, root_start)] {
        proc::run(
            host::command("dd")
                .arg(format!("if={}", file.display()))
                .arg(format!("of={}", image.display()))
                .args(["bs=1M", "conv=notrunc"])
                .arg(format!("seek={start}")),
        )?;
    }

    let sum = crate::checksum::write_sidecar(&image)?;
    ui::ok(format!("Image: {}  (checksum: {})", image.display(), sum.display()));
    println!("Write it to a card with:  sudo dd if={} of=/dev/sdX bs=4M status=progress conv=fsync", image.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_partitions_follow_each_other() {
        let [(boot_start, boot_size), (root_start, root_size)] = layout(4096).unwrap();
        assert_eq!(boot_start, 4);
        assert_eq!(root_start, boot_start + boot_size);
        assert_eq!(root_start + root_size, 4096);
        assert!(layout(600).is_err());
    }

    #[test]
    fn the_command_line_names_the_root_by_partuuid() {
        assert!(cmdline_txt().starts_with("root=PARTUUID=5e4b17b1-02 rw rootwait"));
        assert!(config_txt().contains("[tryboot]\nkernel=Image.old"));
    }
}
