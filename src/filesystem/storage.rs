// filesystem/storage.rs
//
// Software storage that has to exist before an installed Senbit can be found: RAID arrays
// (mdadm) and LVM volumes. The root of a server is often on one of them, and the disks do not
// show it until it is assembled.
//
// Best effort: a machine without RAID or LVM has no array to find, and an image without the tools
// has nothing to run. Neither is an error. The tools are those of the root filesystem (the same
// initramfs that the installed system boots), so this works from the ISO and from the disk.

use std::io::ErrorKind;
use std::process::Command;

use crate::{log_info, log_warn};

/// Assembles every RAID array and activates every LVM volume group that can be found.
pub fn activate() {
    assemble_raid();
    unlock_luks();

    // `--noudevsync`: udev is not running yet, and LVM would wait for it.
    run("vgchange", &["--activate", "y", "--noudevsync"], "LVM volumes");
}

/// An installed system boots with `root=UUID=...` (every GRUB entry of the installer has it), the
/// repair entry of the ISO with `senbit.repair=1`. The installer ISO (neither) must never ask for
/// the passphrase of some other disk.
fn wants_root(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|word| word.starts_with("root=") || word == "senbit.repair=1")
}

/// Opens every LUKS container, asking for the passphrase on the console (three tries each).
/// The mapping is named after the container's UUID, so that the same container always gets the
/// same name. A container that stays closed is not an error here: the installation is simply not
/// found, and the init says so.
fn unlock_luks() {
    let cmdline = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    if !wants_root(&cmdline) {
        return;
    }

    let Ok(output) = Command::new("blkid").args(["-t", "TYPE=crypto_LUKS", "-o", "device"]).output() else {
        return;
    };

    for device in String::from_utf8_lossy(&output.stdout).lines().map(str::trim).filter(|l| !l.is_empty()) {
        let uuid = Command::new("blkid")
            .args(["-s", "UUID", "-o", "value", device])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let name = format!("luks-{uuid}");

        if std::path::Path::new(&format!("/dev/mapper/{name}")).exists() {
            continue;
        }

        log_info!("{device} is encrypted.");
        let opened = Command::new("cryptsetup")
            .args(["open", "--type", "luks", "--tries", "3", device, &name])
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !opened {
            log_warn!("{device} stays locked.");
        }
    }
}

/// Assembles every RAID array found on the disks, whatever the host name they were created
/// under: the arrays made by the installer carry the name of the live system, and mdadm would
/// treat them as foreign without a configuration. So the configuration is made here, from what
/// is really on the disks (`mdadm --examine --scan` lists the UUIDs), and used once.
///
/// `--run` starts an array even if a disk is missing (a degraded RAID 1, 5, 6 or 10 must boot).
fn assemble_raid() {
    let output = match Command::new("mdadm").args(["--examine", "--scan"]).output() {
        Ok(output) if output.status.success() => output,
        _ => return,
    };

    let found = String::from_utf8_lossy(&output.stdout);
    if !found.lines().any(|line| line.trim_start().starts_with("ARRAY")) {
        return;
    }

    let config = format!("DEVICE partitions\nHOMEHOST <ignore>\n{found}");
    let path = "/run/senbit-mdadm.conf";
    if std::fs::write(path, config).is_err() {
        // /run unavailable: the default configuration is the best that is left.
        run("mdadm", &["--assemble", "--scan", "--run"], "RAID arrays");
        return;
    }

    run(
        "mdadm",
        &["--assemble", "--scan", "--run", &format!("--config={path}")],
        "RAID arrays",
    );
}

#[cfg(test)]
mod tests {
    use super::wants_root;

    #[test]
    fn only_an_installed_system_asks_for_the_passphrase() {
        assert!(wants_root("BOOT_IMAGE=/vmlinuz root=UUID=abcd rw console=ttyS0,115200"));
        assert!(wants_root("console=tty0 senbit.repair=1"));
        assert!(!wants_root("BOOT_IMAGE=/boot/bzImage console=ttyS0,115200 loglevel=3"));
    }
}

fn run(program: &str, args: &[&str], what: &str) {
    match Command::new(program).args(args).output() {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let text = text.trim();
            if !text.is_empty() {
                log_info!("{what}: {}", text.lines().last().unwrap_or(""));
            }
        }
        // mdadm and vgchange exit with an error status when there is nothing to assemble.
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => log_warn!("{what}: cannot run {program}: {error}"),
    }
}
