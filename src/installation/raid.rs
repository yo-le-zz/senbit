//! Software RAID installation (docs/SERVER.md).
//!
//! Layout, identical on every disk of the array (see `partition::create_raid_member_partitions`):
//!
//!   partition 1  ESP (UEFI) or BIOS Boot (BIOS): one per disk, GRUB is installed on each
//!   partition 2  member of /dev/md0 = /boot, RAID 1 over ALL the disks, metadata 1.0
//!                (the superblock is at the END of the partition: GRUB reads the filesystem as if
//!                the RAID did not exist)
//!   partition 3  member of /dev/md1 = the root filesystem, at the chosen level, metadata 1.2
//!
//! The machine boots from whichever disk is still there. LVM and LUKS for the root are NOT
//! supported yet.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::installation::partition::create_raid_member_partitions;
use crate::log_info;

pub const BOOT_ARRAY: &str = "/dev/md0";
pub const ROOT_ARRAY: &str = "/dev/md1";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RaidLevel {
    Raid0,
    Raid1,
    Raid5,
    Raid6,
    Raid10,
}

impl RaidLevel {
    pub const ALL: [RaidLevel; 5] = [
        RaidLevel::Raid1,
        RaidLevel::Raid5,
        RaidLevel::Raid6,
        RaidLevel::Raid10,
        RaidLevel::Raid0,
    ];

    /// "5", "raid5", "RAID 5"... -> RAID 5.
    pub fn parse(text: &str) -> Result<RaidLevel, String> {
        let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
        match digits.as_str() {
            "0" => Ok(RaidLevel::Raid0),
            "1" => Ok(RaidLevel::Raid1),
            "5" => Ok(RaidLevel::Raid5),
            "6" => Ok(RaidLevel::Raid6),
            "10" => Ok(RaidLevel::Raid10),
            _ => Err(format!("install.raid_level '{text}': use 0, 1, 5, 6 or 10")),
        }
    }

    /// The value `mdadm --level` takes.
    pub fn number(self) -> &'static str {
        match self {
            RaidLevel::Raid0 => "0",
            RaidLevel::Raid1 => "1",
            RaidLevel::Raid5 => "5",
            RaidLevel::Raid6 => "6",
            RaidLevel::Raid10 => "10",
        }
    }

    pub fn min_disks(self) -> usize {
        match self {
            RaidLevel::Raid0 | RaidLevel::Raid1 => 2,
            RaidLevel::Raid5 => 3,
            RaidLevel::Raid6 | RaidLevel::Raid10 => 4,
        }
    }

    /// The line of the interactive menu.
    pub fn label(self) -> String {
        let what = match self {
            RaidLevel::Raid0 => "striping, NO redundancy",
            RaidLevel::Raid1 => "mirror, survives all disks but one",
            RaidLevel::Raid5 => "survives one failed disk",
            RaidLevel::Raid6 => "survives two failed disks",
            RaidLevel::Raid10 => "striped mirrors, survives one disk per mirror",
        };
        format!("RAID {} - {what} (at least {} disks)", self.number(), self.min_disks())
    }
}

#[derive(Clone, Debug)]
pub struct RaidPlan {
    pub level: RaidLevel,
    /// Whole disks ("/dev/sda"), in the order they were chosen. The first one is the target.
    pub disks: Vec<String>,
}

impl RaidPlan {
    pub fn validate(&self) -> Result<(), String> {
        if self.disks.len() < self.level.min_disks() {
            return Err(format!(
                "RAID {} needs at least {} disks, {} given",
                self.level.number(),
                self.level.min_disks(),
                self.disks.len()
            ));
        }
        for (index, disk) in self.disks.iter().enumerate() {
            if self.disks[..index].contains(disk) {
                return Err(format!("the disk {disk} is listed twice"));
            }
        }
        Ok(())
    }

    pub fn summary(&self) -> String {
        format!("RAID {} on {}", self.level.number(), self.disks.join(", "))
    }
}

fn mdadm(args: &[&str]) -> Result<(), String> {
    let status = Command::new("mdadm")
        .args(args)
        .status()
        .map_err(|e| format!("Failed to run mdadm: {} (is mdadm in the system?)", e))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("mdadm {} exited with status: {}", args.join(" "), status))
    }
}

/// The disks may hold arrays or volume groups that the live system activated at boot.
fn release_disks() {
    let _ = Command::new("vgchange").args(["--activate", "n", "--noudevsync"]).status();
    let _ = Command::new("mdadm").args(["--stop", "--scan"]).status();
}

/// Partitions every disk and creates /dev/md0 (/boot, RAID 1) and /dev/md1 (root, the chosen
/// level). The ESPs are formatted by the caller (one step per disk).
pub fn create(plan: &RaidPlan, efi: bool) -> Result<(), String> {
    plan.validate()?;

    release_disks();

    let mut boot_members = Vec::new();
    let mut root_members = Vec::new();

    for disk in &plan.disks {
        let (boot, root) = create_raid_member_partitions(disk, efi)?;
        // A previous array on this very partition would be assembled again.
        let _ = Command::new("mdadm").args(["--zero-superblock", "--force", &boot]).status();
        let _ = Command::new("mdadm").args(["--zero-superblock", "--force", &root]).status();
        boot_members.push(boot);
        root_members.push(root);
    }

    let count = plan.disks.len().to_string();

    log_info!("Creating {} (/boot, RAID 1 over {} disks)...", BOOT_ARRAY, count);
    let mut args = vec![
        "--create", BOOT_ARRAY, "--run", "--level=1", "--metadata=1.0", "--raid-devices",
    ];
    args.push(&count);
    args.extend(boot_members.iter().map(|m| m.as_str()));
    mdadm(&args)?;

    log_info!("Creating {} (root, RAID {})...", ROOT_ARRAY, plan.level.number());
    let level = format!("--level={}", plan.level.number());
    let mut args = vec!["--create", ROOT_ARRAY, "--run", level.as_str(), "--metadata=1.2", "--raid-devices"];
    args.push(&count);
    args.extend(root_members.iter().map(|m| m.as_str()));
    mdadm(&args)?;

    // The device nodes appear a moment after the arrays are started.
    let _ = Command::new("udevadm").arg("settle").status();
    for _ in 0..20 {
        if Path::new(BOOT_ARRAY).exists() && Path::new(ROOT_ARRAY).exists() {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }

    Ok(())
}

/// The text of /etc/mdadm/mdadm.conf: where to look, and the arrays (by UUID, whatever the host
/// name of the machine).
pub fn config_text(detail_scan: &str) -> String {
    let mut text = String::from("DEVICE partitions\nHOMEHOST <ignore>\nMAILADDR root\n");
    for line in detail_scan.lines().filter(|line| line.trim_start().starts_with("ARRAY")) {
        text.push_str(line.trim());
        text.push('\n');
    }
    text
}

/// Writes /etc/mdadm/mdadm.conf of the new system.
pub fn write_config(mount_point: &Path) -> Result<(), String> {
    let output = Command::new("mdadm")
        .args(["--detail", "--scan"])
        .output()
        .map_err(|e| format!("Failed to run mdadm: {}", e))?;

    let directory = mount_point.join("etc/mdadm");
    fs::create_dir_all(&directory).map_err(|e| format!("Failed to create {}: {}", directory.display(), e))?;

    let text = config_text(&String::from_utf8_lossy(&output.stdout));
    fs::write(directory.join("mdadm.conf"), text).map_err(|e| format!("Failed to write mdadm.conf: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_read_and_have_minimums() {
        assert_eq!(RaidLevel::parse("5").unwrap(), RaidLevel::Raid5);
        assert_eq!(RaidLevel::parse("raid10").unwrap(), RaidLevel::Raid10);
        assert_eq!(RaidLevel::parse("RAID 1").unwrap(), RaidLevel::Raid1);
        assert!(RaidLevel::parse("7").is_err());
        assert_eq!(RaidLevel::Raid5.min_disks(), 3);
        assert_eq!(RaidLevel::Raid10.min_disks(), 4);
        assert_eq!(RaidLevel::Raid0.min_disks(), 2);
    }

    #[test]
    fn plans_are_checked() {
        let ok = RaidPlan { level: RaidLevel::Raid5, disks: vec!["/dev/sda".into(), "/dev/sdb".into(), "/dev/sdc".into()] };
        assert!(ok.validate().is_ok());
        assert_eq!(ok.summary(), "RAID 5 on /dev/sda, /dev/sdb, /dev/sdc");

        let few = RaidPlan { level: RaidLevel::Raid5, disks: vec!["/dev/sda".into(), "/dev/sdb".into()] };
        assert!(few.validate().unwrap_err().contains("at least 3"));

        let twice = RaidPlan { level: RaidLevel::Raid1, disks: vec!["/dev/sda".into(), "/dev/sda".into()] };
        assert!(twice.validate().unwrap_err().contains("twice"));
    }

    #[test]
    fn the_config_keeps_only_the_arrays() {
        let scan = "ARRAY /dev/md/0 metadata=1.0 name=senbit:0 UUID=aaaa\nmdadm: something\nARRAY /dev/md/1 metadata=1.2 name=senbit:1 UUID=bbbb\n";
        let text = config_text(scan);
        assert!(text.starts_with("DEVICE partitions\nHOMEHOST <ignore>"));
        assert!(text.contains("UUID=aaaa") && text.contains("UUID=bbbb"));
        assert!(!text.contains("something"));
    }
}
