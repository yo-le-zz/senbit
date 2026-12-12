use anyhow::{Context, Result, bail};
use colored::Colorize;

use std::ffi::CString;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::filesystem::disk::detect_disks;
use crate::installation::bootloader::others::{OtherSystem, detect_uefi};
use crate::installation::bootloader::platform;
use crate::installation::bootloader::secureboot;
use crate::{log_info, log_warn};

const EFI_BOOTLOADER_ID: &str = "Senbit";
const GRUB_EFI_PLATFORM_PATHS: &[&str] = platform::GRUB_EFI_DIRS;

const GRUB_INSTALL_PATHS: &[&str] = &[
    "/usr/sbin/grub-install",
    "/usr/bin/grub-install",
    "/usr/sbin/grub2-install",
    "/usr/bin/grub2-install",
];

/// Whose ESP the bootloader uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EspMode {
    /// The installer created (and formatted) the ESP: Senbit owns it, the fallback loader
    /// EFI/BOOT/BOOTX64.EFI is written, and no NVRAM entry is needed.
    Dedicated,
    /// Dual boot: the ESP already belongs to Windows or another Linux. Nothing is formatted, the
    /// fallback loader is only written if there is none, and an NVRAM entry is registered with
    /// efibootmgr (through grub-install) so that Senbit shows up in the firmware menu.
    Shared,
}

fn find_grub_efi_platform_dir() -> Result<PathBuf> {
    for path in GRUB_EFI_PLATFORM_PATHS {
        let directory = Path::new(path);

        if directory.is_dir() {
            return Ok(directory.to_path_buf());
        }
    }

    bail!(
        "GRUB EFI modules not found. Checked: {}. \
         The live system must include GRUB EFI modules.",
        GRUB_EFI_PLATFORM_PATHS.join(", ")
    );
}

fn find_grub_install() -> Result<PathBuf> {
    for path in GRUB_INSTALL_PATHS {
        let executable = Path::new(path);

        if executable.is_file() {
            return Ok(executable.to_path_buf());
        }
    }

    bail!(
        "grub-install executable not found. Checked: {}",
        GRUB_INSTALL_PATHS.join(", ")
    );
}

fn check_uefi_environment() -> Result<()> {
    if !Path::new("/sys/firmware/efi").exists() {
        bail!("System was not booted in UEFI mode");
    }

    Ok(())
}

fn partition_path(disk: &str, number: u32) -> String {
    if disk.contains("nvme") || disk.contains("mmcblk") {
        format!("{}p{}", disk, number)
    } else {
        format!("{}{}", disk, number)
    }
}

/*
 * Finds the EFI System Partition with `parted -sm <disk> print`.
 * parted reads the disk directly: no lsblk / udev needed.
 *
 * Example output:
 *   BYT;
 *   /dev/sda:21.5GB:scsi:512:512:gpt:QEMU HARDDISK:;
 *   1:1049kB:538MB:537MB:fat32:ESP:boot, esp;
 *   2:538MB:21.5GB:20.9GB:ext4:primary:;
 *
 * Partition lines: field 0 = number, field 6 = flags.
 */
fn find_efi_partition(disk: &Path) -> Result<PathBuf> {
    let disk_str = disk.to_str().context("Invalid disk path")?;

    let output = Command::new("parted")
        .args(["-sm", disk_str, "print"])
        .output()
        .context("Failed to execute parted")?;

    if !output.status.success() {
        bail!(
            "parted could not read the partition table of {}",
            disk.display()
        );
    }

    let text = String::from_utf8_lossy(&output.stdout);

    for raw in text.lines() {
        let line = raw.trim().trim_end_matches(';');

        let is_partition_line = line.chars().next().map_or(false, |c| c.is_ascii_digit());

        if !is_partition_line {
            continue;
        }

        let fields: Vec<&str> = line.split(':').collect();

        let number: u32 = match fields.first().and_then(|n| n.parse().ok()) {
            Some(n) => n,
            None => continue,
        };

        let flags = fields.get(6).copied().unwrap_or("");

        if flags.split(',').any(|f| f.trim() == "esp") {
            return Ok(PathBuf::from(partition_path(disk_str, number)));
        }
    }

    bail!("EFI System Partition not found on {}", disk.display());
}

/// Dual boot: the ESP of the chosen disk, or else the first one found on any disk (Windows is
/// often on another disk than the one Senbit goes to).
pub fn find_shared_efi_partition(disk: &Path) -> Result<PathBuf> {
    if let Ok(partition) = find_efi_partition(disk) {
        return Ok(partition);
    }

    for name in detect_disks() {
        let other = PathBuf::from(format!("/dev/{name}"));
        if other == disk {
            continue;
        }
        if let Ok(partition) = find_efi_partition(&other) {
            return Ok(partition);
        }
    }

    bail!("no EFI System Partition found on any disk")
}

/// grub-install registers the boot entry through efibootmgr, which needs the EFI variables.
/// Best effort: already mounted, or not supported by the kernel, is not an error here.
pub(crate) fn mount_efivarfs() {
    let (Ok(source), Ok(target), Ok(fstype)) = (
        CString::new("efivarfs"),
        CString::new("/sys/firmware/efi/efivars"),
        CString::new("efivarfs"),
    ) else {
        return;
    };

    unsafe {
        libc::mount(source.as_ptr(), target.as_ptr(), fstype.as_ptr(), 0, std::ptr::null());
    }
}

/*
 * A FAT32 boot sector holds the string "FAT32   " at offset 82.
 * Reading it ourselves avoids lsblk / blkid.
 */
fn validate_efi_partition(partition: &Path) -> Result<()> {
    let mut file = fs::File::open(partition)
        .with_context(|| format!("Failed to open {}", partition.display()))?;

    let mut sector = [0u8; 512];

    file.read_exact(&mut sector)
        .with_context(|| format!("Failed to read {}", partition.display()))?;

    if &sector[82..90] != b"FAT32   " {
        bail!(
            "EFI partition {} is not formatted as FAT32",
            partition.display()
        );
    }

    Ok(())
}

fn efi_mount_path(mount_point: &Path) -> PathBuf {
    mount_point.join("boot/efi")
}

fn mount_vfat(source: &Path, target: &Path) -> Result<()> {
    let src = CString::new(source.as_os_str().as_bytes())?;
    let tgt = CString::new(target.as_os_str().as_bytes())?;
    let fstype = CString::new("vfat")?;

    let ret = unsafe {
        libc::mount(
            src.as_ptr(),
            tgt.as_ptr(),
            fstype.as_ptr(),
            0,
            std::ptr::null(),
        )
    };

    if ret != 0 {
        bail!(
            "mount {} on {} failed: {} \
             (if this says 'No such device', enable CONFIG_VFAT_FS, \
             CONFIG_FAT_FS, CONFIG_NLS_CODEPAGE_437 and \
             CONFIG_NLS_ISO8859_1 in the kernel)",
            source.display(),
            target.display(),
            std::io::Error::last_os_error()
        );
    }

    Ok(())
}

fn mount_efi_partition(efi_partition: &Path, mount_point: &Path) -> Result<PathBuf> {
    validate_efi_partition(efi_partition)?;

    let efi_directory = efi_mount_path(mount_point);

    fs::create_dir_all(&efi_directory).context("Failed to create /boot/efi")?;

    log_info!(
        "{}",
        format!(
            "Mounting EFI partition {} on {}...",
            efi_partition.display(),
            efi_directory.display()
        )
        .cyan()
    );

    mount_vfat(efi_partition, &efi_directory)?;

    Ok(efi_directory)
}

fn verify_efi_mount(efi_directory: &Path) -> Result<()> {
    let mounts = fs::read_to_string("/proc/mounts").context("Failed to read /proc/mounts")?;

    let target = efi_directory.to_str().context("Invalid EFI mount point")?;

    let mounted = mounts
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some(target));

    if !mounted {
        bail!(
            "EFI partition is not mounted at {}",
            efi_directory.display()
        );
    }

    Ok(())
}

fn prepare_efi_directories(efi_directory: &Path) -> Result<()> {
    fs::create_dir_all(efi_directory.join("EFI").join(EFI_BOOTLOADER_ID))?;

    fs::create_dir_all(efi_directory.join("EFI").join("BOOT"))?;

    Ok(())
}

fn install_grub(mount_point: &Path, efi_directory: &Path, nvram: bool) -> Result<()> {
    let grub_platform_dir = find_grub_efi_platform_dir()?;
    let grub_install = find_grub_install()?;

    log_info!(
        "{}",
        format!("Using GRUB modules: {}", grub_platform_dir.display()).cyan()
    );

    let boot_directory = mount_point.join("boot");

    log_info!("{}", "Installing GRUB for x86_64 UEFI...".cyan());

    /*
     * Dedicated ESP: --no-nvram (not needed to boot, the fallback loader EFI/BOOT/BOOTX64.EFI
     * is created below). Shared ESP: the entry is registered in the firmware, because the
     * fallback loader belongs to the other system; when efibootmgr fails, grub-install is run
     * again without it and the user is told.
     */
    let target_arg = format!("--target={}", platform::GRUB_EFI_TARGET);
    let run = |no_nvram: bool| -> Result<bool> {
        let mut command = Command::new(&grub_install);
        command.args([
            target_arg.as_str(),
            "--efi-directory",
            efi_directory.to_str().context("Invalid EFI directory")?,
            "--boot-directory",
            boot_directory.to_str().context("Invalid boot directory")?,
            "--bootloader-id",
            EFI_BOOTLOADER_ID,
            "--recheck",
        ]);
        if no_nvram {
            command.arg("--no-nvram");
        }
        let status = command.status().with_context(|| {
            format!(
                "Failed to execute /usr/sbin/grub-install: {}",
                std::io::Error::last_os_error()
            )
        })?;
        Ok(status.success())
    };

    if nvram {
        if run(false)? {
            return Ok(());
        }
        log_warn!(
            "grub-install could not register the boot entry in the firmware (efibootmgr). \
             Installing without it: add the 'Senbit' entry from the firmware menu."
        );
    }

    if !run(true)? {
        bail!("grub-install failed");
    }

    Ok(())
}

fn verify_grub_installation(efi_directory: &Path) -> Result<()> {
    let loader = efi_directory
        .join("EFI")
        .join(EFI_BOOTLOADER_ID)
        .join(platform::GRUB_EFI);

    if !loader.exists() {
        bail!("GRUB EFI loader was not found: {}", loader.display());
    }

    Ok(())
}

fn create_fallback_loader(efi_directory: &Path, overwrite: bool) -> Result<()> {
    let source = efi_directory
        .join("EFI")
        .join(EFI_BOOTLOADER_ID)
        .join(platform::GRUB_EFI);

    let fallback = efi_directory.join("EFI").join("BOOT").join(platform::FALLBACK_LOADER);

    if !source.exists() {
        bail!("GRUB loader does not exist: {}", source.display());
    }

    // The fallback loader of a shared ESP is another system's: never replace it.
    if !overwrite && fallback.exists() {
        log_info!("Keeping the existing fallback loader {}", fallback.display());
        return Ok(());
    }

    fs::copy(&source, &fallback).context("Failed to create UEFI fallback loader")?;

    Ok(())
}

fn unmount_efi_partition(efi_directory: &Path) -> Result<()> {
    log_info!("{}", "Unmounting EFI partition...".cyan());

    let tgt = CString::new(efi_directory.as_os_str().as_bytes())?;

    let ret = unsafe { libc::umount(tgt.as_ptr()) };

    if ret != 0 {
        bail!(
            "Failed to unmount EFI partition: {}",
            std::io::Error::last_os_error()
        );
    }

    Ok(())
}

pub fn install_uefi(
    mount_point: &Path,
    disk: &Path,
    mode: EspMode,
    force_secure_boot: bool,
) -> Result<Vec<OtherSystem>> {
    log_info!("{}", "Setting up UEFI bootloader...".cyan().bold());

    check_uefi_environment()?;

    log_info!("{}", "Searching for EFI System Partition...".cyan());

    let efi_partition = match mode {
        EspMode::Dedicated => find_efi_partition(disk)?,
        EspMode::Shared => find_shared_efi_partition(disk)?,
    };

    log_info!(
        "{}",
        format!("EFI System Partition found: {}", efi_partition.display())
            .green()
            .bold()
    );

    let efi_directory = mount_efi_partition(&efi_partition, mount_point)?;

    verify_efi_mount(&efi_directory)?;

    // Looked for BEFORE GRUB adds its own directory.
    let others = if mode == EspMode::Shared { detect_uefi(&efi_directory) } else { Vec::new() };
    for other in &others {
        log_info!("Other system found: {} ({})", other.title, other.file);
    }

    // Needed by efibootmgr (shared ESP) and to know whether Secure Boot is on.
    mount_efivarfs();
    let secure = force_secure_boot || secureboot::firmware_enabled();

    prepare_efi_directories(&efi_directory)?;

    install_grub(mount_point, &efi_directory, mode == EspMode::Shared)?;

    verify_grub_installation(&efi_directory)?;

    if secure {
        // The signed chain replaces what grub-install just wrote: shim -> signed GRUB -> signed kernel.
        log_info!("Secure Boot: installing shim and the signed GRUB");
        secureboot::install(mount_point, &efi_directory, &efi_partition, mode == EspMode::Dedicated)?;
    } else {
        create_fallback_loader(&efi_directory, mode == EspMode::Dedicated)?;
    }

    unmount_efi_partition(&efi_directory)?;

    log_info!(
        "{}",
        "UEFI bootloader installed successfully!".green().bold()
    );

    Ok(others)
}
