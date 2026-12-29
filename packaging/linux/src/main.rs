//! Owner-built static Linux Mycelium Debian payload, with no maintainer scripts.
mod notices;
use std::os::unix::fs::PermissionsExt;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SERVICE: &str = include_str!("../assets/mycelium.service");
const ADAPTER: &str = include_str!("../assets/first-contact");
const CONTACT_UNIT: &str = include_str!("../assets/first-contact.conf");
const MIT: &str = include_str!("../../../LICENSE");
const APACHE: &str = include_str!("../../../LICENSE-APACHE");
const WORKSPACE: &str = include_str!("../../../Cargo.toml");
const LOCK: &[u8] = include_bytes!("../../../Cargo.lock");

fn architecture(bytes: &[u8]) -> Result<&'static str> {
    if bytes.len() < 20 || &bytes[..4] != b"\x7fELF" || bytes[4] != 2 || bytes[5] != 1 {
        return Err("expected 64-bit little-endian Linux ELF executable".into());
    }
    if !matches!(u16::from_le_bytes([bytes[16], bytes[17]]), 2 | 3) {
        return Err("ELF must be an executable or position-independent executable".into());
    }
    match u16::from_le_bytes([bytes[18], bytes[19]]) {
        62 => Ok("amd64"),
        183 => Ok("arm64"),
        _ => Err("unsupported ELF architecture".into()),
    }
}

fn revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
fn version(value: &str) -> bool {
    value.len() <= 100
        && value.starts_with(|c: char| c.is_ascii_digit())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".+:~-".contains(&c))
}
fn binary_version() -> Result<&'static str> {
    let section = WORKSPACE
        .split_once("[workspace.package]")
        .ok_or("missing workspace package metadata")?
        .1;
    let field = section
        .split('[')
        .next()
        .ok_or("missing workspace package section")?
        .lines()
        .find_map(|line| line.strip_prefix("version = \""))
        .and_then(|value| value.strip_suffix('"'))
        .ok_or("missing workspace package version")?;
    Ok(field)
}
fn run(program: &str, arguments: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}
fn write(root: &Path, relative: &str, bytes: &[u8], mode: u32) -> Result<()> {
    let destination = root.join(relative);
    fs::create_dir_all(destination.parent().ok_or("missing payload parent")?)?;
    fs::write(&destination, bytes)?;
    fs::set_permissions(destination, fs::Permissions::from_mode(mode))?;
    for directory in root.join(relative).ancestors().skip(1) {
        if !directory.starts_with(root) {
            break;
        }
        fs::set_permissions(directory, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}
struct ValidatedBinary {
    bytes: Vec<u8>,
    architecture: &'static str,
    digest: String,
}

/// One static-musl ELF, or no package: regular file (not a symlink), known
/// architecture, no NEEDED/INTERP. Applied to every executable shipped, so
/// the helper cannot sneak in dynamic or for the wrong architecture.
fn validate_static_binary(binary: &Path, label: &str) -> Result<ValidatedBinary> {
    if !fs::symlink_metadata(binary)?.file_type().is_file() {
        return Err(format!("{label} binary must be a regular file, not a symlink").into());
    }
    let bytes = fs::read(binary)?;
    let architecture = architecture(&bytes)?;
    let path = binary.to_str().ok_or("non-UTF8 binary path")?;
    let dynamic = run("readelf", &["--dynamic", path])?;
    let program_headers = run("readelf", &["--program-headers", path])?;
    if dynamic.contains("(NEEDED)")
        || program_headers.contains("INTERP")
        || !program_headers.contains("LOAD")
    {
        return Err(format!(
            "initial owner package requires a static musl {label} binary; dynamic ABI mapping is not qualified"
        )
        .into());
    }
    let digest = run("sha256sum", &[path])?
        .split_whitespace()
        .next()
        .ok_or("missing binary digest")?
        .to_owned();
    Ok(ValidatedBinary {
        bytes,
        architecture,
        digest,
    })
}

fn build(
    binary: &Path,
    iroh_tun_binary: &Path,
    iroh_tun_source: &str,
    directory: &Path,
    artifact_version: &str,
    source: &str,
    notice_root: Option<&Path>,
) -> Result<PathBuf> {
    if !version(artifact_version) || !revision(source) || !revision(iroh_tun_source) {
        return Err(
            "requires exact Debian artifact version and full lowercase source commits (mycelium and iroh-tun)"
                .into(),
        );
    }
    // The daemon spawns `iroh-tun` as a sibling of its own executable; a
    // package without the helper is a package whose overlay cannot run.
    // Required, never optional, so the omission cannot recur by default.
    let main_binary = validate_static_binary(binary, "mycelium")?;
    let helper_binary = validate_static_binary(iroh_tun_binary, "iroh-tun")?;
    if helper_binary.architecture != main_binary.architecture {
        return Err("iroh-tun binary architecture must match the mycelium binary".into());
    }
    let bytes = main_binary.bytes;
    let architecture = main_binary.architecture;
    let digest = main_binary.digest;
    // Binary and packager revisions can differ for notice-only repackaging.
    // Release evidence must retain both clean source archives independently.
    let workspace_version = binary_version()?;
    let packager_source = option_env!("MYCELIUM_PACKAGER_SOURCE_COMMIT");
    if notice_root.is_some() {
        // The notice contract binds one executable and one Cargo.lock; it
        // does not cover the iroh-tun helper or its lockfile yet, so a
        // reviewed-complete claim would be false. Bare qualification only
        // until the contract covers both binaries.
        return Err(
            "third-party notices do not yet cover iroh-tun; bare qualification package only"
                .into(),
        );
    }
    let third_party = if let Some(notice_root) = notice_root {
        if !packager_source.is_some_and(revision) {
            return Err("notice package requires compiled MYCELIUM_PACKAGER_SOURCE_COMMIT from its clean archive".into());
        }
        Some(notices::load(
            notice_root,
            &digest,
            source,
            &notices::digest(LOCK)?,
        )?)
    } else {
        None
    };
    // Every supplied notice is validated and captured before output creation.
    fs::create_dir_all(directory)?;
    let name = format!("mycelium_{artifact_version}_{architecture}.deb");
    let destination = directory.join(name);
    if destination.exists() {
        return Err("refusing to overwrite an existing package".into());
    }
    let stage_text = run(
        "mktemp",
        &[
            "-d",
            &format!("{}/.mycelium-deb.XXXXXX", directory.display()),
        ],
    )?;
    let stage = PathBuf::from(stage_text.trim());
    let root = stage.join("root");
    let result = (|| {
        let control = format!("Package: mycelium\nVersion: {artifact_version}\nArchitecture: {architecture}\nMaintainer: Future Present Labs <hello@fpl.dev>\nSection: admin\nPriority: optional\nDepends: ca-certificates, openssl, openssh-client, iproute2, systemd, dpkg\nDescription: Mycelium enrolled system peer and management CLI\n Private enrollment state is created only by an explicit operator claim.\n");
        write(&root, "DEBIAN/control", control.as_bytes(), 0o644)?;
        write(&root, "usr/bin/mycelium", &bytes, 0o755)?;
        // Sibling of the daemon executable: the supervisor's resolve order
        // (config, sibling, PATH) finds it with zero configuration, and the
        // pair upgrades atomically under one dpkg transaction.
        write(&root, "usr/bin/iroh-tun", &helper_binary.bytes, 0o755)?;
        write(
            &root,
            "usr/lib/systemd/system/mycelium.service",
            SERVICE.as_bytes(),
            0o644,
        )?;
        write(
            &root,
            "usr/lib/fungos/first-contact.d/mycelium",
            ADAPTER.as_bytes(),
            0o755,
        )?;
        write(
            &root,
            "usr/lib/systemd/system/fungos-first-contact.service.d/20-mycelium-package.conf",
            CONTACT_UNIT.as_bytes(),
            0o644,
        )?;
        let copyright = format!("Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/\nUpstream-Name: Mycelium\nSource: https://github.com/mycelium-linux/mycelium/tree/{source}\n\nFiles: usr/lib/* usr/share/doc/mycelium/LICENSE* usr/share/doc/mycelium/build-inputs\nCopyright: Mycelium contributors\nLicense: MIT or Apache-2.0\n See LICENSE and LICENSE-APACHE in this directory.\n\nFiles: usr/bin/mycelium usr/share/doc/mycelium/third-party-notices/*\nCopyright: Mycelium contributors and respective dependency authors\nLicense: multiple\n First-party Mycelium code is MIT or Apache-2.0. Statically embedded\n dependencies retain their individual licenses; see third-party-notices.\n Missing third-party notices make this a qualification-only package.\n Corresponding source must accompany the complete release source bundle;\n this notice does not relicense dependencies or assert legal clearance.\n\nFiles: usr/bin/iroh-tun\nCopyright: iroh-tun contributors and respective dependency authors\nLicense: multiple\n First-party iroh-tun code is Apache-2.0 OR MIT (source:\n https://github.com/ajmwagar/iroh-tun/tree/{iroh_tun_source}). Statically\n embedded dependencies retain their individual licenses. Missing\n third-party notices make this a qualification-only package; this notice\n does not relicense dependencies or assert legal clearance.\n");
        write(
            &root,
            "usr/share/doc/mycelium/copyright",
            copyright.as_bytes(),
            0o644,
        )?;
        write(
            &root,
            "usr/share/doc/mycelium/LICENSE",
            MIT.as_bytes(),
            0o644,
        )?;
        write(
            &root,
            "usr/share/doc/mycelium/LICENSE-APACHE",
            APACHE.as_bytes(),
            0o644,
        )?;
        let mut provenance = format!("source_url=https://github.com/mycelium-linux/mycelium\nsource_commit={source}\npackager_source_commit={}\nartifact_version={artifact_version}\nworkspace_binary_version={workspace_version}\narchitecture={architecture}\nbinary_sha256={digest}\niroh_tun_source_url=https://github.com/ajmwagar/iroh-tun\niroh_tun_source_commit={iroh_tun_source}\niroh_tun_binary_sha256={}\nupdate_owner=apt\nlegal_clearance=not-asserted\n", packager_source.unwrap_or("unrecorded"), helper_binary.digest);
        if let Some(notices) = &third_party {
            provenance.push_str(&format!("third_party_coverage=reviewed-complete\nthird_party_inventory_sha256={}\ncargo_lock_sha256={}\n", notices.inventory_sha256, notices.lock_sha256));
            for (relative, bytes) in &notices.files {
                write(
                    &root,
                    &format!("usr/share/doc/mycelium/third-party-notices/{relative}"),
                    bytes,
                    0o644,
                )?;
            }
        } else {
            provenance.push_str("third_party_coverage=unknown\nrelease_use=qualification-only\n");
        }
        write(
            &root,
            "usr/share/doc/mycelium/build-inputs",
            provenance.as_bytes(),
            0o644,
        )?;
        if let Some(notices) = &third_party {
            // Rehash staged immutable captures, not mutable source paths.
            for (relative, bytes) in &notices.files {
                let staged = fs::read(
                    root.join("usr/share/doc/mycelium/third-party-notices")
                        .join(relative),
                )?;
                if notices::digest(&staged)? != notices::digest(bytes)? {
                    return Err("staged notice digest mismatch".into());
                }
            }
        }
        let archive = stage.join("package.deb");
        run(
            "dpkg-deb",
            &[
                "--root-owner-group",
                "--build",
                root.to_str().ok_or("non-UTF8 stage")?,
                archive.to_str().ok_or("non-UTF8 archive")?,
            ],
        )?;
        fs::set_permissions(&archive, fs::Permissions::from_mode(0o644))?;
        fs::hard_link(&archive, &destination)?; // Atomic publication, no overwrite.
        Ok(destination.clone())
    })();
    // Only the exact mktemp directory created by this invocation is removed.
    let cleanup = fs::remove_dir_all(&stage);
    if result.is_ok() {
        cleanup?;
    }
    result
}
const USAGE: &str = "usage: mycelium-debian-package STATIC_BINARY OUTPUT_DIRECTORY ARTIFACT_VERSION BINARY_SOURCE_COMMIT --iroh-tun-binary PATH --iroh-tun-source-commit FULL40 [--third-party-notices DIRECTORY]";

struct Args {
    binary: PathBuf,
    directory: PathBuf,
    artifact_version: String,
    source: String,
    iroh_tun_binary: PathBuf,
    iroh_tun_source: String,
    notice_root: Option<PathBuf>,
}

fn parse_args(args: &[String]) -> Result<Args> {
    if args.len() < 4 {
        return Err(USAGE.into());
    }
    let mut iroh_tun_binary = None;
    let mut iroh_tun_source = None;
    let mut notice_root = None;
    let mut rest = args[4..].iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or(USAGE)?;
        let slot = match flag.as_str() {
            "--iroh-tun-binary" => &mut iroh_tun_binary,
            "--iroh-tun-source-commit" => &mut iroh_tun_source,
            "--third-party-notices" => &mut notice_root,
            _ => return Err(USAGE.into()),
        };
        if slot.is_some() {
            return Err(USAGE.into());
        }
        *slot = Some(value.clone());
    }
    Ok(Args {
        binary: PathBuf::from(&args[0]),
        directory: PathBuf::from(&args[1]),
        artifact_version: args[2].clone(),
        source: args[3].clone(),
        iroh_tun_binary: PathBuf::from(iroh_tun_binary.ok_or(USAGE)?),
        iroh_tun_source: iroh_tun_source.ok_or(USAGE)?,
        notice_root: notice_root.map(PathBuf::from),
    })
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let args = parse_args(&args)?;
    let path = build(
        &args.binary,
        &args.iroh_tun_binary,
        &args.iroh_tun_source,
        &args.directory,
        &args.artifact_version,
        &args.source,
        args.notice_root.as_deref(),
    )?;
    println!("{}", path.display());
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn derives_supported_architectures() {
        let mut header = [0; 20];
        header[..4].copy_from_slice(b"\x7fELF");
        header[4] = 2;
        header[5] = 1;
        header[16] = 2;
        header[18] = 62;
        assert_eq!(architecture(&header).unwrap(), "amd64");
        header[18] = 183;
        assert_eq!(architecture(&header).unwrap(), "arm64");
        header[18] = 3;
        assert!(architecture(&header).is_err());
    }
    #[test]
    fn rejects_non_elf() {
        assert!(architecture(b"shell script").is_err());
    }
    #[test]
    fn validates_pins() {
        assert!(revision(&"a".repeat(40)));
        assert!(!revision("master"));
        assert!(!revision(&"A".repeat(40)));
        assert!(version("0.2.5+rc1"));
        assert!(!version("0.1.0\nDepends: bad"));
    }
    #[test]
    fn derives_workspace_version() {
        assert!(version(binary_version().unwrap()));
    }
    #[test]
    fn iroh_tun_inputs_are_required() {
        let base: Vec<String> = ["bin", "out", "0.1.0", &"a".repeat(40)]
            .iter()
            .map(|value| value.to_string())
            .collect();
        assert!(parse_args(&base).is_err(), "helper omitted must fail");
        let mut partial = base.clone();
        partial.extend(["--iroh-tun-binary".into(), "helper".into()]);
        assert!(parse_args(&partial).is_err(), "helper commit omitted must fail");
        let mut full = partial.clone();
        full.extend(["--iroh-tun-source-commit".into(), "b".repeat(40)]);
        let parsed = parse_args(&full).unwrap();
        assert_eq!(parsed.iroh_tun_binary, PathBuf::from("helper"));
        assert_eq!(parsed.iroh_tun_source, "b".repeat(40));
        let mut duplicate = full.clone();
        duplicate.extend(["--iroh-tun-binary".into(), "other".into()]);
        assert!(parse_args(&duplicate).is_err());
        let mut unknown = full;
        unknown.extend(["--surprise".into(), "x".into()]);
        assert!(parse_args(&unknown).is_err());
    }
    #[test]
    fn payload_has_no_implicit_activation_or_credentials() {
        assert!(SERVICE.contains("ConditionPathExists=/var/lib/mycelium/node.env"));
        assert!(SERVICE.contains("Environment=PATH=/usr/sbin:/usr/bin:/sbin:/bin"));
        assert!(
            CONTACT_UNIT.contains("[Unit]\nConditionPathExists=/run/fungos-first-contact/claim")
        );
        assert!(!SERVICE.contains("MYCELIUM_RELEASE_KEYS="));
        assert!(!ADAPTER.contains(". \"$1\""));
    }
}
