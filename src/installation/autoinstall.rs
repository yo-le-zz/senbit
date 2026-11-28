//! Unattended installation: finding the answers file, and saving what the new system needs.
//!
//! The file can come from four places, so that one ISO can serve one machine or a hundred:
//!
//!   1. the kernel command line: `senbit.answers=https://host/web-01.toml`, or
//!      `senbit.answers=/dev/sdb1:path/in/the/disk.toml`, or an absolute path of the ISO.
//!      `senbit.answers=off` disables everything below (interactive installer);
//!   2. QEMU `fw_cfg`: `-fw_cfg name=opt/senbit/install.toml,file=web-01.toml`;
//!   3. a disk or a USB stick that has `senbit-install.toml` at its root (any filesystem the
//!      kernel can read; it is only mounted read-only);
//!   4. the ISO itself: `devtool build iso --answers web-01.toml` puts it in
//!      /etc/senbit/install.toml.
//!
//! The first one found wins, in that order. Nothing is erased unless the file says
//! `confirm = "erase"` (see `answers::ERASE_CONFIRMATION`).

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::filesystem::disk::{detect_disks, detect_partitions};
use crate::filesystem::fs::unmount;
use crate::installation::answers::{Answers, ProvisionSection, parent_disk};
use crate::installation::plan::InstallPlan;

/// The file looked for at the root of a disk or a USB stick.
pub const FILE_NAME: &str = "senbit-install.toml";

/// Where `devtool build iso --answers` puts the file in the ISO, and where the installer writes
/// the answers of the new system (the same path, so that it is easy to find again).
pub const INSTALLED_PATH: &str = "etc/senbit/install.toml";

const FW_CFG_PATH: &str = "/sys/firmware/qemu_fw_cfg/by_name/opt/senbit/install.toml/raw";
const SCRATCH_MOUNT: &str = "/tmp/senbit-answers";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// An answers file that was found.
pub struct Found {
    pub answers: Answers,
    /// Where it came from, for the messages.
    pub source: String,
    /// Disks that `install.disk = "auto"` must not pick: the one the file was read from.
    pub exclude: Vec<String>,
}

struct Raw {
    text: String,
    source: String,
    exclude: Vec<String>,
}

/// `None`: no answers file was given. `Some(Err(..))`: one was given but cannot be used (the
/// installer then says why and asks the questions).
pub fn find() -> Option<Result<Found, String>> {
    let cmdline = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let requested = cmdline
        .split_whitespace()
        .find_map(|word| word.strip_prefix("senbit.answers="))
        .map(str::to_string);

    let raw = match requested {
        Some(value) if matches!(value.as_str(), "off" | "0" | "no" | "none") => return None,
        Some(value) => match from_command_line(&value) {
            Ok(raw) => raw,
            Err(error) => return Some(Err(format!("senbit.answers={value}: {error}"))),
        },
        None => from_fw_cfg().or_else(from_devices).or_else(from_iso)?,
    };

    Some(
        Answers::parse(&raw.text)
            .map(|answers| Found { answers, source: raw.source.clone(), exclude: raw.exclude })
            .map_err(|error| format!("{}: {error}", raw.source)),
    )
}

/* ---------------------------------------------------------------- the four sources */

fn from_command_line(value: &str) -> Result<Raw, String> {
    if value.starts_with("http://") || value.starts_with("https://") {
        // The live system has no network yet: DHCP on the cards that its own configuration
        // describes. A failure here shows up as a failed download below.
        let _ = crate::system::init::network::init_network("/");
        return Ok(Raw { text: download(value)?, source: value.to_string(), exclude: Vec::new() });
    }

    if let Some(rest) = value.strip_prefix("/dev/") {
        let (name, path) = rest.split_once(':').unwrap_or((rest, FILE_NAME));
        let text = read_from_device(&format!("/dev/{name}"), path)?;
        return Ok(Raw {
            text,
            source: format!("/dev/{name}:{path}"),
            exclude: vec![name.to_string(), parent_disk(name)],
        });
    }

    if value.starts_with('/') {
        let text = std::fs::read_to_string(value).map_err(|error| format!("cannot read {value}: {error}"))?;
        return Ok(Raw { text, source: value.to_string(), exclude: Vec::new() });
    }

    Err("use an http(s) URL, /dev/NAME:path, an absolute path, or off".to_string())
}

fn from_fw_cfg() -> Option<Raw> {
    let text = std::fs::read_to_string(FW_CFG_PATH).ok()?;
    Some(Raw { text, source: "QEMU fw_cfg".to_string(), exclude: Vec::new() })
}

fn from_devices() -> Option<Raw> {
    let mut names = detect_partitions();
    names.extend(detect_disks());

    for name in names {
        if name.starts_with("loop") || name.starts_with("ram") {
            continue;
        }
        let device = format!("/dev/{name}");
        if let Ok(text) = read_from_device(&device, FILE_NAME) {
            return Some(Raw {
                text,
                source: format!("{device} ({FILE_NAME})"),
                exclude: vec![name.clone(), parent_disk(&name)],
            });
        }
    }
    None
}

fn from_iso() -> Option<Raw> {
    let path = format!("/{INSTALLED_PATH}");
    let text = std::fs::read_to_string(&path).ok()?;
    Some(Raw { text, source: "the ISO".to_string(), exclude: Vec::new() })
}

/* ---------------------------------------------------------------- reading */

fn download(url: &str) -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|error| format!("cannot start the download: {error}"))?;

    let response = client.get(url).send().map_err(|error| format!("download failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("download failed: HTTP {}", response.status()));
    }
    response.text().map_err(|error| format!("download failed: {error}"))
}

/// Reads one file of a device, which is mounted read-only for the time of the reading.
fn read_from_device(device: &str, path: &str) -> Result<String, String> {
    std::fs::create_dir_all(SCRATCH_MOUNT).map_err(|error| error.to_string())?;

    let mounted = Command::new("mount")
        .args(["-o", "ro", device, SCRATCH_MOUNT])
        .output()
        .map_err(|error| format!("cannot run mount: {error}"))?;
    if !mounted.status.success() {
        return Err(format!("cannot mount {device}"));
    }

    let text = std::fs::read_to_string(Path::new(SCRATCH_MOUNT).join(path.trim_start_matches('/')));
    let _ = unmount(SCRATCH_MOUNT);

    text.map_err(|error| format!("{device}: {error}"))
}

/* ---------------------------------------------------------------- the new system */

/// Written to the new system while it is mounted, before the installation ends:
///
///   * /etc/senbit/install.toml: the answers of this installation (passwords as hashes, mode
///     0600). Interactive installations get one too: it is the way to install the same
///     machine again, or others like it;
///   * the files of `[provision]`, written now so that the packages installed at the first boot
///     find them (a package never replaces a file that is already there: --force-confold);
///   * /etc/senbit/provision.d/{packages,enable,commands,poweroff}: what the first boot does
///     (senbit-provision.service runs /usr/lib/senbit/provision when this folder is not empty).
pub fn save_to_target(
    mount_point: &Path,
    plan: &InstallPlan,
    provision: Option<&ProvisionSection>,
) -> Result<(), String> {
    let exported = Answers::from_plan(plan, provision);
    let header = "# Answers of this installation (written by the Senbit installer).\n\
                  # To install another machine like it: copy this file, change what differs\n\
                  # (hostname, disk, address), add  confirm = \"erase\"  to [install], then give it to\n\
                  # the ISO (docs/INSTALLER.md). Passwords are hashes.\n\n";
    let text = format!("{header}{}", exported.to_toml()?);

    let answers_path = mount_point.join(INSTALLED_PATH);
    write_file(&answers_path, text.as_bytes(), 0o600)?;

    let Some(provision) = provision else {
        return Ok(());
    };

    for file in &provision.files {
        let mode = u32::from_str_radix(&file.mode, 8).map_err(|_| format!("bad mode '{}'", file.mode))?;
        let target = mount_point.join(file.path.trim_start_matches('/'));
        write_file(&target, file.content.as_bytes(), mode)?;
    }

    let dir = mount_point.join("etc/senbit/provision.d");
    for (name, lines) in [
        ("packages", &provision.packages),
        ("enable", &provision.enable),
        ("commands", &provision.commands),
    ] {
        if !lines.is_empty() {
            write_file(&dir.join(name), format!("{}\n", lines.join("\n")).as_bytes(), 0o600)?;
        }
    }
    if provision.poweroff {
        write_file(&dir.join("poweroff"), b"", 0o600)?;
    }

    Ok(())
}

fn write_file(path: &Path, content: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    std::fs::write(path, content).map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|error| format!("cannot set the mode of {}: {error}", path.display()))
}
