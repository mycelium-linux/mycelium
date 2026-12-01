//! Import an existing frontdoor client identity into the login Keychain.
//!
//! The installer trusts the frontdoor CA, but Safari can only present an
//! identity that is in the Keychain. This command is deliberately an importer,
//! not an issuer: it reuses a certificate/key pair the caller already has, and
//! never creates or exports a private key. It records what it imported so a
//! later rotation or uninstall removes only that identity.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const RECORD_NAME: &str = "client-identity.json";
const DEFAULT_LABEL: &str = "Mycelium Frontdoor Client";
const SAFARI: &str = "/Applications/Safari.app";
const WEBKIT_NETWORKING: &str = "/System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.Networking.xpc/Contents/MacOS/com.apple.WebKit.Networking";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Record {
    pub schema_version: u32,
    pub label: String,
    pub cert_sha256: String,
    pub cert_sha1: String,
    pub key_sha256: String,
    pub ca_sha256: Option<String>,
    pub hosts: Vec<String>,
    pub keychain: PathBuf,
    pub imported_at: u64,
}

struct Install {
    home: PathBuf,
    cert: PathBuf,
    key: PathBuf,
    ca: Option<PathBuf>,
    label: String,
    hosts: Vec<String>,
    keychain: Option<PathBuf>,
    dry_run: bool,
}

pub fn run(args: &[String]) -> Result<Vec<String>, String> {
    let (action, rest) = args
        .split_first()
        .map_or(("status", &[][..]), |(a, r)| (a.as_str(), r));
    match action {
        "status" => status(rest),
        "install" => install(rest),
        "uninstall" => uninstall(rest),
        "help" | "--help" | "-h" => Ok(usage()),
        other => Err(format!("unknown frontdoor identity action `{other}` (try `mycelium frontdoor identity --help`)")),
    }
}

fn usage() -> Vec<String> {
    vec![
        "mycelium frontdoor identity status [--json] [--path MYCELIUM-HOME]".into(),
        "mycelium frontdoor identity install --cert PATH --key PATH [--ca PATH] [--label NAME] [--host HOST]... [--write|--dry-run] [--path MYCELIUM-HOME]".into(),
        "mycelium frontdoor identity uninstall [--write|--dry-run] [--path MYCELIUM-HOME]".into(),
    ]
}

fn install(args: &[String]) -> Result<Vec<String>, String> {
    let mut cert = None;
    let mut key = None;
    let mut ca = None;
    let mut label = DEFAULT_LABEL.to_owned();
    let mut hosts = Vec::new();
    let mut keychain = None;
    let mut home = myceliumd::home_dir();
    let mut write = false;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cert" => {
                i += 1;
                cert = Some(PathBuf::from(value(args, i, "--cert")?));
            }
            "--key" => {
                i += 1;
                key = Some(PathBuf::from(value(args, i, "--key")?));
            }
            "--ca" => {
                i += 1;
                ca = Some(PathBuf::from(value(args, i, "--ca")?));
            }
            "--label" => {
                i += 1;
                label = value(args, i, "--label")?.to_owned();
            }
            "--host" => {
                i += 1;
                hosts.push(valid_host(value(args, i, "--host")?)?);
            }
            "--keychain" => {
                i += 1;
                keychain = Some(PathBuf::from(value(args, i, "--keychain")?));
            }
            "--path" => {
                i += 1;
                home = PathBuf::from(value(args, i, "--path")?);
            }
            "--write" => write = true,
            "--dry-run" => dry_run = true,
            other => {
                return Err(format!(
                    "unknown frontdoor identity install argument `{other}`"
                ))
            }
        }
        i += 1;
    }
    if write == dry_run {
        return Err(
            "frontdoor identity install requires exactly one of --write or --dry-run".into(),
        );
    }
    if hosts.is_empty() {
        return Err("frontdoor identity install requires at least one --host".into());
    }
    hosts.sort();
    hosts.dedup();
    let Some(cert) = cert else {
        return Err("--cert is required".into());
    };
    let Some(key) = key else {
        return Err("--key is required".into());
    };
    let _ = write;
    install_identity(Install {
        home,
        cert,
        key,
        ca,
        label,
        hosts,
        keychain,
        dry_run,
    })
}

fn uninstall(args: &[String]) -> Result<Vec<String>, String> {
    let mut home = myceliumd::home_dir();
    let mut write = false;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                i += 1;
                home = PathBuf::from(value(args, i, "--path")?);
            }
            "--write" => write = true,
            "--dry-run" => dry_run = true,
            other => {
                return Err(format!(
                    "unknown frontdoor identity uninstall argument `{other}`"
                ))
            }
        }
        i += 1;
    }
    if write == dry_run {
        return Err(
            "frontdoor identity uninstall requires exactly one of --write or --dry-run".into(),
        );
    }
    let path = home.join("frontdoor").join(RECORD_NAME);
    let Some(record) = read_record(&path)? else {
        return Ok(vec![format!(
            "no imported frontdoor client identity recorded at {}",
            path.display()
        )]);
    };
    if dry_run {
        return Ok(vec![format!(
            "would remove Keychain identity {} and preferences for {}",
            record.cert_sha1,
            record.hosts.join(", ")
        )]);
    }
    #[cfg(target_os = "macos")]
    {
        for host in &record.hosts {
            let _ = command(&[
                "set-identity-preference",
                "-n",
                "-s",
                host,
                &record.keychain.display().to_string(),
            ]);
        }
        let _ = command(&[
            "delete-identity",
            "-Z",
            &record.cert_sha1,
            &record.keychain.display().to_string(),
        ]);
        fs::remove_file(&path).map_err(|e| format!("remove {}: {e}", path.display()))?;
        Ok(vec![format!(
            "removed Keychain identity {}",
            record.cert_sha1
        )])
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("frontdoor client identities are a macOS Keychain feature".into())
    }
}

fn status(args: &[String]) -> Result<Vec<String>, String> {
    let mut home = myceliumd::home_dir();
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                i += 1;
                home = PathBuf::from(value(args, i, "--path")?);
            }
            "--json" => json = true,
            other => {
                return Err(format!(
                    "unknown frontdoor identity status argument `{other}`"
                ))
            }
        }
        i += 1;
    }
    let path = home.join("frontdoor").join(RECORD_NAME);
    let record = read_record(&path)?;
    let present = record
        .as_ref()
        .is_some_and(|r| identity_present(&r.cert_sha1, Some(&r.keychain)));
    if json {
        return Ok(vec![
            serde_json::json!({"record": record, "present": present}).to_string(),
        ]);
    }
    let Some(record) = record else {
        return Ok(vec![format!("frontdoor client identity: not recorded")]);
    };
    Ok(vec![format!(
        "frontdoor client identity: {} ({}), {}",
        if present {
            "present"
        } else {
            "recorded but missing from Keychain"
        },
        record.label,
        record.hosts.join(", ")
    )])
}

fn install_identity(options: Install) -> Result<Vec<String>, String> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = options;
        return Err("frontdoor client identities are a macOS Keychain feature".into());
    }
    #[cfg(target_os = "macos")]
    {
        if !options.cert.is_file() {
            return Err(format!("certificate not found: {}", options.cert.display()));
        }
        if !options.key.is_file() {
            return Err(format!("private key not found: {}", options.key.display()));
        }
        let cert_der = openssl_output(&["x509", "-in"], &options.cert, &["-outform", "der"])?;
        let cert_sha256 = hex_upper(&Sha256::digest(&cert_der));
        let cert_sha1 = certificate_sha1(&options.cert)?;
        let key_sha256 = public_key_sha256(&options.key)?;
        let cert_pub = public_key_from_cert(&options.cert)?;
        let key_pub = public_key_from_key(&options.key)?;
        if cert_pub != key_pub {
            return Err("certificate and private key do not contain the same public key".into());
        }
        let text = String::from_utf8_lossy(&openssl_output(
            &["x509", "-in"],
            &options.cert,
            &["-noout", "-text"],
        )?)
        .to_string();
        if !text.contains("TLS Web Client Authentication") {
            return Err("certificate does not carry the TLS Web Client Authentication EKU".into());
        }
        if !Command::new("openssl")
            .args(["x509", "-in"])
            .arg(&options.cert)
            .args(["-noout", "-checkend", "0"])
            .output()
            .map_err(|e| e.to_string())?
            .status
            .success()
        {
            return Err("certificate is expired or not yet valid".into());
        }
        let ca_sha256 = if let Some(ca) = &options.ca {
            if !ca.is_file() {
                return Err(format!("CA file not found: {}", ca.display()));
            }
            if !Command::new("openssl")
                .args(["verify", "-CAfile"])
                .arg(ca)
                .arg(&options.cert)
                .output()
                .map_err(|e| e.to_string())?
                .status
                .success()
            {
                return Err("certificate does not verify against the supplied CA".into());
            }
            Some(hex_upper(&Sha256::digest(openssl_output(
                &["x509", "-in"],
                ca,
                &["-outform", "der"],
            )?)))
        } else {
            None
        };
        let path = options.home.join("frontdoor").join(RECORD_NAME);
        let previous = read_record(&path)?;
        let same = previous
            .as_ref()
            .is_some_and(|r| r.cert_sha256 == cert_sha256 && r.key_sha256 == key_sha256);
        if same && identity_present(&cert_sha1, options.keychain.as_deref()) {
            set_preferences(
                &cert_sha1,
                &options.hosts,
                options.keychain.as_deref(),
                options.dry_run,
            )?;
            return Ok(vec![format!(
                "Keychain identity {} is already installed; preferences refreshed",
                cert_sha1
            )]);
        }
        if options.dry_run {
            return Ok(vec![format!(
                "would import {} ({}) into the login Keychain and prefer it for {}",
                options.label,
                cert_sha1,
                options.hosts.join(", ")
            )]);
        }
        if previous.as_ref().is_some_and(|r| r.cert_sha1 != cert_sha1) {
            // Import the new identity before removing the old one. A failed
            // rotation therefore leaves the working identity in place.
        }
        let keychain = options
            .keychain
            .clone()
            .unwrap_or_else(|| myceliumd::home_dir().join("Library/Keychains/login.keychain-db"));
        if !keychain.is_file() {
            return Err(format!("login keychain not found: {}", keychain.display()));
        }
        import_key_and_cert(
            &options.cert,
            &options.key,
            options.ca.as_deref(),
            &options.label,
            &keychain,
        )?;
        if !identity_present(&cert_sha1, options.keychain.as_deref()) {
            return Err("import completed but the certificate/private-key identity is not visible to the login Keychain".into());
        }
        let record = Record {
            schema_version: 1,
            label: options.label,
            cert_sha256,
            cert_sha1: cert_sha1.clone(),
            key_sha256,
            ca_sha256,
            hosts: options.hosts.clone(),
            keychain: keychain.clone(),
            imported_at: now(),
        };
        write_record(&path, &record)?;
        set_preferences(
            &cert_sha1,
            &options.hosts,
            options.keychain.as_deref(),
            false,
        )?;
        if let Some(old) = previous.filter(|old| old.cert_sha1 != cert_sha1) {
            let _ = command(&[
                "delete-identity",
                "-Z",
                &old.cert_sha1,
                &old.keychain.display().to_string(),
            ]);
        }
        Ok(vec![format!(
            "imported Keychain identity {} and preferred it for {}",
            record.cert_sha1,
            record.hosts.join(", ")
        )])
    }
}

fn value<'a>(args: &'a [String], i: usize, flag: &str) -> Result<&'a str, String> {
    args.get(i)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn valid_host(host: &str) -> Result<String, String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(format!("invalid host `{host}`"));
    }
    Ok(host)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn read_record(path: &Path) -> Result<Option<Record>, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

fn write_record(path: &Path, record: &Record) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let temporary = path.with_extension("json.tmp");
    fs::write(
        &temporary,
        format!(
            "{}\n",
            serde_json::to_string_pretty(record).map_err(|e| e.to_string())?
        ),
    )
    .map_err(|e| format!("write {}: {e}", temporary.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    fs::rename(&temporary, path).map_err(|e| format!("rename {}: {e}", path.display()))
}

fn command(args: &[&str]) -> Result<String, String> {
    let output = Command::new("security")
        .args(args)
        .output()
        .map_err(|e| format!("run security: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "security {} failed: {}",
            args.first().copied().unwrap_or("?"),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn identity_present(sha1: &str, keychain: Option<&Path>) -> bool {
    let mut args = vec!["find-identity", "-p", "basic"];
    let keychain_string;
    if let Some(keychain) = keychain {
        keychain_string = keychain.display().to_string();
        args.push(&keychain_string);
    }
    command(&args)
        .map(|out| {
            parse_identities(&out)
                .iter()
                .any(|id| id.eq_ignore_ascii_case(sha1))
        })
        .unwrap_or(false)
}

fn parse_identities(output: &str) -> Vec<String> {
    output
        .lines()
        .flat_map(|line| {
            line.split_whitespace()
                .map(|token| token.trim_end_matches(')'))
                .filter(|token| token.len() == 40 && token.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(str::to_ascii_uppercase)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn set_preferences(
    sha1: &str,
    hosts: &[String],
    keychain: Option<&Path>,
    dry_run: bool,
) -> Result<(), String> {
    if dry_run {
        return Ok(());
    }
    let keychain_string = keychain.map(|k| k.display().to_string());
    for host in hosts {
        let mut args = vec!["set-identity-preference", "-Z", sha1, "-s", host];
        if let Some(keychain) = &keychain_string {
            args.push(keychain);
        }
        command(&args)?;
    }
    Ok(())
}

fn certificate_sha1(cert: &Path) -> Result<String, String> {
    let out = String::from_utf8_lossy(&openssl_output(
        &["x509", "-in"],
        cert,
        &["-noout", "-fingerprint", "-sha1"],
    )?)
    .to_string();
    out.split_once('=')
        .map(|(_, value)| value.trim().replace(':', "").to_ascii_uppercase())
        .filter(|value| value.len() == 40)
        .ok_or_else(|| "could not read certificate SHA-1".into())
}

fn openssl_output(prefix: &[&str], path: &Path, suffix: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("openssl")
        .args(prefix)
        .arg(path)
        .args(suffix)
        .output()
        .map_err(|e| format!("run openssl: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "openssl failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn public_key_from_cert(cert: &Path) -> Result<Vec<u8>, String> {
    let pem = openssl_output(&["x509", "-in"], cert, &["-pubkey", "-noout"])?;
    openssl_stdin(&["pkey", "-pubin", "-outform", "der"], &pem)
}

fn public_key_from_key(key: &Path) -> Result<Vec<u8>, String> {
    openssl_output(&["pkey", "-in"], key, &["-pubout", "-outform", "der"])
}

fn public_key_sha256(key: &Path) -> Result<String, String> {
    Ok(hex_upper(&Sha256::digest(&public_key_from_key(key)?)))
}

fn openssl_stdin(args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("openssl")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("run openssl: {e}"))?;
    child
        .stdin
        .as_mut()
        .ok_or("openssl stdin unavailable")?
        .write_all(input)
        .map_err(|e| e.to_string())?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "openssl failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn hex_upper(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

#[cfg(target_os = "macos")]
fn random_passphrase() -> String {
    use rand_core::{OsRng, RngCore};
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(target_os = "macos")]
fn private_key_p12(
    key: &Path,
    cert: &Path,
    ca: Option<&Path>,
    passphrase: &str,
) -> Result<Vec<u8>, String> {
    let mut command = Command::new("openssl");
    command
        .args(["pkcs12", "-export", "-inkey"])
        .arg(key)
        .args(["-in"])
        .arg(cert)
        .args(["-passout", "stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ca) = cert
        .parent()
        .map(|p| p.join("ca.pem"))
        .filter(|p| p.is_file())
    {
        command.args(["-certfile"]).arg(ca);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("run openssl pkcs12: {e}"))?;
    child
        .stdin
        .as_mut()
        .ok_or("openssl pkcs12 stdin unavailable")?
        .write_all(format!("{passphrase}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "openssl pkcs12 failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

#[cfg(target_os = "macos")]
fn import_key_and_cert(
    cert: &Path,
    key: &Path,
    ca: Option<&Path>,
    label: &str,
    keychain: &Path,
) -> Result<(), String> {
    use core_foundation::{
        array::CFArray,
        base::{CFType, TCFType},
        string::CFString,
    };
    use security_framework::os::macos::{access::SecAccess, keychain::SecKeychain};
    use security_framework_sys::base::{errSecSuccess, SecAccessRef};
    use std::{ffi::CString, os::raw::c_char, ptr};

    #[repr(C)]
    struct OpaqueTrustedApplication {
        _private: [u8; 0],
    }
    type TrustedApplicationRef = *mut OpaqueTrustedApplication;
    unsafe extern "C" {
        fn SecTrustedApplicationCreateFromPath(
            path: *const c_char,
            app: *mut TrustedApplicationRef,
        ) -> i32;
        fn SecAccessCreate(
            descriptor: core_foundation::string::CFStringRef,
            trustedlist: core_foundation::array::CFArrayRef,
            access: *mut SecAccessRef,
        ) -> i32;
    }

    let keychain = SecKeychain::open(keychain).map_err(|e| format!("open login keychain: {e}"))?;
    let mut trusted = Vec::new();
    for path in [SAFARI, WEBKIT_NETWORKING] {
        if !Path::new(path).exists() {
            continue;
        }
        let path_c = CString::new(path).map_err(|e| e.to_string())?;
        let mut app: TrustedApplicationRef = ptr::null_mut();
        let status = unsafe { SecTrustedApplicationCreateFromPath(path_c.as_ptr(), &mut app) };
        if status == errSecSuccess && !app.is_null() {
            trusted.push(unsafe { CFType::wrap_under_create_rule(app.cast()) });
        }
    }
    if trusted.is_empty() {
        return Err("no trusted browser application was found for the Keychain ACL".into());
    }
    let trusted = CFArray::from_CFTypes(&trusted);
    let mut access_ref: SecAccessRef = ptr::null_mut();
    let status = unsafe {
        SecAccessCreate(
            CFString::new(label).as_concrete_TypeRef(),
            trusted.as_concrete_TypeRef(),
            &mut access_ref,
        )
    };
    if status != errSecSuccess || access_ref.is_null() {
        return Err(format!("create Keychain access ACL failed: {status}"));
    }
    let access = unsafe { SecAccess::wrap_under_create_rule(access_ref) };

    // The Security.framework PEM importer does not reliably associate a
    // separately imported certificate and key as an identity. Build a PKCS#12
    // envelope in process memory (never on disk, never printed) and import that
    // through the Keychain API. The random passphrase is process-local.
    let passphrase = random_passphrase();
    let p12 = private_key_p12(key, cert, ca, &passphrase)?;
    let identities = security_framework::import_export::Pkcs12ImportOptions::new()
        .passphrase(&passphrase)
        .keychain(keychain)
        .access(access)
        .import(&p12)
        .map_err(|e| format!("import identity into Keychain: {e}"))?;
    if identities.is_empty() {
        return Err("Keychain did not import a certificate/private-key identity".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        certificate_sha1, identity_present, import_key_and_cert, parse_identities, valid_host,
    };
    #[test]
    fn parses_only_identity_hashes() {
        let output =
            "  1) 22996F4ACC052D32D3B6B5FD782F5172AF2A2C53 \"x\"\n     1 valid identities found\n";
        assert_eq!(
            parse_identities(output),
            vec!["22996F4ACC052D32D3B6B5FD782F5172AF2A2C53"]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn imports_an_existing_client_identity_into_a_temporary_keychain() {
        use rcgen::{
            BasicConstraints, CertificateParams, DistinguishedName, DnType,
            ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
        };
        let dir =
            std::env::temp_dir().join(format!("mycelium-keychain-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ca_key = KeyPair::generate().unwrap();
        let mut ca = CertificateParams::new(Vec::new()).unwrap();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca.distinguished_name = DistinguishedName::new();
        ca.distinguished_name.push(DnType::CommonName, "Test CA");
        let ca_cert = ca.self_signed(&ca_key).unwrap();
        let key = KeyPair::generate().unwrap();
        let mut client = CertificateParams::new(vec!["test-client.mycelium".into()]).unwrap();
        client.distinguished_name = DistinguishedName::new();
        client
            .distinguished_name
            .push(DnType::CommonName, "test-client");
        client.is_ca = IsCa::NoCa;
        client.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        client.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let client_cert = client.signed_by(&key, &ca_cert, &ca_key).unwrap();
        let cert_path = dir.join("client.pem");
        let key_path = dir.join("client-key.pem");
        std::fs::write(
            &cert_path,
            format!("{}{}", client_cert.pem(), ca_cert.pem()),
        )
        .unwrap();
        std::fs::write(&key_path, key.serialize_pem()).unwrap();
        let keychain = dir.join("test.keychain-db");
        let status = std::process::Command::new("security")
            .args(["create-keychain", "-p", "test"])
            .arg(&keychain)
            .status()
            .unwrap();
        assert!(status.success());
        let _ = std::process::Command::new("security")
            .args(["unlock-keychain", "-p", "test"])
            .arg(&keychain)
            .status()
            .unwrap();
        import_key_and_cert(&cert_path, &key_path, None, "Test client", &keychain).unwrap();
        let sha1 = certificate_sha1(&cert_path).unwrap();
        assert!(
            identity_present(&sha1, Some(&keychain)),
            "identity {sha1} was not imported"
        );
        let _ = std::process::Command::new("security")
            .arg("delete-keychain")
            .arg(&keychain)
            .status();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_hosts() {
        assert!(valid_host("docs.myc").is_ok());
        assert!(valid_host("../docs").is_err());
        assert!(valid_host("docs myc").is_err());
    }
}
