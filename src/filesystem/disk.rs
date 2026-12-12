// filesystem/disk.rs


use anyhow::{Context, Result};

use crate::filesystem::fs::{mount, unmount};
use crate::log_info;
use crate::utils::files::file_exists;

pub fn detect_installation() -> Option<String> {
    let partitions = detect_partitions();

    log_info!("Candidate partitions: {:?}", partitions);

    for p in &partitions {
        let device = format!("/dev/{}", p);
        let mount_point = "/mnt";

        log_info!("Probing {}...", device);

        if mount_partition(&device, mount_point).is_err() {
            log_info!("  {}: not mountable, skipped", device);
            continue;
        }

        let installed = looks_installed(mount_point);

        let _ = unmount_partition(mount_point);

        log_info!("  {}: installed={}", device, installed);

        if installed {
            return Some(p.clone());
        }
    }

    None
}

/// True when the mounted partition holds a Senbit installation.
///
/// Two independent signs, none of them under /usr: a system whose /usr (or whose basic commands)
/// were deleted must still be recognized, otherwise the ISO would take it for an empty disk and
/// offer to install over it instead of repairing it.
///   * /etc/senbit-release, written by the installer;
///   * the kernel and the initramfs of the installed system (the ISO itself calls them
///     bzImage, so a plain ISO or another Linux does not match).
fn looks_installed(mount_point: &str) -> bool {
    let release = file_exists(&format!("{mount_point}/etc/senbit-release"));
    let boot_files = file_exists(&format!("{mount_point}/boot/vmlinuz"))
        && file_exists(&format!("{mount_point}/boot/initramfs.cpio.gz"));

    release || boot_files
}

fn mount_partition(device: &str, target: &str) -> Result<()> {
    // On s'assure que target est un chemin absolu propre (pas de "//mnt")
    let target = target.trim_end_matches('/');
    mount(device, target, None).context("failed to mount partition")?;
    Ok(())
}

fn unmount_partition(target: &str) -> Result<()> {
    let target = target.trim_end_matches('/');
    unmount(target).context("failed to unmount partition")?;
    Ok(())
}

/// The device names of /proc/partitions, in order.
///
/// ```text
/// major minor  #blocks  name        <- the header line: NOT a device
///
///    8        0   52428800 sda
///    8        1     524288 sda1
/// ```
///
/// A line is a device only when its first two fields are numbers: the header ("major minor
/// #blocks name") used to be read as a disk called "name".
pub fn parse_proc_partitions(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 4 || parts[0].parse::<u32>().is_err() || parts[1].parse::<u32>().is_err() {
                return None;
            }
            Some(parts[3].to_string())
        })
        .collect()
}

fn read_proc_partitions() -> Vec<String> {
    std::fs::read_to_string("/proc/partitions")
        .map(|text| parse_proc_partitions(&text))
        .unwrap_or_default()
}

/// Detect all disks (e.g. "vda", "sda", "nvme0n1")
pub fn detect_disks() -> Vec<String> {
    // Skip partitions: they usually have digits in their name (e.g. vda1, sda2).
    // Disks are typically: vda, sda, nvme0n1, etc.
    read_proc_partitions().into_iter().filter(|name| is_disk_name(name)).collect()
}

/// Detect all partitions (e.g. "vda1", "sda2", "nvme0n1p1")
pub fn detect_partitions() -> Vec<String> {
    read_proc_partitions()
        .into_iter()
        .filter(|name| {
            // sr0 (CD/DVD), loop, ram... are not partitions that can hold an installation:
            // probing them only wastes time (or blocks).
            !["sr", "loop", "ram", "zram", "nbd"].iter().any(|prefix| name.starts_with(prefix))
        })
        .filter(|name| !is_disk_name(name))
        .collect()
}

/// Heuristic to distinguish disk names from partition names.
/// This is not perfect but works for common cases:
/// - Disks: vda, sda, nvme0n1, mmcblk0, etc.
/// - Partitions: vda1, sda2, nvme0n1p1, mmcblk0p1, etc.
fn is_disk_name(name: &str) -> bool {
    if name.starts_with("nvme") || name.starts_with("mmcblk") {
        return !name.contains('p');
    }

    !name.chars().last().is_some_and(|c| c.is_ascii_digit())
}

pub fn get_partition_uuid(device: &str) -> Result<String> {
    let output = std::process::Command::new("blkid")
        .args(["-s", "UUID", "-o", "value", device])
        .output()
        .map_err(|e| anyhow::anyhow!(e))?;

    if !output.status.success() {
        anyhow::bail!("Failed to get UUID for {}", device);
    }

    let uuid = String::from_utf8_lossy(&output.stdout).trim().to_string();

    Ok(uuid)
}

#[cfg(test)]
mod proc_partitions_tests {
    use super::*;

    const SAMPLE: &str = "major minor  #blocks  name\n\n   8        0   52428800 sda\n   8        1     524288 sda1\n 259        0  104857600 nvme0n1\n";

    #[test]
    fn the_header_is_not_a_disk() {
        let names = parse_proc_partitions(SAMPLE);
        assert_eq!(names, vec!["sda", "sda1", "nvme0n1"]);
        assert!(!names.iter().any(|n| n == "name"));
    }

    #[test]
    fn disks_are_told_from_partitions() {
        let names = parse_proc_partitions(SAMPLE);
        let disks: Vec<&String> = names.iter().filter(|n| is_disk_name(n)).collect();
        assert_eq!(disks, vec!["sda", "nvme0n1"]);
    }

    #[test]
    fn garbage_lines_are_ignored() {
        assert!(parse_proc_partitions("a b c d\n1 2 3\n").is_empty());
    }
}
