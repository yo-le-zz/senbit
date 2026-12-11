use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::process::Command;
use std::thread;
use std::time::Duration;

use inquire::Select;

use crate::log_info;

use crate::filesystem::disk::{detect_disks, detect_partitions};

/* ============================================================
Structs definitions
============================================================ */

#[derive(Clone)]
pub struct DiskOption {
    pub name: String,
    pub device: String,
    pub kind: DiskKind,
}

#[derive(Clone, Copy)]
pub enum DiskKind {
    Disk,
    Partition,
}

/* ============================================================
Helpers
============================================================ */

fn partition_path(disk: &str, number: u32) -> String {
    if disk.contains("nvme") || disk.contains("mmcblk") {
        format!("{}p{}", disk, number)
    } else {
        format!("{}{}", disk, number)
    }
}

fn run(command: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(command)
        .args(args)
        .status()
        .map_err(|e| format!("Failed to run {}: {}", command, e))?;

    if !status.success() {
        return Err(format!("{} exited with status: {}", command, status));
    }

    Ok(())
}

/*
 * Pure Rust replacement for `wipefs -a`.
 *
 * Zeroes the first and last 2 MiB of the disk:
 *   - start: MBR / GPT header / filesystem signatures
 *   - end  : GPT backup header
 */
fn zero_disk_edges(disk: &str) -> Result<(), String> {
    const CHUNK: usize = 2 * 1024 * 1024;

    let mut file = OpenOptions::new()
        .write(true)
        .open(disk)
        .map_err(|e| format!("Failed to open {}: {}", disk, e))?;

    let size = file
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("Failed to get size of {}: {}", disk, e))?;

    let zeros = vec![0u8; CHUNK];

    let len = std::cmp::min(size, CHUNK as u64) as usize;

    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.write_all(&zeros[..len]))
        .map_err(|e| format!("Failed to wipe start of {}: {}", disk, e))?;

    if size > CHUNK as u64 {
        file.seek(SeekFrom::Start(size - CHUNK as u64))
            .and_then(|_| file.write_all(&zeros))
            .map_err(|e| format!("Failed to wipe end of {}: {}", disk, e))?;
    }

    file.sync_all()
        .map_err(|e| format!("Failed to sync {}: {}", disk, e))?;

    Ok(())
}

fn wipe_disk(disk: &str) -> Result<(), String> {
    log_info!(
        "Wiping existing filesystem and partition signatures on {}...",
        disk
    );

    // Prefer wipefs when it exists, otherwise do it ourselves.
    let wipefs_ok = Command::new("wipefs")
        .args(["-a", "-f", disk])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if wipefs_ok {
        return Ok(());
    }

    log_info!("wipefs unavailable, wiping disk edges directly...");

    zero_disk_edges(disk)
}

/*
 * Asks the kernel to re-read the partition table
 * (BLKRRPART), without needing partprobe.
 */
fn reread_partition_table_ioctl(disk: &str) -> Result<(), String> {
    const BLKRRPART: u32 = 0x125F;

    let file = OpenOptions::new()
        .read(true)
        .open(disk)
        .map_err(|e| format!("Failed to open {}: {}", disk, e))?;

    let ret = unsafe { libc::ioctl(file.as_raw_fd(), BLKRRPART as _) };

    if ret < 0 {
        return Err(format!(
            "BLKRRPART failed on {}: {}",
            disk,
            std::io::Error::last_os_error()
        ));
    }

    Ok(())
}

fn reload_partition_table(disk: &str) -> Result<(), String> {
    log_info!("Reloading partition table on {}...", disk);

    let partprobe_ok = Command::new("partprobe")
        .arg(disk)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if !partprobe_ok {
        reread_partition_table_ioctl(disk)?;
    }

    // udevadm may not exist on a minimal system.
    let _ = Command::new("udevadm").args(["settle"]).status();

    // Give the kernel/udev a little time to create
    // the new partition device nodes.
    thread::sleep(Duration::from_millis(1000));

    Ok(())
}

/* ============================================================
UEFI partition creation
============================================================ */

pub fn create_uefi_partitions(disk: &str) -> Result<(String, String), String> {
    log_info!("Creating GPT partition table on {}...", disk);

    wipe_disk(disk)?;

    run(
        "parted",
        &[
            "-s", disk, "mklabel", "gpt", "mkpart", "ESP", "fat32", "1MiB", "513MiB", "set", "1",
            "esp", "on", "mkpart", "primary", "ext4", "513MiB", "100%",
        ],
    )?;

    reload_partition_table(disk)?;

    let efi_partition = partition_path(disk, 1);

    let root_partition = partition_path(disk, 2);

    log_info!("EFI partition: {}", efi_partition);

    log_info!("Root partition: {}", root_partition);

    Ok((efi_partition, root_partition))
}

/* ============================================================
Legacy BIOS partition creation
============================================================ */

/*
 * Legacy BIOS on GPT requires a BIOS Boot partition.
 *
 * Layout:
 *
 *   /dev/sda1 -> BIOS Boot  (~1 MiB)
 *   /dev/sda2 -> root       (ext4)
 *
 * The BIOS Boot partition does NOT contain a filesystem.
 */

pub fn create_legacy_partitions(disk: &str) -> Result<String, String> {
    log_info!(
        "Creating GPT partition table with BIOS Boot partition on {}...",
        disk
    );

    wipe_disk(disk)?;

    run(
        "parted",
        &[
            "-s",
            disk,
            "mklabel",
            "gpt",
            "mkpart",
            "bios_grub",
            "1MiB",
            "2MiB",
            "set",
            "1",
            "bios_grub",
            "on",
            "mkpart",
            "primary",
            "ext4",
            "2MiB",
            "100%",
        ],
    )?;

    reload_partition_table(disk)?;

    let root_partition = partition_path(disk, 2);

    log_info!("BIOS Boot partition: {}", partition_path(disk, 1,));

    log_info!("Root partition: {}", root_partition);

    Ok(root_partition)
}

/* ============================================================
Raspberry Pi partitions
============================================================ */

/// MBR, as the Pi firmware expects: 1 = FAT32 firmware partition (512 MiB, /boot/firmware),
/// 2 = root (ext4, the rest). Returns (firmware, root).
pub fn create_pi_partitions(disk: &str) -> Result<(String, String), String> {
    log_info!("Creating the Raspberry Pi partitions on {}...", disk);

    wipe_disk(disk)?;

    run(
        "parted",
        &[
            "-s", disk, "mklabel", "msdos", //
            "mkpart", "primary", "fat32", "4MiB", "516MiB", "set", "1", "lba", "on", //
            "mkpart", "primary", "ext4", "516MiB", "100%",
        ],
    )?;

    reload_partition_table(disk)?;

    Ok((partition_path(disk, 1), partition_path(disk, 2)))
}

/* ============================================================
RAID member partitions (docs/SERVER.md)
============================================================ */

/// The EFI System Partition of a disk prepared by `create_raid_member_partitions`.
pub fn efi_partition_of(disk: &str) -> String {
    partition_path(disk, 1)
}

/// Prepares one disk of a RAID installation. GPT, three partitions:
///
///   UEFI : 1 = ESP (512 MiB) · 2 = /boot member (1 GiB, raid) · 3 = root member (rest, raid)
///   BIOS : 1 = bios_grub (2 MiB) · 2 = /boot member (1 GiB, raid) · 3 = root member (rest, raid)
///
/// Returns (the /boot member, the root member). Every disk of the array gets the same layout, so
/// that the machine boots whichever disk survives.
pub fn create_raid_member_partitions(disk: &str, efi: bool) -> Result<(String, String), String> {
    create_boot_split_partitions(disk, efi, true)
}

/// One disk with a separate /boot, for LUKS and LVM roots (the same layout as a RAID member,
/// without the RAID flags): 1 = ESP or BIOS Boot, 2 = /boot (ext4, 1 GiB), 3 = the root
/// container. Returns (/boot, root container).
pub fn create_encrypted_layout_partitions(disk: &str, efi: bool) -> Result<(String, String), String> {
    create_boot_split_partitions(disk, efi, false)
}

fn create_boot_split_partitions(disk: &str, efi: bool, raid: bool) -> Result<(String, String), String> {
    log_info!("Creating the partitions of {} (separate /boot)...", disk);

    wipe_disk(disk)?;


    let args: Vec<&str> = if efi {
        vec![
            "-s", disk, "mklabel", "gpt", //
            "mkpart", "ESP", "fat32", "1MiB", "513MiB", "set", "1", "esp", "on", //
            "mkpart", "boot", "ext4", "513MiB", "1537MiB", //
            "mkpart", "root", "ext4", "1537MiB", "100%",
        ]
    } else {
        vec![
            "-s", disk, "mklabel", "gpt", //
            "mkpart", "bios_grub", "1MiB", "3MiB", "set", "1", "bios_grub", "on", //
            "mkpart", "boot", "ext4", "3MiB", "1027MiB", //
            "mkpart", "root", "ext4", "1027MiB", "100%",
        ]
    };
    run("parted", &args)?;

    if raid {
        run("parted", &["-s", disk, "set", "2", "raid", "on", "set", "3", "raid", "on"])?;
    }

    reload_partition_table(disk)?;

    Ok((partition_path(disk, 2), partition_path(disk, 3)))
}

/* ============================================================
Free space next to other systems (dual boot)
============================================================ */

/// Smallest free region (MiB) that Senbit accepts to install in.
pub const MIN_FREE_MIB: u64 = 8 * 1024;

/// An unallocated region of a disk, in MiB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FreeRegion {
    pub start_mib: f64,
    pub end_mib: f64,
}

impl FreeRegion {
    pub fn size_mib(&self) -> f64 {
        self.end_mib - self.start_mib
    }
}

fn mib(text: &str) -> Option<f64> {
    text.trim().trim_end_matches("MiB").parse().ok()
}

/// What `parted -sm <disk> unit MiB print free` says, as (partition table, free regions,
/// partition numbers, has a bios_grub partition).
#[derive(Debug, Default, PartialEq)]
pub struct DiskLayout {
    pub table: String,
    pub free: Vec<FreeRegion>,
    pub numbers: Vec<u32>,
    pub has_bios_grub: bool,
}

/// Pure: the parsing of the `parted -m` output (tested).
///
///   BYT;
///   /dev/sda:51200MiB:scsi:512:512:gpt:QEMU HARDDISK:;
///   1:1.00MiB:100MiB:99.0MiB:fat32:EFI system partition:boot, esp;
///   1:100MiB:30000MiB:29900MiB:free;
pub fn parse_layout(text: &str) -> DiskLayout {
    let mut layout = DiskLayout::default();

    for raw in text.lines() {
        let line = raw.trim().trim_end_matches(';');

        if line.starts_with('/') {
            layout.table = line.split(':').nth(5).unwrap_or("").trim().to_lowercase();
            continue;
        }
        if !line.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            continue;
        }

        let fields: Vec<&str> = line.split(':').collect();

        if fields.get(4).copied() == Some("free") {
            if let (Some(start), Some(end)) = (fields.get(1).and_then(|f| mib(f)), fields.get(2).and_then(|f| mib(f))) {
                layout.free.push(FreeRegion { start_mib: start, end_mib: end });
            }
            continue;
        }

        if let Some(number) = fields.first().and_then(|n| n.parse().ok()) {
            layout.numbers.push(number);
        }
        if fields.get(6).is_some_and(|flags| flags.split(',').any(|f| f.trim() == "bios_grub")) {
            layout.has_bios_grub = true;
        }
    }

    layout
}

/// Pure: the largest free region that is at least `MIN_FREE_MIB` big.
pub fn largest_region(layout: &DiskLayout) -> Option<FreeRegion> {
    layout
        .free
        .iter()
        .copied()
        .filter(|region| region.size_mib() >= MIN_FREE_MIB as f64)
        .max_by(|a, b| a.size_mib().total_cmp(&b.size_mib()))
}

pub fn read_layout(disk: &str) -> Result<DiskLayout, String> {
    let output = Command::new("parted")
        .args(["-sm", disk, "unit", "MiB", "print", "free"])
        .output()
        .map_err(|e| format!("Failed to run parted: {}", e))?;

    if !output.status.success() {
        return Err(format!("parted could not read the partition table of {}", disk));
    }

    Ok(parse_layout(&String::from_utf8_lossy(&output.stdout)))
}

/// The biggest free region of an existing disk, if it is big enough for Senbit.
pub fn largest_free_space(disk: &str) -> Option<FreeRegion> {
    read_layout(disk).ok().and_then(|layout| largest_region(&layout))
}

/// Creates the root partition in the largest free region of `disk`. Nothing existing is moved,
/// resized or erased: the user shrinks Windows (or another system) beforehand.
///
/// On a BIOS machine with a GPT disk that has no BIOS Boot partition, a 1 MiB one is created
/// first (GRUB needs it). Returns the new root partition.
pub fn create_free_space_partition(disk: &str, legacy: bool) -> Result<String, String> {
    let before = read_layout(disk)?;
    let region = largest_region(&before).ok_or_else(|| {
        format!(
            "{disk} has no free space of at least {} GiB: shrink an existing partition first (the installer never resizes one)",
            MIN_FREE_MIB / 1024
        )
    })?;

    let gpt = before.table == "gpt";
    if !gpt && before.table != "msdos" {
        return Err(format!("{disk}: partition table '{}' is not supported (GPT or MBR)", before.table));
    }

    let mut start = region.start_mib.ceil() as u64;
    let end = region.end_mib.floor() as u64;
    if start == 0 {
        start = 1;
    }

    let start_text;
    let mut numbers = before.numbers.clone();

    if legacy && gpt && !before.has_bios_grub {
        let grub_end = format!("{}MiB", start + 1);
        let grub_start = format!("{}MiB", start);
        run("parted", &["-s", disk, "mkpart", "bios_grub", &grub_start, &grub_end])?;
        let after = read_layout(disk)?;
        let created = after
            .numbers
            .iter()
            .copied()
            .find(|n| !numbers.contains(n))
            .ok_or("the BIOS Boot partition was not created")?;
        run("parted", &["-s", disk, "set", &created.to_string(), "bios_grub", "on"])?;
        numbers = after.numbers;
        start += 1;
    }
    start_text = format!("{}MiB", start);
    let end_text = format!("{}MiB", end);

    log_info!("Creating the root partition on {} ({} - {})...", disk, start_text, end_text);

    if gpt {
        run("parted", &["-s", disk, "mkpart", "senbit", "ext4", &start_text, &end_text])?;
    } else {
        run("parted", &["-s", disk, "mkpart", "primary", "ext4", &start_text, &end_text])?;
    }

    let after = read_layout(disk)?;
    let created = after
        .numbers
        .iter()
        .copied()
        .find(|n| !numbers.contains(n))
        .ok_or("the root partition was not created")?;

    reload_partition_table(disk)?;

    let root = partition_path(disk, created);
    log_info!("Root partition: {}", root);
    Ok(root)
}

/* ============================================================
EFI partition formatting
============================================================ */

pub fn format_efi_partition(device: &str) -> Result<(), String> {
    log_info!("Formatting EFI partition {}...", device);

    let status = Command::new("mkfs.vfat")
        .args(["-F", "32", device])
        .status()
        .map_err(|e| format!("Failed to run mkfs.vfat: {}", e))?;

    if !status.success() {
        return Err(format!("mkfs.vfat exited with status: {}", status));
    }

    Ok(())
}

/* ============================================================
Disk and partition selection
============================================================ */

pub fn select_disk_interactive() -> Option<DiskOption> {
    let disks = detect_disks();

    let partitions = detect_partitions();

    let mut options: Vec<DiskOption> = Vec::new();

    // Add disks
    for d in disks {
        options.push(DiskOption {
            name: d.clone(),
            device: format!("/dev/{}", d),
            kind: DiskKind::Disk,
        });
    }

    // Add partitions
    for p in partitions {
        options.push(DiskOption {
            name: p.clone(),
            device: format!("/dev/{}", p),
            kind: DiskKind::Partition,
        });
    }

    if options.is_empty() {
        return None;
    }

    let choices: Vec<String> = options
        .iter()
        .map(|o| {
            let kind_str = match o.kind {
                DiskKind::Disk => "(disk)",

                DiskKind::Partition => "(partition)",
            };

            format!("{} {}", o.name, kind_str)
        })
        .collect();

    let selection = Select::new("Select target disk/partition:", choices.clone())
        .prompt()
        .ok()?;

    let index = choices.iter().position(|c| c == &selection)?;

    Some(options[index].clone())
}

/* ============================================================
Manual partitioning
============================================================ */

pub fn manual_partitioning(disk: &str) -> Result<String, String> {
    log_info!("Starting manual partitioning on {}...", disk);

    log_info!("Use fdisk to create or modify your partitions.");

    log_info!("When finished, use 'w' to write the changes and exit.");

    let status = Command::new("fdisk")
        .arg(disk)
        .status()
        .map_err(|e| format!("Failed to run fdisk: {}", e))?;

    if !status.success() {
        return Err(format!("fdisk exited with status: {}", status));
    }

    reload_partition_table(disk)?;

    let partitions = detect_partitions();

    if partitions.is_empty() {
        return Err("No partitions found after manual partitioning.".to_string());
    }

    let choices: Vec<String> = partitions
        .iter()
        .map(|partition| format!("/dev/{}", partition))
        .collect();

    let selection = Select::new(
        "Select the partition to install Senbit on:",
        choices.clone(),
    )
    .prompt()
    .map_err(|e| format!("Partition selection error: {}", e))?;

    Ok(selection)
}

/* ============================================================
Partition formatting
============================================================ */

pub fn format_partition(device: &str) -> Result<(), String> {
    log_info!("Formatting {} as ext4...", device);

    // The installer needs the real e2fsprogs (busybox only makes a journal-less
    // ext2). mkfs.ext4 is mke2fs; the fallback forces "-t ext4" explicitly.
    let args = [
        "-F",
        // Zero the inode tables and the journal now: never rely on lazy
        // initialisation (stale data from a previous install must not survive
        // on a reused disk).
        "-E",
        "lazy_itable_init=0,lazy_journal_init=0",
    ];

    let status = match Command::new("mkfs.ext4").args(args).arg(device).status() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Command::new("mke2fs")
            .args(["-t", "ext4"])
            .args(args)
            .arg(device)
            .status(),
        other => other,
    }
    .map_err(|e| format!("Failed to format partition: {}", e))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("Format command exited with status: {}", status))
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS_DISK: &str = "BYT;\n/dev/sda:51200MiB:scsi:512:512:gpt:QEMU HARDDISK:;\n\
1:1.00MiB:100MiB:99.0MiB:fat32:EFI system partition:boot, esp;\n\
2:100MiB:116MiB:16.0MiB::Microsoft reserved partition:msftres;\n\
3:116MiB:20000MiB:19884MiB:ntfs:Basic data partition:msftdata;\n\
1:20000MiB:51199MiB:31199MiB:free;\n";

    #[test]
    fn the_layout_of_a_windows_disk_is_read() {
        let layout = parse_layout(WINDOWS_DISK);
        assert_eq!(layout.table, "gpt");
        assert_eq!(layout.numbers, vec![1, 2, 3]);
        assert!(!layout.has_bios_grub);
        assert_eq!(layout.free.len(), 1);
        let region = largest_region(&layout).unwrap();
        assert_eq!(region.start_mib, 20000.0);
        assert!(region.size_mib() > 31000.0);
    }

    #[test]
    fn a_small_gap_is_not_enough() {
        let text = "BYT;\n/dev/sda:51200MiB:scsi:512:512:msdos:X:;\n\
1:1.00MiB:50000MiB:49999MiB:ntfs::boot;\n\
1:50000MiB:50400MiB:400MiB:free;\n";
        let layout = parse_layout(text);
        assert_eq!(layout.table, "msdos");
        assert!(largest_region(&layout).is_none());
    }

    #[test]
    fn the_bios_boot_partition_is_noticed() {
        let text = "BYT;\n/dev/sda:100GiB:scsi:512:512:gpt:X:;\n1:1.00MiB:2.00MiB:1.00MiB::bios_grub:bios_grub;\n";
        assert!(parse_layout(text).has_bios_grub);
    }

    #[test]
    fn raid_member_names() {
        assert_eq!(efi_partition_of("/dev/sda"), "/dev/sda1");
        assert_eq!(efi_partition_of("/dev/nvme0n1"), "/dev/nvme0n1p1");
    }
}
