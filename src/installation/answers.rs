//! The answers file: everything the installer asks, written once, so that a machine installs
//! itself with no question (docs/INSTALLER.md, "Unattended installation").
//!
//! One TOML file, five sections:
//!
//!   [install]    which disk, and the permission to erase it
//!   [system]     hostname, keyboard, language, timezone
//!   [network]    the network card, DHCP or a static address
//!   [accounts]   root and one user (a SHA-512 hash is preferred to a clear password)
//!   [provision]  what the FIRST BOOT does: packages, services, files, commands
//!
//! The same format is written at the end of every installation, interactive or not, to
//! /etc/senbit/install.toml of the new system (with hashed passwords): copy it to install the
//! same machine again, or a hundred like it.
//!
//! Nothing here touches the disk. `Answers::into_plan` turns the file into the very same
//! `InstallPlan` the questions produce, so the installation itself is one code path.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::filesystem::disk::{detect_disks, detect_partitions};
use crate::installation::bootloader::bootloader::detect_boot_mode;
use crate::installation::local::lang::set_keyboard_layout;
use crate::installation::network::network::{NetworkMode, NetworkPlan};
use crate::installation::partition::{DiskKind, DiskOption, largest_free_space};
use crate::installation::plan::{InstallPlan, Layout};
use crate::installation::crypt::RootStack;
use crate::installation::raid::{RaidLevel, RaidPlan};
use crate::installation::users::questions::AccountsPlan;
use crate::utils::crypto::hash::hash_shadow_password;
use crate::utils::network::{detect_network_interfaces, filter_network_interfaces};

/// The word that allows the installer to erase a disk without asking.
pub const ERASE_CONFIRMATION: &str = "erase";

/// The version of the answers file format. Written at the top of every file, and checked when one
/// is read: a file of another format is refused with a clear message instead of being half
/// understood. The format of a major version of Senbit does not change incompatibly
/// (docs/STABILITY.md).
pub const FORMAT_VERSION: u32 = 1;

fn format_version() -> u32 {
    FORMAT_VERSION
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Answers {
    /// First, before the sections: TOML writes plain values before tables.
    #[serde(default = "format_version")]
    pub version: u32,
    pub install: InstallSection,
    pub system: SystemSection,
    pub network: NetworkSection,
    pub accounts: AccountsSection,
    pub provision: ProvisionSection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallSection {
    /// Must be "erase": without it nothing is erased and the interactive installer starts.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub confirm: String,
    /// "/dev/vda", "vda", or "auto" (the only disk of the machine).
    pub disk: String,
    /// "entire-disk" (erased and partitioned), "partition" (an existing one, formatted), "raid"
    /// (several disks, all erased: see `disks` and `raid_level`) or "free-space" (next to the
    /// systems already on `disk`: the largest free space, nothing erased or resized).
    pub layout: String,
    /// layout = "raid" only: "0", "1", "5", "6" or "10".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub raid_level: String,
    /// layout = "raid" only: the disks of the array, "/dev/sda" or "sda" (`disk` is ignored).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<String>,
    /// layout = "entire-disk" or "raid": LVM between the disk (or the array) and the root
    /// filesystem (volume group `senbit`, logical volume `root`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub lvm: bool,
    /// layout = "entire-disk" or "raid": LUKS2 encryption of the root (LVM, if asked, is inside).
    /// /boot stays on its own plain partition. Needs `luks_passphrase`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub luks: bool,
    /// The passphrase of the LUKS container, in clear: the answers file must be kept secret. It is
    /// never written to the copy saved on the installed system (only `luks = true` is).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub luks_passphrase: String,
    /// UEFI: install the Secure Boot chain (shim + MOK) even if the firmware does not enforce it
    /// yet. It is installed anyway when Secure Boot is on (docs/SECUREBOOT.md).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub secure_boot: bool,
    /// Install even when a Senbit is already installed (erasing it).
    pub force: bool,
    /// Reboot when done (true), or power off (false: images, test VMs).
    pub reboot: bool,
    /// Seconds to cancel on the console before the disk is erased (0 = no wait).
    pub countdown: u32,
}

impl Default for InstallSection {
    fn default() -> Self {
        InstallSection {
            confirm: String::new(),
            disk: "auto".to_string(),
            layout: "entire-disk".to_string(),
            raid_level: String::new(),
            disks: Vec::new(),
            lvm: false,
            luks: false,
            luks_passphrase: String::new(),
            secure_boot: false,
            force: false,
            reboot: true,
            countdown: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemSection {
    pub hostname: String,
    pub keyboard: String,
    pub locale: String,
    pub timezone: String,
}

impl Default for SystemSection {
    fn default() -> Self {
        SystemSection {
            hostname: "senbit".to_string(),
            keyboard: "us".to_string(),
            locale: "en_US.UTF-8".to_string(),
            timezone: "UTC".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSection {
    /// "auto" (the only network card) or a name such as "eth0".
    pub interface: String,
    /// "dhcp" or "static".
    pub mode: String,
    /// Static only, "192.168.1.10/24".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gateway: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dns: Vec<String>,
}

impl Default for NetworkSection {
    fn default() -> Self {
        NetworkSection {
            interface: "auto".to_string(),
            mode: "dhcp".to_string(),
            address: String::new(),
            gateway: String::new(),
            dns: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountsSection {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub root_password: String,
    /// A SHA-512 crypt hash ("$6$..."): `openssl passwd -6`, `mkpasswd -m sha-512`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub root_password_hash: String,
    // Keep this a table after the plain values above: TOML writes values first.
    pub user: UserSection,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSection {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub password_hash: String,
    /// Default: /home/<name>.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub home: String,
    /// Default: /bin/sh.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shell: String,
}

/// What the first boot does, once the network is up (senbit-provision.service).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProvisionSection {
    /// Debian packages: `apt-get install`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
    /// systemd units: `systemctl enable --now`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub enable: Vec<String>,
    /// Shell commands, run as root in this order, after the packages and the services.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    /// Power off when everything is done (used to build an image).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub poweroff: bool,
    // Array of tables: last, TOML writes values before tables.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<ProvisionFile>,
}

/// A file written to the new system at INSTALLATION time (so that the packages installed at
/// the first boot find it: their own file is kept, see `--force-confold`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvisionFile {
    pub path: String,
    #[serde(default)]
    pub content: String,
    /// Octal, "0644" by default.
    #[serde(default = "default_file_mode")]
    pub mode: String,
}

fn default_file_mode() -> String {
    "0644".to_string()
}

impl ProvisionSection {
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
            && self.enable.is_empty()
            && self.commands.is_empty()
            && self.files.is_empty()
            && !self.poweroff
    }
}

/* ---------------------------------------------------------------- reading and checking */

impl Answers {
    pub fn parse(text: &str) -> Result<Answers, String> {
        toml::from_str(text).map_err(|error| format!("the answers file is not valid: {error}"))
    }

    pub fn to_toml(&self) -> Result<String, String> {
        toml::to_string(self).map_err(|error| format!("cannot write the answers file: {error}"))
    }

    /// Everything that can be wrong in the file itself (nothing about the machine).
    pub fn validate(&self) -> Result<(), String> {
        if self.version != FORMAT_VERSION {
            return Err(format!(
                "the answers file is in format {} and this installer reads format {FORMAT_VERSION} \
                 (version = {FORMAT_VERSION} at the top of the file)",
                self.version
            ));
        }

        let hostname = &self.system.hostname;
        if hostname.is_empty() || hostname.chars().any(|c| c.is_whitespace()) {
            return Err("system.hostname cannot be empty or contain spaces".to_string());
        }

        if (self.install.lvm || self.install.luks) && !matches!(self.install.layout.as_str(), "entire-disk" | "raid") {
            return Err("install.lvm / install.luks work with layout = \"entire-disk\" or \"raid\"".to_string());
        }
        if self.install.luks && self.install.luks_passphrase.is_empty() {
            return Err("install.luks = true needs install.luks_passphrase".to_string());
        }
        if !self.install.luks && !self.install.luks_passphrase.is_empty() {
            return Err("install.luks_passphrase is set but install.luks is not true".to_string());
        }

        match self.install.layout.as_str() {
            "entire-disk" | "partition" | "free-space" => {}
            "raid" => self.raid_plan()?.validate()?,
            other => {
                return Err(format!(
                    "install.layout '{other}': use \"entire-disk\", \"partition\", \"raid\" or \"free-space\""
                ));
            }
        }

        match self.network.mode.as_str() {
            "dhcp" => {}
            "static" => {
                parse_address(&self.network.address)?;
                if !self.network.gateway.is_empty() {
                    parse_ip("network.gateway", &self.network.gateway)?;
                }
                for server in &self.network.dns {
                    parse_ip("network.dns", server)?;
                }
            }
            other => return Err(format!("network.mode '{other}': use \"dhcp\" or \"static\"")),
        }

        check_password("root", &self.accounts.root_password, &self.accounts.root_password_hash)?;

        let user = &self.accounts.user;
        let valid_name = !user.name.is_empty()
            && user.name != "root"
            && user.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
            && !user.name.starts_with(|c: char| c.is_ascii_digit() || c == '-');
        if !valid_name {
            return Err("accounts.user.name: lowercase letters, digits, '_' and '-', not 'root'".to_string());
        }
        check_password(&user.name, &user.password, &user.password_hash)?;
        if !user.home.is_empty() && !user.home.starts_with('/') {
            return Err("accounts.user.home must be an absolute path".to_string());
        }

        for file in &self.provision.files {
            if !file.path.starts_with('/') || file.path.split('/').any(|part| part == "..") {
                return Err(format!("provision.files path '{}': absolute, without '..'", file.path));
            }
            if u32::from_str_radix(&file.mode, 8).is_err() {
                return Err(format!("provision.files mode '{}' is not octal", file.mode));
            }
        }

        Ok(())
    }

    /// The plan the installer applies. `exclude` lists the disks that must not be chosen by
    /// "auto" (the one the answers file came from).
    pub fn into_plan(&self, exclude: &[String]) -> Result<InstallPlan, String> {
        self.validate()?;

        // Loaded in the live session, like the interactive installer does.
        set_keyboard_layout(&self.system.keyboard)
            .map_err(|error| format!("system.keyboard '{}': {error}", self.system.keyboard))?;

        let boot_mode = detect_boot_mode().map_err(|error| format!("cannot detect the boot mode: {error}"))?;
        let (target, layout, raid) = self.resolve_disk(exclude)?;

        Ok(InstallPlan {
            keyboard: self.system.keyboard.clone(),
            boot_mode,
            target,
            layout,
            accounts: self.accounts_plan(),
            hostname: self.system.hostname.clone(),
            locale: self.system.locale.clone(),
            timezone: self.system.timezone.clone(),
            network: self.network_plan()?,
            raid,
            secure_boot: self.install.secure_boot,
            root_stack: RootStack {
                lvm: self.install.lvm,
                luks_passphrase: self.install.luks.then(|| self.install.luks_passphrase.clone()),
            },
        })
    }

    /// layout = "raid": the level and the disks as written (not yet checked against the machine).
    fn raid_plan(&self) -> Result<RaidPlan, String> {
        let level = RaidLevel::parse(&self.install.raid_level)?;
        let disks = self
            .install
            .disks
            .iter()
            .map(|disk| format!("/dev/{}", disk.trim().trim_start_matches("/dev/")))
            .collect();
        Ok(RaidPlan { level, disks })
    }

    /// The disks of a RAID plan must all exist on this machine, and must not be the one the
    /// answers file came from.
    fn resolve_raid(&self, exclude: &[String]) -> Result<(DiskOption, Layout, Option<RaidPlan>), String> {
        let raid = self.raid_plan()?;
        let available = detect_disks();

        for disk in &raid.disks {
            let name = disk.trim_start_matches("/dev/");
            if !available.iter().any(|candidate| candidate == name) {
                return Err(format!(
                    "install.disks '{disk}' is not a disk of this machine (found: {})",
                    available.join(", ")
                ));
            }
            if exclude.iter().any(|excluded| excluded == name) {
                return Err(format!("install.disks '{disk}' is the disk the answers file was read from"));
            }
        }

        let first = raid.disks[0].clone();
        let target = DiskOption {
            name: first.trim_start_matches("/dev/").to_string(),
            device: first,
            kind: DiskKind::Disk,
        };
        Ok((target, Layout::Raid, Some(raid)))
    }

    fn resolve_disk(&self, exclude: &[String]) -> Result<(DiskOption, Layout, Option<RaidPlan>), String> {
        if self.install.layout == "raid" {
            return self.resolve_raid(exclude);
        }

        let (layout, kind, what, candidates) = match self.install.layout.as_str() {
            "partition" => (Layout::ExistingPartition, DiskKind::Partition, "partition", detect_partitions()),
            "free-space" => (Layout::FreeSpace, DiskKind::Disk, "disk", detect_disks()),
            _ => (Layout::EntireDisk, DiskKind::Disk, "disk", detect_disks()),
        };
        let candidates: Vec<String> = candidates.into_iter().filter(|name| !exclude.contains(name)).collect();

        let wanted = self.install.disk.trim();
        let name = if wanted == "auto" {
            match candidates.as_slice() {
                [only] => only.clone(),
                [] => return Err(format!("no {what} found to install on")),
                several => {
                    return Err(format!(
                        "install.disk = \"auto\" needs exactly one {what}, this machine has {}: {}",
                        several.len(),
                        several.join(", ")
                    ));
                }
            }
        } else {
            let name = wanted.trim_start_matches("/dev/").to_string();
            if !candidates.contains(&name) {
                return Err(format!(
                    "install.disk '{wanted}' is not a {what} of this machine (found: {})",
                    candidates.join(", ")
                ));
            }
            name
        };

        let target = DiskOption { device: format!("/dev/{name}"), name, kind };

        if layout == Layout::FreeSpace && largest_free_space(&target.device).is_none() {
            return Err(format!(
                "install.layout = \"free-space\": {} has no free space of at least {} GiB \
                 (the installer never resizes a partition: shrink one first)",
                target.device,
                crate::installation::partition::MIN_FREE_MIB / 1024
            ));
        }

        Ok((target, layout, None))
    }

    fn accounts_plan(&self) -> AccountsPlan {
        let user = &self.accounts.user;
        AccountsPlan {
            root_password: self.accounts.root_password.clone(),
            root_hash: non_empty(&self.accounts.root_password_hash),
            username: user.name.clone(),
            user_password: user.password.clone(),
            user_hash: non_empty(&user.password_hash),
            home: if user.home.is_empty() { format!("/home/{}", user.name) } else { user.home.clone() },
            shell: if user.shell.is_empty() { "/bin/sh".to_string() } else { user.shell.clone() },
        }
    }

    fn network_plan(&self) -> Result<NetworkPlan, String> {
        let interface = self.resolve_interface()?;

        let mode = if self.network.mode == "static" {
            let (address, prefix) = parse_address(&self.network.address)?;
            let gateway = if self.network.gateway.is_empty() {
                None
            } else {
                Some(parse_ip("network.gateway", &self.network.gateway)?)
            };
            let mut dns = Vec::new();
            for server in &self.network.dns {
                dns.push(parse_ip("network.dns", server)?);
            }
            NetworkMode::Static { address, prefix, gateway, dns }
        } else {
            NetworkMode::Dhcp
        };

        Ok(NetworkPlan { interface, mode })
    }

    fn resolve_interface(&self) -> Result<String, String> {
        let all = detect_network_interfaces().map_err(|error| format!("cannot list the network cards: {error}"))?;
        let cards = filter_network_interfaces(&all);

        if self.network.interface != "auto" {
            return if cards.contains(&self.network.interface) {
                Ok(self.network.interface.clone())
            } else {
                Err(format!(
                    "network.interface '{}' is not a network card of this machine (found: {})",
                    self.network.interface,
                    cards.join(", ")
                ))
            };
        }

        match cards.as_slice() {
            [only] => Ok(only.clone()),
            [] => Err("no network card found".to_string()),
            several => Err(format!(
                "network.interface = \"auto\" needs exactly one card, this machine has {}: {}",
                several.len(),
                several.join(", ")
            )),
        }
    }

    /// The answers of an installation, to be written to the new system. Passwords are written
    /// as hashes. `confirm` stays empty: whoever reuses the file decides to allow the erasing.
    pub fn from_plan(plan: &InstallPlan, provision: Option<&ProvisionSection>) -> Answers {
        let hash_of = |hash: &Option<String>, clear: &str| match hash {
            Some(hash) => hash.clone(),
            None => hash_shadow_password(clear),
        };

        let (address, gateway, dns, mode) = match &plan.network.mode {
            NetworkMode::Dhcp => (String::new(), String::new(), Vec::new(), "dhcp"),
            NetworkMode::Static { address, prefix, gateway, dns } => (
                format!("{address}/{prefix}"),
                gateway.map(|g| g.to_string()).unwrap_or_default(),
                dns.iter().map(|d| d.to_string()).collect(),
                "static",
            ),
        };

        Answers {
            version: FORMAT_VERSION,
            install: InstallSection {
                confirm: String::new(),
                disk: plan.target.device.clone(),
                // What the installer did is described by the layout, whatever the way to choose it.
                layout: match plan.layout {
                    Layout::Raid => "raid",
                    Layout::FreeSpace => "free-space",
                    _ if matches!(plan.target.kind, DiskKind::Partition) => "partition",
                    _ => "entire-disk",
                }
                .to_string(),
                raid_level: plan.raid.as_ref().map(|raid| raid.level.number().to_string()).unwrap_or_default(),
                disks: plan.raid.as_ref().map(|raid| raid.disks.clone()).unwrap_or_default(),
                lvm: plan.root_stack.lvm,
                luks: plan.root_stack.is_encrypted(),
                // Never saved: the answers file of the installed system is readable.
                luks_passphrase: String::new(),
                secure_boot: plan.secure_boot,
                force: false,
                reboot: true,
                countdown: 10,
            },
            system: SystemSection {
                hostname: plan.hostname.clone(),
                keyboard: plan.keyboard.clone(),
                locale: plan.locale.clone(),
                timezone: plan.timezone.clone(),
            },
            network: NetworkSection {
                interface: plan.network.interface.clone(),
                mode: mode.to_string(),
                address,
                gateway,
                dns,
            },
            accounts: AccountsSection {
                root_password: String::new(),
                root_password_hash: hash_of(&plan.accounts.root_hash, &plan.accounts.root_password),
                user: UserSection {
                    name: plan.accounts.username.clone(),
                    password: String::new(),
                    password_hash: hash_of(&plan.accounts.user_hash, &plan.accounts.user_password),
                    home: plan.accounts.home.clone(),
                    shell: plan.accounts.shell.clone(),
                },
            },
            provision: provision.cloned().unwrap_or_default(),
        }
    }
}

/* ---------------------------------------------------------------- helpers */

fn non_empty(text: &str) -> Option<String> {
    if text.is_empty() { None } else { Some(text.to_string()) }
}

/// Either a clear password or a SHA-512 hash, never neither.
fn check_password(who: &str, clear: &str, hash: &str) -> Result<(), String> {
    if clear.is_empty() && hash.is_empty() {
        return Err(format!("accounts: no password for {who} (password or password_hash)"));
    }
    if !hash.is_empty() && !hash.starts_with("$6$") {
        return Err(format!(
            "accounts: the password_hash of {who} must be a SHA-512 crypt hash starting with $6$ \
             (openssl passwd -6, mkpasswd -m sha-512)"
        ));
    }
    Ok(())
}

fn parse_ip(field: &str, text: &str) -> Result<Ipv4Addr, String> {
    text.trim().parse().map_err(|_| format!("{field} '{text}' is not an IPv4 address"))
}

/// "192.168.1.10/24" -> (192.168.1.10, 24).
fn parse_address(text: &str) -> Result<(Ipv4Addr, u8), String> {
    let (address, prefix) = text
        .trim()
        .split_once('/')
        .ok_or_else(|| format!("network.address '{text}': write it as 192.168.1.10/24"))?;
    let address = parse_ip("network.address", address)?;
    let prefix: u8 = prefix
        .parse()
        .map_err(|_| format!("network.address '{text}': the prefix must be a number from 0 to 32"))?;
    if prefix > 32 {
        return Err(format!("network.address '{text}': the prefix must be from 0 to 32"));
    }
    Ok((address, prefix))
}

/// "sdb1" -> "sdb", "nvme0n1p2" -> "nvme0n1": the disk a partition belongs to.
pub fn parent_disk(partition: &str) -> String {
    if partition.starts_with("nvme") || partition.starts_with("mmcblk") {
        return match partition.rfind('p') {
            Some(index) if index > 0 => partition[..index].to_string(),
            _ => partition.to_string(),
        };
    }
    partition.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
version = 1

[install]
confirm = "erase"
disk = "/dev/vda"

[system]
hostname = "web-01"
keyboard = "fr"
locale = "fr_FR.UTF-8"
timezone = "Europe/Paris"

[network]
mode = "static"
address = "192.168.1.10/24"
gateway = "192.168.1.1"
dns = ["1.1.1.1", "9.9.9.9"]

[accounts]
root_password_hash = "$6$salt$hash"

[accounts.user]
name = "admin"
password_hash = "$6$salt$other"

[provision]
packages = ["openssh-server", "nginx"]
enable = ["ssh.service"]
commands = ["echo ready"]

[[provision.files]]
path = "/etc/motd"
content = "web-01\n"
"#;

    #[test]
    fn a_complete_file_is_read_and_valid() {
        let answers = Answers::parse(SAMPLE).unwrap();
        assert_eq!(answers.install.confirm, ERASE_CONFIRMATION);
        assert_eq!(answers.system.hostname, "web-01");
        assert_eq!(answers.provision.packages, vec!["openssh-server", "nginx"]);
        assert_eq!(answers.provision.files[0].mode, "0644");
        assert!(answers.install.reboot);
        assert_eq!(answers.install.countdown, 10);
        assert!(answers.validate().is_ok());
    }

    #[test]
    fn the_format_version_is_checked_and_defaults_to_the_current_one() {
        // No version written: the current format.
        let answers = Answers::parse(SAMPLE.replace("version = 1\n", "").as_str()).unwrap();
        assert_eq!(answers.version, FORMAT_VERSION);
        assert!(answers.validate().is_ok());

        // Another format is refused, with the way to fix it.
        let mut other = Answers::parse(SAMPLE).unwrap();
        other.version = 2;
        let message = other.validate().unwrap_err();
        assert!(message.contains("format 2") && message.contains("version = 1"));

        // The written file starts with the version, and reads back.
        let text = Answers::parse(SAMPLE).unwrap().to_toml().unwrap();
        assert!(text.starts_with("version = 1"));
        assert_eq!(Answers::parse(&text).unwrap().version, 1);
    }

    #[test]
    fn raid_answers_are_read_and_checked() {
        let text = SAMPLE.replace(
            "disk = \"/dev/vda\"",
            "layout = \"raid\"\nraid_level = \"5\"\ndisks = [\"/dev/sda\", \"sdb\", \"/dev/sdc\"]",
        );
        let answers = Answers::parse(&text).unwrap();
        assert!(answers.validate().is_ok());
        let raid = answers.raid_plan().unwrap();
        assert_eq!(raid.level, RaidLevel::Raid5);
        assert_eq!(raid.disks, vec!["/dev/sda", "/dev/sdb", "/dev/sdc"]);

        // Too few disks for the level.
        let mut few = answers.clone();
        few.install.disks.pop();
        assert!(few.validate().unwrap_err().contains("at least 3"));

        // An unknown level.
        let mut bad = answers.clone();
        bad.install.raid_level = "7".to_string();
        assert!(bad.validate().unwrap_err().contains("raid_level"));

        // The same file, written and read again.
        let again = Answers::parse(&answers.to_toml().unwrap()).unwrap();
        assert_eq!(again.install.raid_level, "5");
        assert_eq!(again.install.disks.len(), 3);
    }

    #[test]
    fn luks_and_lvm_are_checked() {
        let base = SAMPLE.replace("disk = \"/dev/vda\"", "disk = \"/dev/vda\"\nlvm = true\nluks = true\nluks_passphrase = \"correct horse\"");
        let answers = Answers::parse(&base).unwrap();
        assert!(answers.validate().is_ok());

        let mut nopass = answers.clone();
        nopass.install.luks_passphrase.clear();
        assert!(nopass.validate().unwrap_err().contains("luks_passphrase"));

        let mut wrong_layout = answers.clone();
        wrong_layout.install.layout = "partition".to_string();
        assert!(wrong_layout.validate().unwrap_err().contains("entire-disk"));

        let mut stray = answers.clone();
        stray.install.luks = false;
        assert!(stray.validate().unwrap_err().contains("not true"));
    }

    #[test]
    fn free_space_is_a_valid_layout() {
        let text = SAMPLE.replace("disk = \"/dev/vda\"", "disk = \"/dev/vda\"\nlayout = \"free-space\"");
        assert!(Answers::parse(&text).unwrap().validate().is_ok());
    }

    #[test]
    fn the_defaults_fill_what_is_missing() {
        let answers = Answers::parse("[accounts]\nroot_password = \"x\"\n[accounts.user]\nname = \"u\"\npassword = \"p\"\n").unwrap();
        assert_eq!(answers.install.disk, "auto");
        assert_eq!(answers.install.layout, "entire-disk");
        assert_eq!(answers.network.mode, "dhcp");
        assert_eq!(answers.system.hostname, "senbit");
        assert!(answers.validate().is_ok());
    }

    #[test]
    fn mistakes_are_named() {
        let mut answers = Answers::parse(SAMPLE).unwrap();
        answers.accounts.root_password_hash = "plain".to_string();
        assert!(answers.validate().unwrap_err().contains("$6$"));

        let mut answers = Answers::parse(SAMPLE).unwrap();
        answers.accounts.user.name = "root".to_string();
        assert!(answers.validate().unwrap_err().contains("accounts.user.name"));

        let mut answers = Answers::parse(SAMPLE).unwrap();
        answers.network.address = "192.168.1.10".to_string();
        assert!(answers.validate().unwrap_err().contains("192.168.1.10/24"));

        let mut answers = Answers::parse(SAMPLE).unwrap();
        answers.provision.files[0].path = "/etc/../root/x".to_string();
        assert!(answers.validate().is_err());

        assert!(Answers::parse("[install\nnope").is_err());
    }

    #[test]
    fn the_written_file_can_be_read_again() {
        let mut answers = Answers::parse(SAMPLE).unwrap();
        answers.provision.poweroff = true;
        let text = answers.to_toml().unwrap();
        let again = Answers::parse(&text).unwrap();
        assert_eq!(again.system.hostname, "web-01");
        assert_eq!(again.network.dns.len(), 2);
        assert_eq!(again.provision.files[0].path, "/etc/motd");
        assert!(again.provision.poweroff);
        assert_eq!(again.accounts.user.password_hash, "$6$salt$other");
    }

    #[test]
    fn addresses_and_disks_are_parsed() {
        assert_eq!(parse_address("10.0.0.2/8").unwrap(), (Ipv4Addr::new(10, 0, 0, 2), 8));
        assert!(parse_address("10.0.0.2/33").is_err());
        assert_eq!(parent_disk("sdb1"), "sdb");
        assert_eq!(parent_disk("vda"), "vda");
        assert_eq!(parent_disk("nvme0n1p2"), "nvme0n1");
        assert_eq!(parent_disk("mmcblk0p1"), "mmcblk0");
    }
}
