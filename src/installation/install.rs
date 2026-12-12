//! Installation de Senbit.
//!
//! Déroulement :
//!
//!   1. `InstallPlan::collect` : TOUTES les questions (clavier, disque, comptes,
//!      hostname, langue, fuseau, réseau). Rien n'est écrit sur le disque.
//!   2. Récapitulatif, puis confirmation FINALE (par défaut : annuler). On peut
//!      annuler ou tout recommencer, sans que le disque ait été touché.
//!   3. `apply` : partitionnement, formatage, copie, comptes, bootloader...
//!      Chaque étape est affichée au fur et à mesure (« [ 3/14] ... »).

use colored::Colorize;

use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::log_info;

use crate::installation::answers::{ERASE_CONFIRMATION, ProvisionSection};
use crate::installation::autoinstall::{self, Found};
use crate::installation::bootloader::bootloader::{BootMode, BootOptions, setup_bootloader};
use crate::installation::hostname::write_hostname;
use crate::installation::local::local::apply_locale;
use crate::installation::local::timezone::apply_timezone;
use crate::installation::network::network::apply_network;
use crate::installation::partition::{
    create_encrypted_layout_partitions, create_free_space_partition, create_legacy_partitions, create_pi_partitions, create_uefi_partitions,
    efi_partition_of,
    format_efi_partition, format_partition, manual_partitioning,
};
use crate::installation::plan::{Decision, InstallPlan, Layout, ask_decision};
use crate::installation::crypt;
use crate::installation::raid;
use crate::installation::rootfs::setup_rootfs;
use crate::installation::users::perms::set_sys_perms;
use crate::installation::users::user::setup_users;

use crate::filesystem::disk::get_partition_uuid;
use crate::filesystem::fs::{mount, unmount};

/// Résultat de l'installation (l'annulation n'est pas une erreur).
pub enum Outcome {
    Installed,
    /// Installed, and the answers file asks to power off instead of rebooting (images, test VMs).
    InstalledPowerOff,
    Cancelled,
}

/// Affichage des étapes : « [ 3/14] Formatting the root partition... ».
struct Steps {
    total: usize,
    current: usize,
    started: Instant,
    step_started: Instant,
}

impl Steps {
    fn new(total: usize) -> Self {
        Steps {
            total,
            current: 0,
            started: Instant::now(),
            step_started: Instant::now(),
        }
    }

    fn begin(&mut self, label: &str) {
        self.current += 1;
        self.step_started = Instant::now();
        println!(
            "{} {}",
            format!("[{:>2}/{}]", self.current, self.total).cyan().bold(),
            label.bold()
        );
    }

    fn done(&self) {
        println!(
            "       {} {}",
            "done".green().bold(),
            format!("({:.1}s)", self.step_started.elapsed().as_secs_f32()).dimmed()
        );
    }

    fn finish(&self) {
        println!(
            "\n{} {}",
            "Installation finished in".green().bold(),
            format!("{:.0}s.", self.started.elapsed().as_secs_f32()).green().bold()
        );
    }
}

/// Le plan d'une installation sans questions, ou la raison pour laquelle elle est impossible.
fn prepare_unattended(found: &Found) -> Result<InstallPlan, String> {
    // The one condition to erase a disk without asking.
    if found.answers.install.confirm != ERASE_CONFIRMATION {
        return Err(format!(
            "[install] confirm = \"{ERASE_CONFIRMATION}\" is missing: the installer never erases a disk without it"
        ));
    }
    found.answers.into_plan(&found.exclude)
}

/// Résumé, puis compte à rebours. `true` : on installe ; `false` : annulé à la console.
fn countdown(found: &Found, plan: &InstallPlan) -> bool {
    println!(
        "\n{} {}",
        "Unattended installation".bold().cyan(),
        format!("(answers: {})", found.source).dimmed()
    );
    plan.print_summary();

    let seconds = found.answers.install.countdown;
    if seconds == 0 {
        return true;
    }

    println!(
        "{}",
        format!(
            "ERASING in {seconds} seconds. Press Enter to cancel and answer the questions instead."
        )
        .yellow()
        .bold()
    );
    // Nobody at the console (or no console at all): the timeout starts the installation.
    crate::system::repair::read_line_within(seconds as i32).is_none()
}

/// Pose les questions, demande la confirmation finale, puis installe. Avec un fichier de
/// réponses (voir autoinstall.rs), il n'y a ni questions ni confirmation : seulement le compte
/// à rebours. Un fichier inutilisable est signalé, puis les questions sont posées.
pub fn install_system(preloaded: Option<Found>) -> Result<Outcome, String> {
    let found = match preloaded {
        Some(found) => Some(Ok(found)),
        None => autoinstall::find(),
    };

    match found {
        Some(Ok(found)) => match prepare_unattended(&found) {
            Ok(plan) => {
                if countdown(&found, &plan) {
                    apply(&plan, Some(&found.answers.provision))?;
                    return Ok(if found.answers.install.reboot {
                        Outcome::Installed
                    } else {
                        Outcome::InstalledPowerOff
                    });
                }
                println!("{}", "Unattended installation cancelled.".yellow());
            }
            Err(message) => unattended_impossible(&message),
        },
        Some(Err(message)) => unattended_impossible(&message),
        None => {}
    }

    loop {
        let plan = InstallPlan::collect()?;

        plan.print_summary();

        match ask_decision(&plan)? {
            Decision::Install => {
                apply(&plan, None)?;
                return Ok(Outcome::Installed);
            }
            Decision::StartOver => {
                println!("{}", "Starting over...".yellow());
                continue;
            }
            Decision::Cancel => return Ok(Outcome::Cancelled),
        }
    }
}

fn unattended_impossible(message: &str) {
    println!(
        "{} {message}",
        "Unattended installation not possible:".yellow().bold()
    );
    println!("{}", "Switching to the interactive installer.".yellow());
}

/// Applique le plan : à partir d'ici le disque est modifié. `provision` : les tâches du
/// premier démarrage (fichier de réponses), ou rien.
fn apply(plan: &InstallPlan, provision: Option<&ProvisionSection>) -> Result<(), String> {
    let mut steps = Steps::new(plan.total_steps());
    let device = plan.target.device.as_str();

    println!(
        "\n{}",
        format!("Installing Senbit on {device}...").cyan().bold()
    );

    // ========================================================
    // Partitioning
    // ========================================================

    // A /boot partition of its own (LUKS / LVM roots on a single disk); a RAID has its array.
    let mut split_boot: Option<String> = None;

    let (partition_device, efi_partition) = match plan.layout {
        Layout::EntireDisk
            if plan.root_stack.needs_boot_partition() && plan.boot_mode != BootMode::RaspberryPi =>
        {
            let efi = plan.boot_mode == BootMode::Efi;
            steps.begin(&format!("Partitioning {device} (ESP/BIOS Boot, /boot, root container)"));
            let (boot, root) = create_encrypted_layout_partitions(device, efi)
                .map_err(|e| format!("Partitioning failed: {}", e))?;
            steps.done();
            split_boot = Some(boot);
            (root, if efi { Some(efi_partition_of(device)) } else { None })
        }
        Layout::EntireDisk => {
            steps.begin(&format!("Creating the partitions on {device}"));
            let created = match plan.boot_mode {
                BootMode::Efi => {
                    let (efi, root) = create_uefi_partitions(device)
                        .map_err(|e| format!("Partitioning failed: {}", e))?;
                    (root, Some(efi))
                }
                BootMode::Legacy => {
                    let root = create_legacy_partitions(device)
                        .map_err(|e| format!("Partitioning failed: {}", e))?;
                    (root, None)
                }
                BootMode::RaspberryPi => {
                    let (firmware, root) = create_pi_partitions(device)
                        .map_err(|e| format!("Partitioning failed: {}", e))?;
                    (root, Some(firmware))
                }
            };
            steps.done();
            created
        }
        Layout::Manual => {
            steps.begin(&format!("Manual partitioning of {device} (fdisk)"));
            let root = manual_partitioning(device)
                .map_err(|e| format!("Manual partitioning failed: {}", e))?;
            steps.done();
            (root, None)
        }
        Layout::ExistingPartition => (device.to_string(), None),
        Layout::Raid => {
            let raid = plan.raid.as_ref().ok_or("RAID layout without a RAID plan")?;
            steps.begin(&format!("Creating the partitions and the RAID arrays ({})", raid.summary()));
            raid::create(raid, plan.boot_mode == BootMode::Efi)
                .map_err(|e| format!("RAID creation failed: {}", e))?;
            steps.done();
            // The ESPs (one per disk) and the /boot array are formatted below.
            (raid::ROOT_ARRAY.to_string(), None)
        }
        Layout::FreeSpace => {
            steps.begin(&format!("Creating the root partition in the free space of {device}"));
            let root = create_free_space_partition(device, plan.boot_mode == BootMode::Legacy)
                .map_err(|e| format!("Partitioning failed: {}", e))?;
            steps.done();
            // The ESP of the other systems is reused: never formatted.
            (root, None)
        }
    };

    // ========================================================
    // Formatting
    //
    //   UEFI   : ESP -> FAT32, root -> ext4
    //   Legacy : BIOS Boot -> no filesystem, root -> ext4
    // ========================================================

    if matches!(plan.boot_mode, BootMode::Efi | BootMode::RaspberryPi) {
        if let Some(efi) = &efi_partition {
            steps.begin(&format!("Formatting the EFI / firmware partition {efi}"));
            format_efi_partition(efi).map_err(|e| format!("EFI format failed: {}", e))?;
            steps.done();
        }
    }

    if plan.layout == Layout::Raid {
        let raid = plan.raid.as_ref().ok_or("RAID layout without a RAID plan")?;

        if plan.boot_mode == BootMode::Efi {
            steps.begin("Formatting the EFI partition of every disk");
            for disk in &raid.disks {
                format_efi_partition(&efi_partition_of(disk))
                    .map_err(|e| format!("EFI format failed: {}", e))?;
            }
            steps.done();
        }

        steps.begin(&format!("Formatting the /boot array {} (ext4)", raid::BOOT_ARRAY));
        format_partition(raid::BOOT_ARRAY).map_err(|e| format!("Format failed: {}", e))?;
        steps.done();
    }

    if let Some(boot) = &split_boot {
        steps.begin(&format!("Formatting the /boot partition {boot} (ext4)"));
        format_partition(boot).map_err(|e| format!("Format failed: {}", e))?;
        steps.done();
    }

    // LUKS and/or LVM: the filesystem goes on what they expose, not on the partition.
    let partition_device = if plan.root_stack.is_plain() {
        partition_device
    } else {
        steps.begin(&format!("Setting up {} on {partition_device}", plan.root_stack.describe()));
        let device = crypt::setup(&partition_device, &plan.root_stack)
            .map_err(|e| format!("Volume setup failed: {}", e))?;
        steps.done();
        device
    };

    steps.begin(&format!("Formatting the root partition {partition_device} (ext4)"));
    format_partition(&partition_device).map_err(|e| format!("Format failed: {}", e))?;
    steps.done();

    // ========================================================
    // Mount root
    // ========================================================

    let boot_device: Option<String> = if plan.layout == Layout::Raid {
        Some(raid::BOOT_ARRAY.to_string())
    } else {
        split_boot.clone()
    };

    let mount_point = Path::new(crate::installation::INSTALL_ROOT);
    let boot_mount_point = format!("{}/boot", crate::installation::INSTALL_ROOT);

    steps.begin(&format!("Mounting {partition_device} on {}", mount_point.display()));
    mount(&partition_device, crate::installation::INSTALL_ROOT, None)
        .map_err(|e| format!("Failed to mount: {}", e))?;
    if plan.boot_mode == BootMode::RaspberryPi {
        if let Some(firmware) = &efi_partition {
            // The firmware partition is read by the Pi's firmware: it must be in place before
            // the bootloader step copies the kernel there.
            mount(firmware, &format!("{}/{}", crate::installation::INSTALL_ROOT, crate::installation::bootloader::pi::FIRMWARE_DIR), None)
                .map_err(|e| format!("Failed to mount {firmware}: {}", e))?;
        }
    }
    if let Some(boot) = &boot_device {
        // /boot is its own filesystem (RAID array or partition): mounted BEFORE the files are
        // copied, so that the kernel and GRUB end up on it.
        mount(boot, &boot_mount_point, None).map_err(|e| format!("Failed to mount {boot}: {}", e))?;
    }
    steps.done();

    steps.begin("Reading the root partition UUID");
    let root_uuid = get_partition_uuid(&partition_device)
        .map_err(|e| format!("Failed to get partition UUID: {}", e))?;
    steps.done();

    // ========================================================
    // System files
    // ========================================================

    steps.begin("Copying the system files (this takes a while)");
    setup_rootfs(
        // install the installation file
        Path::new("/"),
        mount_point,
        &root_uuid,
    )
    .map_err(|e| format!("Failed to setup rootfs: {}", e))?;
    if plan.boot_mode == BootMode::RaspberryPi {
        if let Some(firmware) = &efi_partition {
            let uuid = get_partition_uuid(firmware).map_err(|e| format!("Failed to get the firmware partition UUID: {}", e))?;
            append_fstab(mount_point, &format!("UUID={uuid} /boot/firmware vfat defaults 0 2\n"))
                .map_err(|e| format!("Failed to write /etc/fstab: {}", e))?;
        }
    }
    if let Some(boot) = &boot_device {
        let boot_uuid = get_partition_uuid(boot)
            .map_err(|e| format!("Failed to get the /boot UUID: {}", e))?;
        append_fstab(mount_point, &format!("UUID={boot_uuid} /boot ext4 defaults 0 2\n"))
            .map_err(|e| format!("Failed to write /etc/fstab: {}", e))?;
    }
    steps.done();

    // ========================================================
    // Configuration (answers collected before the confirmation)
    // ========================================================

    steps.begin(&format!("Creating the accounts (root and {})", plan.accounts.username));
    setup_users(mount_point, &plan.accounts)?;
    steps.done();

    steps.begin(&format!("Setting the hostname ({})", plan.hostname));
    write_hostname(mount_point, &plan.hostname)
        .map_err(|e| format!("Failed to set hostname: {}", e))?;
    steps.done();

    steps.begin(&format!("Setting the language ({})", plan.locale));
    apply_locale(mount_point, &plan.locale)
        .map_err(|e| format!("Failed to setup locale: {}", e))?;
    steps.done();

    steps.begin(&format!("Setting the timezone ({})", plan.timezone));
    apply_timezone(mount_point, &plan.timezone)
        .map_err(|e| format!("Failed to setup timezone: {}", e))?;
    steps.done();

    steps.begin(&format!("Configuring the network ({})", plan.network.summary()));
    apply_network(mount_point, &plan.network)
        .map_err(|e| format!("Failed to setup network: {}", e))?;
    steps.done();

    // ========================================================
    // Bootloader and permissions
    // ========================================================

    steps.begin("Installing the bootloader");
    let options = BootOptions {
        // Dual boot: the ESP (or the MBR) is shared with the other systems.
        shared: plan.layout == Layout::FreeSpace,
        // RAID: GRUB on every disk of the array (the first one is `device`).
        extra_disks: match (&plan.raid, plan.layout) {
            (Some(raid), Layout::Raid) => raid.disks.iter().skip(1).map(PathBuf::from).collect(),
            _ => Vec::new(),
        },
        secure_boot: plan.secure_boot,
    };
    setup_bootloader(mount_point, Path::new(device), &root_uuid, &options)
        .map_err(|e| format!("Failed to install bootloader: {}", e))?;
    if plan.layout == Layout::Raid {
        raid::write_config(mount_point).map_err(|e| format!("Failed to write mdadm.conf: {}", e))?;
    }
    steps.done();

    steps.begin("Setting the system permissions");
    set_sys_perms(mount_point).map_err(|e| format!("Failed to set sys perms: {}", e))?;
    steps.done();

    // ========================================================
    // Answers and first-boot tasks
    // ========================================================

    steps.begin("Saving the answers (/etc/senbit/install.toml) and the first-boot tasks");
    autoinstall::save_to_target(mount_point, plan, provision)
        .map_err(|e| format!("Failed to save the answers: {}", e))?;
    steps.done();

    // ========================================================
    // Unmount and check
    // ========================================================

    steps.begin("Writing everything to the disk, unmounting and checking the filesystem");

    // Make sure everything is on the disk before the unmount.
    let _ = std::process::Command::new("sync").status();

    if plan.boot_mode == BootMode::RaspberryPi {
        let firmware = format!("{}/{}", crate::installation::INSTALL_ROOT, crate::installation::bootloader::pi::FIRMWARE_DIR);
        let _ = unmount(&firmware);
    }

    if let Some(boot) = &boot_device {
        unmount(&boot_mount_point).map_err(|e| format!("Failed to unmount /boot: {}", e))?;
        let _ = std::process::Command::new("e2fsck").args(["-f", "-y", boot]).status();
    }

    unmount(crate::installation::INSTALL_ROOT)
        .map_err(|e| format!("Failed to unmount: {}", e))?;
    crypt::teardown(&plan.root_stack);

    // Check the new filesystem (best effort: e2fsck may not be installed).
    // Exit codes 0 and 1 (= errors corrected) are fine.
    match std::process::Command::new("e2fsck")
        .args(["-f", "-y", &partition_device])
        .status()
    {
        Ok(status) => log_info!("e2fsck finished: {}", status),
        Err(e) => log_info!("e2fsck not run: {}", e),
    }
    steps.done();

    steps.finish();

    // Secure Boot: the one-time password of the key enrollment (docs/SECUREBOOT.md).
    if let Some(password) = crate::installation::bootloader::secureboot::take_password() {
        println!(
            "\n{}\n  At the next boot a blue screen (MokManager) appears: choose \"Enroll MOK\",\n  \"Continue\", \"Yes\", and type this one-time password: {}\n",
            "SECURE BOOT: the Senbit key must be enrolled.".yellow().bold(),
            password.bold()
        );
    }
    Ok(())
}

/// Adds a line to the /etc/fstab of the new system.
fn append_fstab(mount_point: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;

    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(mount_point.join("etc/fstab"))?
        .write_all(line.as_bytes())
}
