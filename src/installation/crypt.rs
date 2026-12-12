//! LUKS and LVM for the root filesystem (docs/SERVER.md).
//!
//! The stack, from the disk (or the RAID array) up:
//!
//!   partition or /dev/md1  ->  LUKS2 (optional)  ->  LVM (optional)  ->  ext4
//!
//! "LVM on LUKS": one passphrase unlocks the volume group. /boot stays outside, on its own plain
//! ext4 partition (or on the RAID 1 /dev/md0), because GRUB reads it before anything is unlocked.
//! At boot, `senbit-init` (filesystem/storage.rs) asks for the passphrase on the console, then
//! activates the volume group, then looks for the installation as it always does.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

/// Name of the LUKS mapping while the installer works (the system names its own: luks-<uuid>).
pub const MAPPING: &str = "senbit-crypt";
pub const VOLUME_GROUP: &str = "senbit";
pub const LOGICAL_VOLUME: &str = "root";

/// What sits between the disk and the ext4 root filesystem.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RootStack {
    pub lvm: bool,
    /// The passphrase of the LUKS container; `None` = no encryption.
    pub luks_passphrase: Option<String>,
}

// Never print the passphrase.
impl std::fmt::Debug for RootStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootStack")
            .field("lvm", &self.lvm)
            .field("luks", &self.luks_passphrase.is_some())
            .finish()
    }
}

impl RootStack {
    pub fn is_plain(&self) -> bool {
        !self.lvm && self.luks_passphrase.is_none()
    }

    pub fn is_encrypted(&self) -> bool {
        self.luks_passphrase.is_some()
    }

    /// With LUKS or LVM the kernel and GRUB cannot be on the root: they get their own partition.
    pub fn needs_boot_partition(&self) -> bool {
        !self.is_plain()
    }

    /// Steps added to the installation: the volumes, and (single disk only) the /boot partition,
    /// which a RAID layout already counts.
    pub fn extra_steps(&self, raid: bool) -> usize {
        match (self.is_plain(), raid) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => 2,
        }
    }

    pub fn describe(&self) -> String {
        match (self.is_encrypted(), self.lvm) {
            (false, false) => "plain ext4".to_string(),
            (false, true) => "LVM".to_string(),
            (true, false) => "LUKS2 encryption".to_string(),
            (true, true) => "LVM on LUKS2 encryption".to_string(),
        }
    }
}

/// The device of the logical volume.
pub fn logical_volume() -> String {
    format!("/dev/mapper/{VOLUME_GROUP}-{LOGICAL_VOLUME}")
}

fn mapping_device() -> String {
    format!("/dev/mapper/{MAPPING}")
}

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| format!("Failed to run {program}: {e} (is it in the system?)"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} {} exited with status: {status}", args.join(" ")))
    }
}

/// The passphrase goes to cryptsetup on stdin (`--key-file -`), WITHOUT a trailing newline: the
/// whole input is the key, so that what is typed at the boot prompt (no newline either) opens it.
fn run_with_passphrase(args: &[&str], passphrase: &str) -> Result<(), String> {
    let mut child = Command::new("cryptsetup")
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to run cryptsetup: {e} (is it in the system?)"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(passphrase.as_bytes())
            .map_err(|e| format!("Failed to send the passphrase to cryptsetup: {e}"))?;
    }

    let status = child.wait().map_err(|e| format!("cryptsetup: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cryptsetup {} exited with status: {status}", args.first().unwrap_or(&"")))
    }
}

/// Anything of an earlier installation that would still hold the partition.
fn release() {
    let _ = Command::new("vgchange").args(["--activate", "n", "--noudevsync", VOLUME_GROUP]).status();
    let _ = Command::new("cryptsetup").args(["close", MAPPING]).status();
}

fn wait_for(device: &str) -> Result<(), String> {
    let _ = Command::new("udevadm").arg("settle").status();
    for _ in 0..40 {
        if Path::new(device).exists() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(250));
    }
    Err(format!("{device} did not appear"))
}

/// Builds the stack on `device` and returns the device that gets the ext4 filesystem.
pub fn setup(device: &str, stack: &RootStack) -> Result<String, String> {
    if stack.is_plain() {
        return Ok(device.to_string());
    }

    release();

    let mut current = device.to_string();

    if let Some(passphrase) = &stack.luks_passphrase {
        if passphrase.is_empty() {
            return Err("the LUKS passphrase is empty".to_string());
        }
        run_with_passphrase(
            &["luksFormat", "--type", "luks2", "--batch-mode", "--key-file", "-", &current],
            passphrase,
        )?;
        run_with_passphrase(&["open", "--key-file", "-", &current, MAPPING], passphrase)?;
        current = mapping_device();
        wait_for(&current)?;
    }

    if stack.lvm {
        // A volume group of the same name left by an earlier installation.
        let _ = Command::new("vgremove").args(["--force", "--yes", VOLUME_GROUP]).status();
        run("pvcreate", &["--force", "--force", "--yes", &current])?;
        run("vgcreate", &[VOLUME_GROUP, &current])?;
        run("lvcreate", &["--yes", "--extents", "100%FREE", "--name", LOGICAL_VOLUME, VOLUME_GROUP])?;
        current = logical_volume();
        wait_for(&current)?;
    }

    Ok(current)
}

/// Closes what `setup` opened, once the filesystem is unmounted.
pub fn teardown(stack: &RootStack) {
    if stack.is_plain() {
        return;
    }
    if stack.lvm {
        let _ = Command::new("vgchange").args(["--activate", "n", "--noudevsync", VOLUME_GROUP]).status();
    }
    if stack.is_encrypted() {
        let _ = Command::new("cryptsetup").args(["close", MAPPING]).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_stack_changes_nothing() {
        let stack = RootStack::default();
        assert!(stack.is_plain());
        assert!(!stack.needs_boot_partition());
        assert_eq!(stack.extra_steps(false), 0);
        assert_eq!(setup("/dev/sda3", &stack).unwrap(), "/dev/sda3");
    }

    #[test]
    fn luks_and_lvm_need_a_boot_partition_and_steps() {
        let both = RootStack { lvm: true, luks_passphrase: Some("secret".into()) };
        assert!(both.needs_boot_partition());
        assert_eq!(both.extra_steps(false), 2);
        // A RAID layout already has its /boot array.
        assert_eq!(both.extra_steps(true), 1);
        assert_eq!(both.describe(), "LVM on LUKS2 encryption");
        assert_eq!(logical_volume(), "/dev/mapper/senbit-root");
    }

    #[test]
    fn the_passphrase_is_never_printed() {
        let stack = RootStack { lvm: false, luks_passphrase: Some("hunter2".into()) };
        let text = format!("{stack:?}");
        assert!(!text.contains("hunter2"));
        assert!(text.contains("luks: true"));
    }
}
