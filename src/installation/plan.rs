//! Plan d'installation : TOUTES les questions d'abord, l'installation ensuite.
//!
//! `InstallPlan::collect` pose les questions et garde les réponses en mémoire :
//! rien n'est écrit sur le disque. `print_summary` affiche le récapitulatif,
//! `ask_decision` demande la confirmation FINALE (par défaut : annuler). Ce n'est
//! qu'après elle que `install::apply` partitionne, formate et copie, en
//! affichant les étapes au fur et à mesure.
//!
//! Annuler ou recommencer avant la confirmation ne modifie jamais le disque.
//! (Seule exception : la disposition du clavier, chargée dans la session live
//! pour pouvoir taper les mots de passe.)

use colored::Colorize;
use inquire::{Confirm, MultiSelect, Select};

use std::path::Path;

use crate::installation::bootloader::bootloader::{BootMode, detect_boot_mode};
use crate::installation::bootloader::uefi::find_shared_efi_partition;
use crate::installation::hostname::get_hostname;
use crate::installation::local::lang::setup_lang;
use crate::installation::local::local::ask_locale;
use crate::installation::local::timezone::ask_timezone;
use crate::installation::network::network::{NetworkPlan, ask_network};
use crate::filesystem::disk::detect_disks;
use crate::installation::partition::{
    DiskKind, DiskOption, largest_free_space, select_disk_interactive,
};
use crate::installation::crypt::RootStack;
use crate::installation::raid::{RaidLevel, RaidPlan};
use crate::installation::users::questions::{AccountsPlan, ask_accounts};
use crate::log_info;

/// Comment le disque choisi sera préparé.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    /// Disque entier : effacé, partitions créées automatiquement.
    EntireDisk,
    /// fdisk est lancé sur le disque, puis on choisit la partition.
    Manual,
    /// Partition existante : seulement formatée.
    ExistingPartition,
    /// Plusieurs disques en RAID logiciel (docs/SERVER.md) : tous effacés, /boot en RAID 1,
    /// racine au niveau choisi.
    Raid,
    /// À côté des systèmes existants (Windows, Linux) : on utilise le plus grand espace
    /// NON alloué du disque. Rien n'est redimensionné, rien n'est effacé.
    FreeSpace,
}

pub struct InstallPlan {
    pub keyboard: String,
    pub boot_mode: BootMode,
    pub target: DiskOption,
    pub layout: Layout,
    pub accounts: AccountsPlan,
    pub hostname: String,
    pub locale: String,
    pub timezone: String,
    pub network: NetworkPlan,
    /// Seulement avec `Layout::Raid` : `target` est alors le premier disque de la grappe.
    pub raid: Option<RaidPlan>,
    /// Install the Secure Boot chain (shim + MOK) even when the firmware does not enforce it.
    pub secure_boot: bool,
    /// LUKS and/or LVM between the disk and the root filesystem (EntireDisk and Raid only).
    pub root_stack: RootStack,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision {
    Install,
    StartOver,
    Cancel,
}

/// Nombre d'étapes de l'installation (affiché « [3/14] »).
pub fn count_steps(layout: Layout, boot_mode: BootMode) -> usize {
    // formatage root, montage, UUID, rootfs, comptes, hostname, langue,
    // fuseau, réseau, bootloader, permissions, sauvegarde des réponses,
    // fin (sync + démontage + fsck)
    let mut steps = 13;

    if layout != Layout::ExistingPartition {
        steps += 1; // partitionnement
    }
    if matches!(layout, Layout::EntireDisk | Layout::Raid) && boot_mode != BootMode::Legacy {
        steps += 1; // formatage de l'ESP (de chaque disque, pour le RAID)
    }
    if layout == Layout::Raid {
        steps += 1; // formatage du tableau /boot (RAID 1)
    }
    steps
}

fn layout_description(layout: Layout, boot_mode: BootMode, device: &str) -> String {
    match layout {
        Layout::EntireDisk => match boot_mode {
            BootMode::Efi => format!(
                "ERASE ALL of {device}, create an EFI partition + a root partition"
            ),
            BootMode::Legacy => format!(
                "ERASE ALL of {device}, create a BIOS Boot partition + a root partition"
            ),
            BootMode::RaspberryPi => format!(
                "ERASE ALL of {device}, create the Raspberry Pi firmware partition (FAT) + a root partition"
            ),
        },
        Layout::Manual => format!(
            "fdisk will be started on {device} (nothing is written until you press 'w'), \
             then you pick the root partition, which is formatted"
        ),
        Layout::ExistingPartition => format!("ERASE ALL data of the partition {device} (formatted as ext4)"),
        Layout::Raid => format!(
            "ERASE ALL of the RAID disks (starting with {device}): one EFI or BIOS Boot partition per disk, \
             /boot in RAID 1 and the root in the chosen RAID level"
        ),
        Layout::FreeSpace => format!(
            "NO existing data is erased: a root partition is created in the largest free space of {device}, \
             the other systems are kept and added to the boot menu"
        ),
    }
}

/// Les trois façons d'utiliser un disque entier, quand la machine en a plusieurs ou que le
/// disque a de la place libre.
const CHOICE_ENTIRE: &str = "Erase the entire disk and use it";
const CHOICE_FREE: &str = "Install next to the existing systems (use the largest free space)";
const CHOICE_RAID: &str = "RAID: use several disks together (all erased)";
const CHOICE_MANUAL: &str = "Partition it myself with fdisk";

fn ask_disk_layout(
    boot_mode: BootMode,
    target: &DiskOption,
) -> Result<(Layout, Option<RaidPlan>, DiskOption), String> {
    // Next to other systems: needs free space, and (UEFI) an ESP to share with them.
    let free = largest_free_space(&target.device).filter(|_| {
        boot_mode == BootMode::Legacy || find_shared_efi_partition(Path::new(&target.device)).is_ok()
    });
    let others = detect_disks().len() >= 2;

    // The historical question when there is nothing else to offer.
    if free.is_none() && !others {
        let prompt = match boot_mode {
            BootMode::Efi => "Use entire disk and create EFI + root partitions?",
            BootMode::Legacy => "Use entire disk and create BIOS Boot + root partitions?",
            BootMode::RaspberryPi => "Use entire disk and create firmware + root partitions?",
        };

        let entire = Confirm::new(prompt)
            .with_default(false)
            .with_help_message("Nothing is changed yet: you confirm at the very end")
            .prompt()
            .map_err(|e| format!("Confirmation error: {}", e))?;

        let layout = if entire { Layout::EntireDisk } else { Layout::Manual };
        return Ok((layout, None, target.clone()));
    }

    let mut choices = vec![CHOICE_ENTIRE];
    if free.is_some() {
        choices.push(CHOICE_FREE);
    }
    if others {
        choices.push(CHOICE_RAID);
    }
    choices.push(CHOICE_MANUAL);

    let choice = Select::new("How should Senbit use the disk?", choices)
        .with_help_message("Nothing is changed yet: you confirm at the very end")
        .prompt()
        .map_err(|e| format!("Selection error: {}", e))?;

    match choice {
        CHOICE_FREE => Ok((Layout::FreeSpace, None, target.clone())),
        CHOICE_RAID => {
            let (raid, first) = ask_raid()?;
            Ok((Layout::Raid, Some(raid), first))
        }
        CHOICE_MANUAL => Ok((Layout::Manual, None, target.clone())),
        _ => Ok((Layout::EntireDisk, None, target.clone())),
    }
}

const STACK_PLAIN: &str = "Plain ext4";
const STACK_LVM: &str = "LVM";
const STACK_LUKS: &str = "Encrypted (LUKS2)";
const STACK_BOTH: &str = "LVM on an encrypted disk (LUKS2)";

/// What sits between the disk and the root filesystem; the passphrase is asked twice.
fn ask_root_stack() -> Result<RootStack, String> {
    let choice = Select::new(
        "Root filesystem:",
        vec![STACK_PLAIN, STACK_LUKS, STACK_LVM, STACK_BOTH],
    )
    .with_help_message("Encryption asks for the passphrase at every boot; /boot stays unencrypted")
    .prompt()
    .map_err(|e| format!("Selection error: {}", e))?;

    let encrypted = matches!(choice, STACK_LUKS | STACK_BOTH);
    let lvm = matches!(choice, STACK_LVM | STACK_BOTH);

    let luks_passphrase = if encrypted {
        let passphrase = inquire::Password::new("Disk encryption passphrase:")
            .with_help_message("There is no way to recover the data if it is lost")
            .with_display_mode(inquire::PasswordDisplayMode::Masked)
            .prompt()
            .map_err(|e| format!("Passphrase error: {}", e))?;
        Some(passphrase)
    } else {
        None
    };

    Ok(RootStack { lvm, luks_passphrase })
}

/// Les disques (au moins 2) puis le niveau de RAID.
fn ask_raid() -> Result<(RaidPlan, DiskOption), String> {
    let disks: Vec<String> = detect_disks().into_iter().map(|name| format!("/dev/{name}")).collect();

    let level_labels: Vec<String> = RaidLevel::ALL.iter().map(|level| level.label()).collect();
    let level_label = Select::new("RAID level:", level_labels.clone())
        .prompt()
        .map_err(|e| format!("Selection error: {}", e))?;
    let level = RaidLevel::ALL[level_labels.iter().position(|l| *l == level_label).unwrap_or(0)];

    let chosen = MultiSelect::new("Disks of the array (space to select, ALL of them are erased):", disks)
        .with_help_message("Do not select the disk of the installation USB stick")
        .prompt()
        .map_err(|e| format!("Selection error: {}", e))?;

    let raid = RaidPlan { level, disks: chosen };
    raid.validate()?;

    let first = raid.disks[0].clone();
    let target = DiskOption {
        name: first.trim_start_matches("/dev/").to_string(),
        device: first,
        kind: DiskKind::Disk,
    };
    Ok((raid, target))
}

impl InstallPlan {
    /// Poses toutes les questions. N'écrit rien sur le disque.
    pub fn collect() -> Result<InstallPlan, String> {
        // Keyboard: loaded in the live session so that the passwords are typed
        // with the right layout.
        let keyboard =
            setup_lang().map_err(|e| format!("Language setup failed: {}", e))?;

        let boot_mode =
            detect_boot_mode().map_err(|e| format!("Failed to detect boot mode: {}", e))?;

        match boot_mode {
            BootMode::Efi => log_info!("{}", "Boot mode: UEFI".cyan().bold()),
            BootMode::Legacy => log_info!("{}", "Boot mode: Legacy BIOS".cyan().bold()),
            BootMode::RaspberryPi => log_info!("{}", "Boot mode: Raspberry Pi".cyan().bold()),
        }

        let target = select_disk_interactive().ok_or_else(|| "No disk selected".to_string())?;

        let (layout, raid, target) = match target.kind {
            DiskKind::Disk => ask_disk_layout(boot_mode, &target)?,
            DiskKind::Partition => (Layout::ExistingPartition, None, target),
        };

        let root_stack = if matches!(layout, Layout::EntireDisk | Layout::Raid) {
            ask_root_stack()?
        } else {
            RootStack::default()
        };

        let accounts =
            ask_accounts().map_err(|e| format!("User configuration failed: {}", e))?;

        let hostname = get_hostname().map_err(|e| format!("Hostname: {}", e))?;

        let locale = ask_locale().map_err(|e| format!("Language selection failed: {}", e))?;

        let timezone = ask_timezone().map_err(|e| format!("Timezone selection failed: {}", e))?;

        let network = ask_network().map_err(|e| format!("Network configuration failed: {}", e))?;

        Ok(InstallPlan {
            keyboard,
            boot_mode,
            target,
            layout,
            accounts,
            hostname,
            locale,
            timezone,
            network,
            raid,
            secure_boot: false,
            root_stack,
        })
    }

    pub fn total_steps(&self) -> usize {
        count_steps(self.layout, self.boot_mode) + self.root_stack.extra_steps(self.layout == Layout::Raid)
    }

    /// Lignes (libellé, valeur) du récapitulatif. Jamais de mot de passe.
    pub fn summary_lines(&self) -> Vec<(&'static str, String)> {
        let boot = match self.boot_mode {
            BootMode::Efi => "UEFI",
            BootMode::Legacy => "Legacy BIOS",
            BootMode::RaspberryPi => "Raspberry Pi",
        };
        let kind = match self.target.kind {
            DiskKind::Disk => "disk",
            DiskKind::Partition => "partition",
        };

        vec![
            ("Keyboard", self.keyboard.clone()),
            ("Boot mode", boot.to_string()),
            (
                "Target",
                match &self.raid {
                    Some(raid) => raid.summary(),
                    None => format!("{} ({})", self.target.device, kind),
                },
            ),
            ("Root filesystem", self.root_stack.describe()),
            (
                "Disk changes",
                layout_description(self.layout, self.boot_mode, &self.target.device),
            ),
            (
                "User",
                format!(
                    "{} (home {}, shell {})",
                    self.accounts.username, self.accounts.home, self.accounts.shell
                ),
            ),
            ("Passwords", "root and user (hidden)".to_string()),
            ("Hostname", self.hostname.clone()),
            ("Language", self.locale.clone()),
            ("Timezone", self.timezone.clone()),
            ("Network", self.network.summary()),
        ]
    }

    pub fn print_summary(&self) {
        println!();
        println!("{}", "═══ Installation summary ═══".cyan().bold());
        for (label, value) in self.summary_lines() {
            println!("  {} {}", format!("{:<13}", format!("{label}:")).bold(), value);
        }
        println!();
        println!(
            "  {}",
            format!(
                "{} steps will run. Nothing has been written to the disk yet.",
                self.total_steps()
            )
            .green()
        );
        println!();
    }
}

/// Confirmation finale. Le choix par défaut (Entrée) est d'annuler.
pub fn ask_decision(plan: &InstallPlan) -> Result<Decision, String> {
    let install = match &plan.raid {
        Some(raid) => format!("INSTALL now (modifies {})", raid.disks.join(", ")),
        None => format!("INSTALL now (modifies {})", plan.target.device),
    };
    let start_over = "Start over (change the answers)".to_string();
    let cancel = "Cancel (nothing is modified)".to_string();

    let choice = Select::new(
        "Ready to install?",
        vec![cancel.clone(), start_over.clone(), install.clone()],
    )
    .prompt()
    .map_err(|e| format!("Confirmation error: {}", e))?;

    Ok(if choice == install {
        Decision::Install
    } else if choice == start_over {
        Decision::StartOver
    } else {
        Decision::Cancel
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_counts() {
        // 13 steps of `install::apply` without partitioning (the tests said 12 since the step
        // "Saving the answers" was added: they were never run).
        assert_eq!(count_steps(Layout::ExistingPartition, BootMode::Legacy), 13);
        assert_eq!(count_steps(Layout::ExistingPartition, BootMode::Efi), 13);
        assert_eq!(count_steps(Layout::Manual, BootMode::Legacy), 14);
        assert_eq!(count_steps(Layout::Manual, BootMode::Efi), 14);
        assert_eq!(count_steps(Layout::EntireDisk, BootMode::Legacy), 14);
        assert_eq!(count_steps(Layout::EntireDisk, BootMode::Efi), 15);
        // RAID: one more step than the entire disk (the /boot array is formatted too).
        assert_eq!(count_steps(Layout::Raid, BootMode::Legacy), 15);
        assert_eq!(count_steps(Layout::Raid, BootMode::Efi), 16);
        // Free space: partitioning only, the ESP of the other systems is reused.
        assert_eq!(count_steps(Layout::FreeSpace, BootMode::Legacy), 14);
        assert_eq!(count_steps(Layout::FreeSpace, BootMode::Efi), 14);
    }

    #[test]
    fn destructive_layouts_say_so() {
        let entire = layout_description(Layout::EntireDisk, BootMode::Efi, "/dev/sda");
        assert!(entire.contains("ERASE ALL of /dev/sda"));
        assert!(entire.contains("EFI"));
        let part = layout_description(Layout::ExistingPartition, BootMode::Legacy, "/dev/sda2");
        assert!(part.contains("ERASE ALL data of the partition /dev/sda2"));
        let manual = layout_description(Layout::Manual, BootMode::Efi, "/dev/sda");
        assert!(manual.contains("fdisk"));
        let raid = layout_description(Layout::Raid, BootMode::Efi, "/dev/sda");
        assert!(raid.contains("ERASE ALL of the RAID disks"));
        let free = layout_description(Layout::FreeSpace, BootMode::Efi, "/dev/sda");
        assert!(free.contains("NO existing data is erased"));
        assert!(crate::installation::partition::MIN_FREE_MIB >= 4096);
    }
}
