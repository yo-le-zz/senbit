//! The answers file, seen from the build machine (`devtool build ... --answers FILE`).
//!
//! The installer (src/installation/answers.rs) is the judge of the file. Here it is only read
//! to catch the usual mistakes before an ISO or an image is built, and to prepare the copy that
//! an image build gives to QEMU.
//!
//! The option reaches the build steps through environment variables, which `main` sets:
//!   SENBIT_ANSWERS      the file;
//!   SENBIT_IMAGE_SIZE   size of the disk image (`devtool build image`);
//!   SENBIT_IMAGE_UEFI   build the image with UEFI firmware.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use toml::{Table, Value};

use crate::ui;

pub const ENV_ANSWERS: &str = "SENBIT_ANSWERS";
pub const ENV_IMAGE_SIZE: &str = "SENBIT_IMAGE_SIZE";
pub const ENV_IMAGE_UEFI: &str = "SENBIT_IMAGE_UEFI";
/// `devtool run --answers FILE`: given to the VM through QEMU's fw_cfg (not baked into the ISO).
pub const ENV_RUN_ANSWERS: &str = "SENBIT_RUN_ANSWERS";

/// Where `--answers` puts the file in the root filesystem of the ISO.
const ROOTFS_PATH: &str = "etc/senbit/install.toml";

/// The answers file of this build, when `--answers` was given.
pub fn from_env() -> Option<PathBuf> {
    std::env::var_os(ENV_ANSWERS).map(PathBuf::from)
}

/// The answers file of `devtool run --answers`, checked once.
pub fn run_answers() -> Result<Option<PathBuf>> {
    let Some(path) = std::env::var_os(ENV_RUN_ANSWERS).map(PathBuf::from) else {
        return Ok(None);
    };
    check(&read_table(&path)?, &path)?;
    Ok(Some(path))
}

fn read_table(path: &Path) -> Result<Table> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the answers file {}", path.display()))?;
    text.parse::<Table>()
        .map_err(|error| anyhow::anyhow!("{} is not valid TOML: {error}", path.display()))
}

fn section<'a>(table: &'a Table, name: &str) -> Option<&'a Table> {
    table.get(name).and_then(Value::as_table)
}

fn text<'a>(table: &'a Table, section_name: &str, key: &str) -> &'a str {
    section(table, section_name)
        .and_then(|section| section.get(key))
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn list_len(table: &Table, key: &str) -> usize {
    section(table, "provision")
        .and_then(|section| section.get(key))
        .and_then(Value::as_array)
        .map(|list| list.len())
        .unwrap_or(0)
}

/// What an answers file asks the first boot to do (packages, services, commands).
fn has_first_boot_tasks(table: &Table) -> bool {
    list_len(table, "packages") + list_len(table, "enable") + list_len(table, "commands") > 0
}

/// The mistakes that are easy to make and expensive to find after a build.
fn check(table: &Table, path: &Path) -> Result<()> {
    if text(table, "install", "confirm") != "erase" {
        ui::warn(format!(
            "{}: [install] confirm = \"erase\" is missing. The installer will refuse to erase a disk \
             and will ask its questions instead.",
            path.display()
        ));
    }

    for (who, key) in [("accounts", "root_password"), ("accounts.user", "password")] {
        let clear = if who == "accounts" {
            text(table, "accounts", key)
        } else {
            section(table, "accounts")
                .and_then(|accounts| accounts.get("user"))
                .and_then(Value::as_table)
                .and_then(|user| user.get(key))
                .and_then(Value::as_str)
                .unwrap_or("")
        };
        if !clear.is_empty() {
            ui::info(format!(
                "{}: [{who}] {key} is in clear text. The installer hashes it when it installs (the installed \
                 system only holds the hash), but this file stays readable: keep it private, or use \
                 password_hash (openssl passwd -6).",
                path.display()
            ));
        }
    }
    Ok(())
}

/// `devtool build ... --answers FILE`: puts the file in the root filesystem, so that the ISO
/// installs with it. No file given: nothing is added (the root filesystem is rebuilt from
/// scratch each time, so a previous file never stays).
pub fn bake_into(rootfs: &Path) -> Result<()> {
    let Some(source) = from_env() else {
        return Ok(());
    };

    let table = read_table(&source)?;
    check(&table, &source)?;

    let target = rootfs.join(ROOTFS_PATH);
    std::fs::create_dir_all(target.parent().unwrap())?;
    std::fs::copy(&source, &target)
        .with_context(|| format!("cannot copy {} into the root filesystem", source.display()))?;
    // Hashes and, maybe, clear passwords: for root only.
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))?;

    ui::info(format!("Answers file added to the ISO: {}", source.display()));
    Ok(())
}

/// The copy of the answers file that QEMU gives to the installer when an image is built: nobody
/// is at the keyboard (no countdown), the machine powers off when it is done (so that QEMU ends),
/// and so does the first boot once its tasks are done (`power_off_after_first_boot`: `devtool test`
/// keeps the machine up, to press its power button). Returns whether there is a first boot to run.
pub fn prepare_for_image(source: &Path, destination: &Path, power_off_after_first_boot: bool) -> Result<bool> {
    let mut table = read_table(source)?;
    check(&table, source)?;

    if text(&table, "install", "confirm") != "erase" {
        bail!(
            "{}: an image is built without questions: add confirm = \"erase\" to [install]",
            source.display()
        );
    }

    let first_boot = has_first_boot_tasks(&table);

    let install = table
        .entry("install")
        .or_insert_with(|| Value::Table(Table::new()))
        .as_table_mut()
        .context("[install] must be a table")?;
    install.insert("reboot".to_string(), Value::Boolean(false));
    install.insert("countdown".to_string(), Value::Integer(0));
    install.insert("force".to_string(), Value::Boolean(true));

    if first_boot && power_off_after_first_boot {
        let provision = table
            .entry("provision")
            .or_insert_with(|| Value::Table(Table::new()))
            .as_table_mut()
            .context("[provision] must be a table")?;
        provision.insert("poweroff".to_string(), Value::Boolean(true));
    }

    let text = toml::to_string(&table).context("cannot write the answers file for the image")?;
    std::fs::write(destination, text)?;
    Ok(first_boot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> Table {
        text.parse().unwrap()
    }

    #[test]
    fn first_boot_tasks_are_detected() {
        assert!(has_first_boot_tasks(&table("[provision]\npackages = [\"nginx\"]\n")));
        assert!(has_first_boot_tasks(&table("[provision]\ncommands = [\"true\"]\n")));
        assert!(!has_first_boot_tasks(&table("[provision]\npoweroff = true\n")));
        assert!(!has_first_boot_tasks(&table("[system]\nhostname = \"x\"\n")));
    }

    #[test]
    fn the_test_copy_keeps_the_machine_up() {
        let dir = std::env::temp_dir().join(format!("senbit-answers-test-up-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("in.toml");
        let destination = dir.join("out.toml");
        std::fs::write(&source, "[install]\nconfirm = \"erase\"\n\n[provision]\ncommands = [\"true\"]\n").unwrap();

        assert!(prepare_for_image(&source, &destination, false).unwrap());

        let out = table(&std::fs::read_to_string(&destination).unwrap());
        assert_eq!(section(&out, "provision").unwrap().get("poweroff"), None);
        assert_eq!(section(&out, "install").unwrap().get("countdown").and_then(Value::as_integer), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_image_copy_never_waits_and_powers_off() {
        let dir = std::env::temp_dir().join(format!("senbit-answers-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("in.toml");
        let destination = dir.join("out.toml");
        std::fs::write(
            &source,
            "[install]\nconfirm = \"erase\"\ncountdown = 10\n\n[provision]\npackages = [\"nginx\"]\n",
        )
        .unwrap();

        assert!(prepare_for_image(&source, &destination, true).unwrap());

        let out = table(&std::fs::read_to_string(&destination).unwrap());
        let install = section(&out, "install").unwrap();
        assert_eq!(install.get("countdown").and_then(Value::as_integer), Some(0));
        assert_eq!(install.get("reboot").and_then(Value::as_bool), Some(false));
        assert_eq!(install.get("confirm").and_then(Value::as_str), Some("erase"));
        let provision = section(&out, "provision").unwrap();
        assert_eq!(provision.get("poweroff").and_then(Value::as_bool), Some(true));

        // Without "erase" an image is refused.
        std::fs::write(&source, "[install]\ndisk = \"auto\"\n").unwrap();
        assert!(prepare_for_image(&source, &destination, true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
