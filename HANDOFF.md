# Senbit — handoff (1.1.0 complete on paper, NOT compiled)

Rules of the owner (unchanged): never compile, never push to GitHub, deliver a `.zip`, answer in French.

## Done in this pass (all written blind: expect compile errors on the first `cargo build`)

| Item | Where |
|---|---|
| RAID install (0/1/5/6/10) | `src/installation/raid.rs`, `partition.rs` (`create_raid_member_partitions`), `plan.rs`, `install.rs`, `answers.rs`, `src/filesystem/storage.rs` (assembly by UUID) |
| Dual boot (`free-space`) | `partition.rs` (`parse_layout`, `create_free_space_partition`), `bootloader/{uefi,others,bootloader}.rs`, `rootfs/usr/lib/senbit/grub-config` (v4, `$bp`, grub-extra.cfg) |
| `senbit-migrate` | `rootfs/usr/sbin/senbit-migrate` (`export` tested on a fake root with `ROOT=`) |
| Secure Boot | `bootloader/secureboot.rs`, `devtool/src/secureboot.rs`, `config.toml` (shim-signed, mokutil, efibootmgr) |
| ARM64 / Pi | `devtool/src/arch.rs` (+ kernel, busybox, rust_build, apt, package, image, run_vm, config, paths), `bootloader/pi.rs`, `BootMode::RaspberryPi` |
| `devtool test --raid` | `devtool/src/smoke.rs`, `tests/smoke/install-raid.toml`, `selftest` |
| LUKS / LVM root | `installation/crypt.rs`, `partition.rs` (`create_encrypted_layout_partitions`), `plan.rs` (`ask_root_stack`), `answers.rs` (`luks`, `lvm`, `luks_passphrase`), `install.rs` (`split_boot`, `boot_device`), `filesystem/storage.rs` (`unlock_luks`), `disk.rs` (dm-* kept) |
| ARM64 native + Pi | `devtool/src/arch.rs` (`is_cross`, `require_native`), `bootloader/platform.rs`, `devtool/src/pi_image.rs`, `build/image.rs` (AAVMF), `build/iso.rs`, kernel `ARM64_CONFIG` |
| `devtool build --release` | `devtool/src/release.rs`, `docker/Dockerfile.build`, `paths.rs` (`arch_path`: build-aarch64/ iso-aarch64/ dist-aarch64/) |
| Release by tag | `.github/workflows/publish-updates.yml` (check, build x86_64 + aarch64 on `ubuntu-24.04-arm`, release published with `docs/releases/<v>.md`, Pages), `release.rs` (xz of the Pi image) |
| arm64 CI fixes | `devtool/src/build/kernel.rs` (`required_for`, `recommended_for`), `tools/grub/src/build.rs` (arm64-efi only on arm64) |
| CI downloads | `devtool/src/get.rs` (`reachable`, attempts, mirrors), `config.rs` (`busybox.mirror`), workflow cache + `get all` retries |
| keymaps on arm64 | `tools/keymaps/src/keymaps/keymap.rs` (`find_loadkeys`: committed x86 binary only if it runs, else system `loadkeys`) |
| tools output dir per arch | `SENBIT_BUILD_DIR` set by `devtool/src/build/tools.rs`, read by `tools/{fonts,keymaps,grub}` |
| Bug fixed | `filesystem/disk.rs`: header of /proc/partitions was read as a disk `name` |
| Docs | `docs/{SERVER,MIGRATION,SECUREBOOT,ARCH}.md`, `docs/releases/1.1.0.md`, examples, ROADMAP, INSTALLER |

Checked here: shell scripts with `sh -n`; `grub-config` and `senbit-migrate export` run in a sandbox;
delimiters of every `.rs` file balanced. Nothing else.

## Next, in order

1. `cargo build` + `cargo test` (root and `devtool`): fix what the compiler says. Likely spots: borrow/type
   details in `raid::create` (the `args` vectors), `plan.rs::ask_disk_layout` (matching `&str` consts),
   `answers.rs` (`resolve_disk` tuple), `uefi.rs` (`libc::mount`, `CString` imports), `others.rs` tests (`tempfile`).
2. `devtool test`, `devtool test --uefi`, `devtool test --raid` (QEMU, three disks).
3. Real-VM checks of the list at the end of `docs/releases/1.1.0.md`.
4. Nothing left to write for 1.1.0: everything announced is in. Everything remains untested (see `docs/releases/1.1.0.md`).

Found on the way: the unit tests of `count_steps` expected 12/13/14 while the code (correctly) counts 13/14/15;
fixed in `plan.rs`.
