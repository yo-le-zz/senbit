//! Secure Boot signing (docs/SECUREBOOT.md). Opt-in: nothing happens until `keys/` exists.
//!
//!   devtool secureboot-keys   makes keys/senbit-mok.{key,crt,der} (openssl). keys/ is in .gitignore;
//!                             in CI the key comes from secrets.
//!   kernel step               `sign_kernel`: the kernel image is signed in place (a signed kernel
//!                             also boots without Secure Boot).
//!   rootfs step               `stage`: shim and MokManager (from the shim-signed package of the
//!                             rootfs), a signed standalone GRUB, and the public key, are put in
//!                             /usr/lib/senbit/secureboot/ for the installer.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::host;
use crate::paths::Paths;
use crate::proc;
use crate::ui;

const KEY_DAYS: &str = "3650";

fn keys_dir(p: &Paths) -> PathBuf {
    p.r("keys")
}

struct Keys {
    key: PathBuf,
    cert: PathBuf,
    der: PathBuf,
}

fn keys(p: &Paths) -> Option<Keys> {
    let dir = keys_dir(p);
    let found = Keys { key: dir.join("senbit-mok.key"), cert: dir.join("senbit-mok.crt"), der: dir.join("senbit-mok.der") };
    (found.key.is_file() && found.cert.is_file() && found.der.is_file()).then_some(found)
}

/// Returns the available GRUB standalone generator.
/// Supports Debian/Ubuntu and Fedora naming conventions.
fn grub_mkstandalone() -> Option<&'static str> {
    if host::has_tool("grub-mkstandalone") {
        Some("grub-mkstandalone")
    } else if host::has_tool("grub2-mkstandalone") {
        Some("grub2-mkstandalone")
    } else {
        None
    }
}

/// `devtool secureboot-keys`.
pub fn generate_keys(p: &Paths) -> Result<()> {
    let dir = keys_dir(p);
    if keys(p).is_some() {
        ui::skip(format!("The keys already exist: {}", dir.display()));
        return Ok(());
    }
    if !host::has_tool("openssl") {
        bail!("openssl is needed to make the Secure Boot key");
    }
    fs::create_dir_all(&dir)?;

    let key = dir.join("senbit-mok.key");
    let cert = dir.join("senbit-mok.crt");
    let der = dir.join("senbit-mok.der");

    proc::run(
        host::command("openssl")
            .args(["req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", KEY_DAYS])
            .args(["-subj", "/CN=Senbit Secure Boot key/"])
            .args(["-addext", "extendedKeyUsage=codeSigning"])
            .arg("-keyout").arg(&key)
            .arg("-out").arg(&cert),
    )?;
    proc::run(host::command("openssl").args(["x509", "-in"]).arg(&cert).args(["-outform", "DER", "-out"]).arg(&der))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;
    }

    ui::ok(format!("Keys written to {} (never commit them: keep a backup, a lost key means a new enrollment)", dir.display()));
    Ok(())
}

/// True when the file already carries a signature (sbverify lists a signature table).
fn is_signed(image: &Path) -> bool {
    let out = host::command("sbverify").arg("--list").arg(image).output();
    match out {
        Ok(output) => !String::from_utf8_lossy(&output.stdout).contains("No signature table present"),
        Err(_) => false,
    }
}

fn sign(k: &Keys, input: &Path, output: &Path) -> Result<()> {
    proc::run(
        host::command("sbsign")
            .arg("--key").arg(&k.key)
            .arg("--cert").arg(&k.cert)
            .arg("--output").arg(output)
            .arg(input),
    )
}

/// Signs the kernel image in place, when there is a key. Without one: nothing.
pub fn sign_kernel(p: &Paths) -> Result<()> {
    let Some(k) = keys(p) else {
        return Ok(());
    };
    if !host::has_tool("sbsign") {
        bail!("keys/ exists but `sbsign` is missing (package sbsigntool): install it or remove keys/");
    }
    let image = p.kernel_image();
    if !image.is_file() {
        bail!("kernel image not found: {}", image.display());
    }
    if is_signed(&image) {
        ui::skip("The kernel image is already signed.");
        return Ok(());
    }
    let signed = image.with_extension("signed");
    sign(&k, &image, &signed)?;
    fs::rename(&signed, &image).context("cannot replace the kernel image by the signed one")?;
    ui::ok("Kernel image signed.");
    Ok(())
}

/// GRUB config embedded in the standalone image: finds the real grub.cfg whether /boot is a
/// separate filesystem (RAID, partition: /grub/grub.cfg) or not (/boot/grub/grub.cfg).
const EMBEDDED_CFG: &str = r#"set timeout=0
if search --no-floppy --file --set=root /boot/grub/grub.cfg; then
    set prefix=($root)/boot/grub
elif search --no-floppy --file --set=root /grub/grub.cfg; then
    set prefix=($root)/grub
fi
configfile $prefix/grub.cfg
"#;

const GRUB_MODULES: &str = "part_gpt part_msdos fat ext2 xfs btrfs mdraid1x mdraid09 lvm chain search search_fs_file search_fs_uuid normal configfile linux echo all_video gzio";

/// Puts the signed boot chain in the rootfs under construction.
pub fn stage(p: &Paths, rootfs: &Path) -> Result<()> {
    let Some(k) = keys(p) else {
        ui::skip("Secure Boot: no keys/ directory, the installer will not support Secure Boot (devtool secureboot-keys).");
        return Ok(());
    };

    let target = rootfs.join("usr/lib/senbit/secureboot");
    fs::create_dir_all(&target)?;

    // Debian's shim, signed by Microsoft, from the shim-signed package installed in the rootfs.
    let (shim, mok, grub) = match crate::arch::current() {
        crate::arch::Arch::X86_64 => ("shimx64.efi", "mmx64.efi", "grubx64.efi"),
        crate::arch::Arch::Aarch64 => ("shimaa64.efi", "mmaa64.efi", "grubaa64.efi"),
    };
    for (from, to) in [(format!("{shim}.signed"), shim), (format!("{mok}.signed"), mok)] {
        let source = rootfs.join("usr/lib/shim").join(&from);
        if !source.is_file() {
            bail!("{} is missing: is shim-signed in [apt] bootstrap (config.toml)?", source.display());
        }
        fs::copy(&source, target.join(to))?;
    }

    let grub_tool = grub_mkstandalone();
    
    if grub_tool.is_none() || !host::has_tool("sbsign") {
        bail!(
            "Secure Boot staging needs a GRUB standalone generator \
             (grub-mkstandalone or grub2-mkstandalone) and sbsign \
             on the build machine"
        );
    }

    let work = p.r("build/secureboot");
    fs::create_dir_all(&work)?;
    let cfg = work.join("embedded.cfg");
    fs::write(&cfg, EMBEDDED_CFG)?;
    let unsigned = work.join("grub-standalone.efi");
    proc::run(
        host::command(grub_tool.unwrap())
            .args(["-O", crate::arch::current().grub_target(), "--modules", GRUB_MODULES])
            .arg("-o").arg(&unsigned)
            .arg(format!("boot/grub/grub.cfg={}", cfg.display())),
    )?;
    sign(&k, &unsigned, &target.join(grub))?;

    fs::copy(&k.der, target.join("senbit-mok.der"))?;
    ui::ok("Secure Boot chain staged in the rootfs (shim, MokManager, signed GRUB, public key).");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_config_looks_for_both_layouts() {
        assert!(EMBEDDED_CFG.contains("/boot/grub/grub.cfg"));
        assert!(EMBEDDED_CFG.contains("/grub/grub.cfg"));
        assert!(EMBEDDED_CFG.contains("configfile"));
    }

    #[test]
    fn grub_has_the_raid_and_filesystem_modules() {
        for module in ["mdraid1x", "part_gpt", "ext2", "chain", "configfile"] {
            assert!(GRUB_MODULES.split(' ').any(|m| m == module), "{module}");
        }
    }
}
