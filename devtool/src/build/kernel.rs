//! Noyau Linux — équivalent de update_linux()/build_kernel() dans build.sh.
//!
//! Depuis la dernière version de build.sh, update_linux() ne récupère plus la
//! dernière version toute seule : elle se contente de la version déjà clonée.
//! Seul `devtool get linux` (getlinux.sh) gère l'épinglage de version.

use std::process::Command;

use anyhow::{bail, Result};

use crate::cache::{git_fingerprint, Cache};
use crate::paths::Paths;
use crate::proc::run_quiet;
use crate::{gitutil, ui};

/// Options forcées par-dessus `x86_64_defconfig`.
///
/// Le defconfig amont n'active plus aucun pilote d'affichage généraliste
/// (ni CONFIG_FB, ni FRAMEBUFFER_CONSOLE, ni SIMPLEDRM). En BIOS le texte VGA
/// sauve la mise, mais en UEFI il n'y a PAS de mode texte VGA : sans
/// framebuffer le noyau tourne "à l'aveugle" (écran noir, aucun println!).
const REQUIRED_CONFIG: &[&str] = &[
    // console virtuelle + console sur framebuffer
    "VT",
    "VT_CONSOLE",
    "FB",
    "FRAMEBUFFER_CONSOLE",
    "FONTS",
    "FONT_8x16",
    // requis par systemd (PID 1) - déjà dans le defconfig actuel, épinglés
    // ici pour qu'un changement amont ne les retire pas en silence
    // `devtool run --debug` passes its flag to the guest through QEMU fw_cfg
    "FW_CFG_SYSFS",
    "DEVTMPFS",
    "CGROUPS",
    "CGROUP_PIDS",
    "INOTIFY_USER",
    "SIGNALFD",
    "TIMERFD",
    "EPOLL",
    "FHANDLE",
    "TMPFS",
    "TMPFS_XATTR",
    "TMPFS_POSIX_ACL",
    "AUTOFS_FS",
    "NAMESPACES",
    // utilisés par l'installeur
    "ISO9660_FS",
    "VFAT_FS",
    "NLS_CODEPAGE_437",
    "NLS_ISO8859_1",
    // Docker: without overlayfs dockerd falls back to devicemapper, which fails
    // ("devicemapper: Error running deviceCreate (CreatePool) dm_task_run failed").
    "OVERLAY_FS",
    // Docker: iptables (nft backend of Debian) must be able to create the `nat` table.
    // NF_TABLES_IPV4 / NF_TABLES_IPV6 are bool options WITHOUT default: without them
    // dockerd stops with "iptables ... TABLE_ADD failed (Operation not supported):
    // table nat" (kernel 6.18: net/ipv4/netfilter/Kconfig).
    "NF_TABLES",
    "NF_TABLES_IPV4",
    "NF_TABLES_IPV6",
    "NFT_NAT",
    "NFT_COMPAT",
    "NF_NAT",
    "VETH",
    "BRIDGE",
];

/// Affichage laissé par le firmware UEFI (GOP). Obligatoire sur x86_64 (sinon écran noir) ; sur arm64
/// c'est « recommandé » : le defconfig arm64 a DRM en module (`DRM=m`, donc SIMPLEDRM ne peut pas
/// être `=y` sans `DRM=y`), les cartes/VM de test (QEMU `virt`, Raspberry Pi) ont une console série, et
/// une option absente de ce noyau ne doit pas empêcher de construire.
const DISPLAY_FIRMWARE: &[&str] = &["FB_EFI", "SYSFB_SIMPLEFB", "DRM_SIMPLEDRM", "DRM_FBDEV_EMULATION"];

/// GPU émulés courants (QEMU std VGA, VirtualBox): x86 uniquement (VBOXVIDEO dépend de X86).
const DISPLAY_X86_VM: &[&str] = &["DRM_BOCHS", "DRM_VBOXVIDEO"];

/// arm64: DRM doit être `=y` (le defconfig l'a en module) pour que SIMPLEDRM le soit.
const DISPLAY_ARM64: &[&str] = &["DRM", "DRM_VIRTIO_GPU"];

fn is_arm64() -> bool {
    crate::arch::current() == crate::arch::Arch::Aarch64
}

/// Les options sans lesquelles le système ne démarre pas, pour l'architecture visée.
fn required_config() -> Vec<&'static str> {
    required_for(is_arm64())
}

fn required_for(arm64: bool) -> Vec<&'static str> {
    let mut options = REQUIRED_CONFIG.to_vec();
    if !arm64 {
        options.extend_from_slice(DISPLAY_FIRMWARE);
        options.extend_from_slice(DISPLAY_X86_VM);
    }
    options
}

/// Les options utiles : activées si possible, signalées sinon.
fn recommended_config() -> Vec<&'static str> {
    recommended_for(is_arm64())
}

fn recommended_for(arm64: bool) -> Vec<&'static str> {
    let mut options = RECOMMENDED_CONFIG.to_vec();
    if arm64 {
        options.extend_from_slice(DISPLAY_ARM64);
        options.extend_from_slice(DISPLAY_FIRMWARE);
    }
    options
}

/// Options utiles mais dont l'absence ne doit pas bloquer la compilation
/// (le nom change parfois d'une version du noyau à l'autre) : activées si
/// possible, signalées sinon.
///
/// Elles complètent le README de systemd (« Requirements ») : cgroups v2
/// complets, pseudo-terminaux (SSH, `script`), espaces de noms, seccomp,
/// API crypto utilisée par systemd, BPF pour les cgroups.
const RECOMMENDED_CONFIG: &[&str] = &[
    "PROC_FS",
    "SYSFS",
    "UNIX",
    "NET",
    "DEVPTS_FS",
    "UNIX98_PTYS",
    "CGROUP_SCHED",
    "CGROUP_CPUACCT",
    "CGROUP_DEVICE",
    "CGROUP_FREEZER",
    "CGROUP_BPF",
    "BPF_SYSCALL",
    "MEMCG",
    "BLK_CGROUP",
    "CPUSETS",
    "PID_NS",
    "UTS_NS",
    "IPC_NS",
    "USER_NS",
    "NET_NS",
    "SECCOMP",
    "SECCOMP_FILTER",
    "BINFMT_MISC",
    "CRYPTO_USER_API_HASH",
    "CRYPTO_HMAC",
    "CRYPTO_SHA256",
    "DMIID",
    "EXT4_FS",
    "EXT4_FS_POSIX_ACL",
    "EXT4_FS_SECURITY",
    "PSI",
    "MAGIC_SYSRQ",
    // Containers (Docker, Podman, LXC): see Docker's check-config.sh. Built in
    // (=y): the rootfs ships no kernel modules. A name that does not exist in
    // this kernel version is only reported, it does not stop the build.
    // /proc/config.gz: `zcat /proc/config.gz | grep OVERLAY` tells what the running kernel has.
    "IKCONFIG",
    "IKCONFIG_PROC",
    "POSIX_MQUEUE",
    "KEYS",
    "CGROUP_PERF",
    "CGROUP_HUGETLB",
    "CFS_BANDWIDTH",
    "FAIR_GROUP_SCHED",
    "BLK_DEV_THROTTLING",
    "BRIDGE_NETFILTER",
    "BRIDGE_VLAN_FILTERING",
    "MACVLAN",
    "IPVLAN",
    "VXLAN",
    "TUN",
    // NOT enabled on purpose: CONFIG_DUMMY=y creates a "dummy0" interface at every
    // boot, which looked like a network card to the installer and to the init.
    "INET",
    "IPV6",
    "NETFILTER",
    "NETFILTER_ADVANCED",
    "NETFILTER_XTABLES",
    "NF_CONNTRACK",
    "NF_TABLES_INET",
    "NF_TABLES_ARP",
    "NF_TABLES_NETDEV",
    "NFT_MASQ",
    "NFT_CT",
    "NFT_CHAIN_NAT",
    "NETFILTER_XT_NAT",
    "NETFILTER_XT_MARK",
    "NETFILTER_XT_MATCH_ADDRTYPE",
    "NETFILTER_XT_MATCH_CONNTRACK",
    "NETFILTER_XT_MATCH_COMMENT",
    "NETFILTER_XT_MATCH_MULTIPORT",
    "NFT_COUNTER",
    "NFT_REJECT",
    "NFT_REDIR",
    "NETFILTER_XT_MATCH_MARK",
    "NETFILTER_XT_TARGET_MASQUERADE",
    "NETFILTER_XT_TARGET_REDIRECT",
    "NETFILTER_XT_TARGET_CHECKSUM",
    // Legacy iptables (iptables-legacy), a fallback if iptables-nft is not wanted: since
    // Linux 6.18 IP_NF_FILTER / IP_NF_NAT depend on the *_LEGACY options.
    "NETFILTER_XTABLES_LEGACY",
    "IP_NF_IPTABLES_LEGACY",
    "IP6_NF_IPTABLES_LEGACY",
    "IP_NF_IPTABLES",
    "IP_NF_FILTER",
    "IP_NF_MANGLE",
    "IP_NF_NAT",
    "IP_NF_TARGET_MASQUERADE",
    "IP6_NF_IPTABLES",
    "IP6_NF_FILTER",
    "IP6_NF_MANGLE",
    "IP6_NF_NAT",
    "IP6_NF_TARGET_MASQUERADE",
    "INET_DIAG",
    "NET_CLS_CGROUP",
    "CGROUP_NET_PRIO",
    // ---- Real hardware (docs/HARDWARE.md) ----------------------------------------------------
    // Built in (=y), like the rest: the rootfs ships no kernel modules. A name that does not
    // exist in this kernel version, or a driver that needs a missing dependency, is only reported.
    //
    // Boot and platform: UEFI, power button, clock, firmware tables, hot-plug.
    "INPUT",
    "INPUT_EVDEV",
    "ACPI_BUTTON",
    "EFI",
    "EFI_STUB",
    "EFIVAR_FS",
    "ACPI",
    "ACPI_BUTTON",
    "ACPI_THERMAL",
    "PCI_MSI",
    "HOTPLUG_PCI",
    "HOTPLUG_PCI_PCIE",
    "X86_X2APIC",
    "RTC_CLASS",
    "RTC_DRV_CMOS",
    "HW_RANDOM",
    "HW_RANDOM_INTEL",
    "HW_RANDOM_AMD",
    "HWMON",
    "SENSORS_CORETEMP",
    "SENSORS_K10TEMP",
    "WATCHDOG",
    "IPMI_HANDLER",
    "IPMI_DEVICE_INTERFACE",
    "IPMI_SI",
    "INTEL_IOMMU",
    "AMD_IOMMU",
    // Disks: SATA/AHCI, NVMe, SD/eMMC, virtio (virtual machines).
    "SCSI",
    "BLK_DEV_SD",
    "ATA",
    "SATA_AHCI",
    "ATA_PIIX",
    "BLK_DEV_NVME",
    "MMC",
    "MMC_BLOCK",
    "MMC_SDHCI",
    "MMC_SDHCI_PCI",
    "VIRTIO_PCI",
    "VIRTIO_BLK",
    "VIRTIO_NET",
    "SCSI_VIRTIO",
    // Other filesystems of the disks that the repair mode may have to read.
    "XFS_FS",
    "BTRFS_FS",
    "EXFAT_FS",
    // USB: every host controller, disks (also UAS), keyboards and mice, USB network adapters.
    "USB_SUPPORT",
    "USB",
    "USB_XHCI_HCD",
    "USB_XHCI_PCI",
    "USB_EHCI_HCD",
    "USB_EHCI_PCI",
    "USB_OHCI_HCD",
    "USB_OHCI_HCD_PCI",
    "USB_UHCI_HCD",
    "USB_STORAGE",
    "USB_UAS",
    "HID",
    "HID_GENERIC",
    "USB_HID",
    "INPUT_KEYBOARD",
    "KEYBOARD_ATKBD",
    "SERIO_I8042",
    "USB_USBNET",
    "USB_NET_CDCETHER",
    "USB_NET_AX8817X",
    "USB_NET_AX88179_178A",
    "USB_RTL8152",
    // Wired network cards of servers and ordinary PCs. No Wi-Fi: Senbit is a server system, and
    // Wi-Fi chips need firmware at probe time (see docs/HARDWARE.md).
    "ETHERNET",
    "PHYLIB",
    "REALTEK_PHY",
    "NET_VENDOR_INTEL",
    "E1000",
    "E1000E",
    "IGB",
    "IGC",
    "IXGBE",
    "I40E",
    "ICE",
    "NET_VENDOR_REALTEK",
    "R8169",
    "8139TOO",
    "NET_VENDOR_BROADCOM",
    "TIGON3",
    "BNX2",
    "BNX2X",
    "NET_VENDOR_MELLANOX",
    "MLX4_EN",
    "MLX5_CORE",
    "MLX5_CORE_EN",
    "NET_VENDOR_NVIDIA",
    "FORCEDETH",
    "NET_VENDOR_MARVELL",
    "SKY2",
    "VMXNET3",
    // ---- Server storage (docs/SERVER.md) -----------------------------------------------------
    // Software RAID, every level: 0, 1, 10, 4/5/6 (and linear where the kernel still has it).
    "MD",
    "BLK_DEV_MD",
    "MD_RAID0",
    "MD_RAID1",
    "MD_RAID10",
    "MD_RAID456",
    "MD_LINEAR",
    // Device mapper: LVM (linear, thin, snapshots, mirrors, RAID), disk encryption, multipath.
    "BLK_DEV_DM",
    "DM_UEVENT",
    "DM_CRYPT",
    "DM_SNAPSHOT",
    "DM_THIN_PROVISIONING",
    "DM_MIRROR",
    "DM_RAID",
    "DM_MULTIPATH",
    "DM_INTEGRITY",
    // What dm-crypt needs: AES (with the CPU instructions), XTS, the hashes of the key derivation.
    "CRYPTO_AES",
    "CRYPTO_AES_NI_INTEL",
    "CRYPTO_XTS",
    "CRYPTO_SHA256",
    "CRYPTO_SHA512",
    "CRYPTO_USER_API_HASH",
    "CRYPTO_USER_API_SKCIPHER",
    // Hardware RAID controllers and SAS/SATA host adapters: they show their disks or their logical
    // volumes as ordinary disks.
    "SCSI_LOWLEVEL",
    "SCSI_SAS_ATTRS",
    "SCSI_SAS_LIBSAS",
    "SCSI_MPT3SAS",
    "MEGARAID_SAS",
    "MEGARAID_NEWGEN",
    "SCSI_HPSA",
    "SCSI_SMARTPQI",
    "SCSI_AACRAID",
    "SCSI_ARCMSR",
    "SCSI_3W_9XXX",
    "SCSI_3W_SAS",
    "SCSI_PM8001",
    "SCSI_QLA_FC",
    "SCSI_LPFC",
    "SCSI_FC_ATTRS",
    "BLK_DEV_SR",
    "CHR_DEV_SG",
    "CHR_DEV_ST",
    // Network storage: iSCSI initiator, NVMe over TCP, NFS and SMB clients, the NFS server.
    "SCSI_ISCSI_ATTRS",
    "ISCSI_TCP",
    "NVME_CORE",
    "NVME_MULTIPATH",
    "NVME_TCP",
    "VMD",
    "BLK_DEV_NBD",
    "NFS_FS",
    "NFS_V3",
    "NFS_V4",
    "NFSD",
    "NFSD_V4",
    "CIFS",
    // Server networking: bonding, bridges, VLANs, virtual interfaces, tunnels, better congestion
    // control and queuing.
    "BONDING",
    "BRIDGE",
    "VLAN_8021Q",
    "MACVLAN",
    "IPVLAN",
    "VXLAN",
    "TUN",
    "WIREGUARD",
    "TCP_CONG_BBR",
    "NET_SCH_FQ",
    "NET_SCH_FQ_CODEL",
    // Reliability reports of servers: machine checks and the ACPI error tables.
    "X86_MCE",
    "X86_MCE_INTEL",
    "X86_MCE_AMD",
    "ACPI_APEI",
    "ACPI_APEI_GHES",
    "EDAC",
];

/// Options forcées à « non ». `dummy0` : avec CONFIG_DUMMY=y le noyau crée une
/// interface réseau factice à chaque démarrage, que l'installateur et l'init
/// prenaient pour une carte réseau. (Il faut aussi la désactiver explicitement :
/// un .config créé par un build précédent la contient déjà.)
const DISABLED_CONFIG: &[&str] = &["DUMMY"];

/// Raspberry Pi 5 and QEMU `virt` (arm64): enabled when they exist in the pinned kernel, never
/// required (a name that this version does not have is dropped by olddefconfig). The boot logs of
/// `devtool build pi-image` say what is missing.
const ARM64_CONFIG: &[&str] = &[
    "ARCH_BCM", "ARCH_BCM2835", "ARCH_BRCMSTB", "PINCTRL_BCM2712", "PINCTRL_RP1", "MFD_RP1", "BCM2835_MBOX",
    "RASPBERRYPI_FIRMWARE", "RASPBERRYPI_POWER", "MMC_SDHCI_IPROC", "MMC_BCM2835", "I2C_BRCMSTB",
    "BCM2835_WDT", "SERIAL_AMBA_PL011", "SERIAL_AMBA_PL011_CONSOLE", "PCIE_BRCMSTB", "USB_XHCI_PLATFORM",
    "MACB", "GPIO_RP1", "DRM_VC4", "RESET_RASPBERRYPI", "ARM_SCMI_PROTOCOL", "VIRTIO_PCI", "VIRTIO_BLK",
    "VIRTIO_NET", "PCI_HOST_GENERIC",
];

fn apply_required_config(p: &Paths) -> Result<()> {
    let build_dir = p.kernel_build_dir();
    let config = build_dir.join(".config");
    let script = p.kernel_dir().join("scripts/config");

    let mut cmd = Command::new(&script);
    cmd.arg("--file").arg(&config);
    let required = required_config();
    let recommended = recommended_config();
    for opt in required.iter().chain(recommended.iter()) {
        cmd.arg("-e").arg(opt);
    }
    for opt in DISABLED_CONFIG {
        cmd.arg("-d").arg(opt);
    }
    if is_arm64() {
        for opt in ARM64_CONFIG {
            cmd.arg("-e").arg(opt);
        }
    }
    run_quiet(&mut cmd)?;

    let o = format!("O={}", build_dir.display());
    run_quiet(
        crate::arch::kernel_make()
            .arg("-C")
            .arg(p.kernel_dir())
            .arg(&o)
            .arg("olddefconfig"),
    )?;

    // olddefconfig supprime silencieusement une option dont une dépendance
    // manque : on vérifie qu'elles sont toutes réellement à "=y".
    let text = std::fs::read_to_string(&config)?;
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|opt| !text.lines().any(|l| l == format!("CONFIG_{opt}=y")))
        .collect();

    let skipped: Vec<&str> = recommended
        .iter()
        .copied()
        .filter(|opt| !text.lines().any(|l| l == format!("CONFIG_{opt}=y")))
        .collect();
    if !skipped.is_empty() {
        ui::warn(format!(
            "optional kernel options not enabled (not in this kernel?): {}",
            skipped.join(" ")
        ));
    }

    if !missing.is_empty() {
        bail!(
            "kernel options could not be enabled (missing dependency?):\n  {}",
            missing.join("\n  ")
        );
    }

    let still_on: Vec<&str> = DISABLED_CONFIG
        .iter()
        .copied()
        .filter(|opt| text.lines().any(|l| l == format!("CONFIG_{opt}=y")))
        .collect();
    if !still_on.is_empty() {
        bail!(
            "kernel options that must be off are still enabled (another option selects them?):\n  {}",
            still_on.join("\n  ")
        );
    }

    Ok(())
}

fn update(p: &Paths) -> Result<()> {
    let dir = p.kernel_dir();
    if !gitutil::is_repo(&dir) {
        bail!(
            "Linux source tree not found:\n  {}\n\nRun:\n  devtool get linux",
            dir.display()
        );
    }

    let current = gitutil::describe(&dir);
    ui::info("Linux version");
    ui::detail(format!("Current: {current}"));

    let pinned = crate::get::read_pinned(&p.kernel_version_file(), "kernel version")?;
    if gitutil::describe_exact(&dir) != pinned {
        bail!("Linux is not on the pinned version {pinned}.\n\nRun:\n  devtool get linux");
    }
    crate::patches::apply(p, "linux", "Linux", &dir)?;
    Ok(())
}

pub fn build(p: &Paths, cache: &mut Cache, jobs: usize) -> Result<()> {
    let build_dir = p.kernel_build_dir();
    std::fs::create_dir_all(&build_dir)?;

    update(p)?;

    let dir = p.kernel_dir();
    let image = p.kernel_image();
    // La liste d'options fait partie de l'empreinte : la modifier relance la
    // compilation même si les sources du noyau n'ont pas bougé.
    let fp = format!(
        "{}|cfg:{}|patches:{}",
        git_fingerprint(&dir),
        required_config().join(",") + &recommended_config().join(",") + "|off:" + &DISABLED_CONFIG.join(","),
        crate::patches::fingerprint(p, "linux")
    );

    if cache.is_fresh("kernel", &fp, &[&image]) {
        println!();
        ui::skip("Kernel sources unchanged since last build - skipping compilation.");
        ui::detail(format!("Kernel: {}", image.display()));
        return Ok(());
    }

    println!();
    ui::info("Preparing Linux kernel...");
    let o = format!("O={}", build_dir.display());

    if !build_dir.join(".config").is_file() {
        ui::info(format!("Creating {} kernel configuration...", crate::arch::current().name()));
        run_quiet(
            crate::arch::kernel_make()
                .arg("-C")
                .arg(&dir)
                .arg(&o)
                .arg(crate::arch::current().defconfig()),
        )?;
    }

    println!();
    ui::info("Updating kernel configuration (framebuffer console for UEFI)...");
    apply_required_config(p)?;

    println!();
    ui::info("Building Linux kernel...");
    ui::detail(format!("Jobs: {jobs}"));
    ui::detail("Incremental build enabled.");

    let spin = ui::spinner("Compiling Linux kernel (this can take a while)...");
    let result = run_quiet(
        crate::arch::kernel_make()
            .arg("-C")
            .arg(&dir)
            .arg(&o)
            .arg(format!("-j{jobs}")),
    );
    spin.finish_and_clear();
    result?;

    if !image.is_file() {
        bail!("kernel image was not produced:\n  {}", image.display());
    }

    println!();
    println!("Kernel:");
    println!("  {}", image.display());

    cache.record("kernel", &fp)?;
    Ok(())
}

#[cfg(test)]
mod arch_config_tests {
    use super::*;

    #[test]
    fn x86_64_keeps_all_its_display_options_required() {
        let required = required_for(false);
        for option in ["FB_EFI", "SYSFB_SIMPLEFB", "DRM_SIMPLEDRM", "DRM_FBDEV_EMULATION", "DRM_BOCHS", "DRM_VBOXVIDEO"] {
            assert!(required.contains(&option), "{option}");
        }
    }

    #[test]
    fn arm64_does_not_require_what_only_x86_has() {
        let required = required_for(true);
        for option in ["DRM_VBOXVIDEO", "DRM_BOCHS", "DRM_SIMPLEDRM", "FB_EFI"] {
            assert!(!required.contains(&option), "{option} must not be required on arm64");
        }
        // The generic console and what systemd needs stay required.
        for option in ["VT", "FRAMEBUFFER_CONSOLE", "CGROUPS", "DEVTMPFS"] {
            assert!(required.contains(&option), "{option}");
        }
    }

    #[test]
    fn arm64_asks_for_drm_builtin_so_that_simpledrm_can_be() {
        let recommended = recommended_for(true);
        assert!(recommended.contains(&"DRM") && recommended.contains(&"DRM_SIMPLEDRM"));
        assert!(!recommended_for(false).contains(&"DRM"));
    }
}
