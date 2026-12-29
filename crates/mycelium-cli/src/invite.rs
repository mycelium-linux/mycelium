use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InvitationKind {
    #[default]
    Access,
    Peer,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Invitation {
    #[serde(default)]
    pub kind: InvitationKind,
    pub id: String,
    pub code_hash: String,
    pub name: String,
    pub unix_users: Vec<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub peers: Vec<String>,
    pub expires_at: u64,
    pub credential_ttl: u64,
    pub remaining_uses: u32,
    pub serial: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct InviteStore {
    pub invitations: Vec<Invitation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RedeemRequest {
    pub claim: String,
    #[serde(default)]
    pub public_key: String,
    #[serde(default)]
    pub peer_csr: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RedeemResponse {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub certificate: String,
    pub invitation: String,
    pub principal: String,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerEnrollment>,
    /// Signed access grant published on redeem, when an SSH certificate was
    /// issued. Absent for peer-only enrollment and from older gateways.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PeerEnrollment {
    pub ca_certificate: String,
    pub node_certificate: String,
    pub site: String,
    pub peers: Vec<String>,
    pub roles: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct CreatedInvitation {
    pub code: String,
    pub id: String,
    pub expires_at: u64,
    pub uses: u32,
}

#[derive(Serialize, Deserialize)]
struct PairClaim {
    endpoint: String,
    secret: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: InvitationKind,
}

/// Deprecated alias for the one canonical producer, `mycelium pair`.
/// Historically this printed the bare inner `MYC-…` code with no endpoint
/// and no listener, so `setup --claim` rejected it. It now mints the same
/// `MYC1-…` pairing claim `pair --no-serve` emits, and fails loud with the
/// replacement command when no redeem endpoint is named. Bare-code redeem
/// in `setup --gateway` remains only for already-issued codes (<=7d TTL).
pub(crate) fn run(args: &[String]) -> Result<Vec<String>, String> {
    match args.first().map(String::as_str) {
        Some("create") => {
            let endpoint = value(args, "--advertise").or_else(|| value(args, "--gateway"));
            let Some(endpoint) = endpoint else {
                return Err(
                    "`invite create` is deprecated and no longer prints a bare MYC- code; \
                     use the one producer: `mycelium pair --name NAME --unix-user USER` \
                     (serves redemption), or add `--advertise https://gateway.example` \
                     here / `pair --no-serve --advertise URL` to pre-mint for a standing gateway"
                        .into(),
                );
            };
            crate::pair::validate_advertise(endpoint)?;
            let name = required(args, "--name")?.to_owned();
            let kind = match value(args, "--kind").unwrap_or("access") {
                "access" => InvitationKind::Access,
                "peer" => InvitationKind::Peer,
                value => return Err(format!("unknown invitation kind `{value}`")),
            };
            let created = create(args)?;
            let claim = encode_pair_claim(endpoint, &created.code, &name, kind)?;
            Ok(vec![
                "deprecated: `invite create` is an alias for `mycelium pair --no-serve`".into(),
                format!("Pairing claim: {claim}"),
                format!("Invitation: {}", created.id),
                format!("Expires: {}", created.expires_at),
                format!("Uses: {}", created.uses),
            ])
        }
        Some(action) => Err(format!("unknown invite action `{action}`")),
        None => Err("invite needs create".into()),
    }
}

pub(crate) fn create(args: &[String]) -> Result<CreatedInvitation, String> {
    require_write(args)?;
    let name = required(args, "--name")?;
    validate_atom("name", name)?;
    let kind = match value(args, "--kind").unwrap_or("access") {
        "access" => InvitationKind::Access,
        "peer" => InvitationKind::Peer,
        value => return Err(format!("unknown invitation kind `{value}`")),
    };
    let unix_users = repeated(args, "--unix-user");
    if kind == InvitationKind::Access && unix_users.is_empty() {
        return Err("invite create needs at least one --unix-user".into());
    }
    for user in &unix_users {
        validate_atom("Unix user", user)?;
    }
    let roles = repeated(args, "--role");
    for role in &roles {
        validate_atom("role", role)?;
    }
    let site = value(args, "--site").map(str::to_owned);
    let peers = repeated(args, "--peer");
    let iroh = args.iter().any(|argument| argument == "--iroh") && cfg!(feature = "iroh-sync");
    if kind == InvitationKind::Peer && (site.is_none() || (peers.is_empty() && !iroh)) {
        return Err("peer invite needs --site and at least one --peer seed".into());
    }
    let now = now()?;
    let ttl = parse_duration(value(args, "--ttl").unwrap_or("15m"))?;
    let credential_ttl = parse_duration(value(args, "--credential-ttl").unwrap_or("8h"))?;
    if ttl == 0 || ttl > 7 * 24 * 60 * 60 {
        return Err("invite TTL must be between 1 second and 7 days".into());
    }
    if credential_ttl == 0 || credential_ttl > 30 * 24 * 60 * 60 {
        return Err("credential TTL must be between 1 second and 30 days".into());
    }
    let uses = value(args, "--uses")
        .unwrap_or("1")
        .parse::<u32>()
        .map_err(|_| "invite --uses must be a positive integer".to_owned())?;
    if uses == 0 {
        return Err("invite --uses must be greater than zero".into());
    }
    let store_path = store_path(args);
    let mut store = load(&store_path)?;
    store
        .invitations
        .retain(|invite| invite.expires_at > now && invite.remaining_uses > 0);
    let secret = random_bytes::<16>();
    let code = format_code(&secret);
    let id = hex(&random_bytes::<8>());
    let serial = u64::from_be_bytes(random_bytes::<8>());
    store.invitations.push(Invitation {
        kind,
        id: id.clone(),
        code_hash: claim_hash(&code),
        name: name.to_owned(),
        unix_users,
        roles,
        site,
        peers,
        expires_at: now.saturating_add(ttl),
        credential_ttl,
        remaining_uses: uses,
        serial,
    });
    save(&store_path, &store)?;
    Ok(CreatedInvitation {
        code,
        id,
        expires_at: now.saturating_add(ttl),
        uses,
    })
}

pub(crate) fn encode_pair_claim(
    endpoint: &str,
    secret: &str,
    name: &str,
    kind: InvitationKind,
) -> Result<String, String> {
    let payload = serde_json::to_vec(&PairClaim {
        endpoint: endpoint.to_owned(),
        secret: secret.to_owned(),
        name: name.to_owned(),
        kind,
    })
    .map_err(|error| format!("encode pairing claim: {error}"))?;
    Ok(format!("MYC1-{}", hex(payload)))
}

pub(crate) fn decode_pair_claim(
    claim: &str,
) -> Result<Option<(String, String, String, InvitationKind)>, String> {
    let Some(encoded) = claim.strip_prefix("MYC1-") else {
        return Ok(None);
    };
    if encoded.len() % 2 != 0 || encoded.len() > 4096 || !encoded.is_ascii() {
        return Err("invalid pairing claim encoding".into());
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&encoded[index..index + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "invalid pairing claim encoding".to_owned())?;
    let payload: PairClaim =
        serde_json::from_slice(&bytes).map_err(|error| format!("decode pairing claim: {error}"))?;
    Ok(Some((
        payload.endpoint,
        payload.secret,
        payload.name,
        payload.kind,
    )))
}

pub(crate) fn store_path(args: &[String]) -> PathBuf {
    value(args, "--invite-store")
        .map(PathBuf::from)
        .unwrap_or_else(|| myceliumd::home_dir().join("invites.json"))
}

pub(crate) fn load(path: &Path) -> Result<InviteStore, String> {
    if !path.exists() {
        return Ok(InviteStore::default());
    }
    serde_json::from_slice(
        &fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?,
    )
    .map_err(|error| format!("parse {}: {error}", path.display()))
}

pub(crate) fn save(path: &Path, store: &InviteStore) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let staged = path.with_extension(format!("mycelium-staging-{}", std::process::id()));
    fs::write(
        &staged,
        serde_json::to_vec_pretty(store).map_err(|error| format!("encode invitations: {error}"))?,
    )
    .map_err(|error| format!("stage {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("protect {}: {error}", staged.display()))?;
    }
    fs::rename(&staged, path).map_err(|error| format!("install {}: {error}", path.display()))
}

pub(crate) fn claim_hash(claim: &str) -> String {
    hex(&Sha256::digest(
        claim.trim().to_ascii_uppercase().as_bytes(),
    ))
}

pub(crate) fn now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|error| format!("system clock is before Unix epoch: {error}"))
}

fn format_code(secret: &[u8; 16]) -> String {
    let encoded = hex(secret).to_ascii_uppercase();
    format!(
        "MYC-{}-{}-{}-{}-{}-{}-{}-{}",
        &encoded[0..4],
        &encoded[4..8],
        &encoded[8..12],
        &encoded[12..16],
        &encoded[16..20],
        &encoded[20..24],
        &encoded[24..28],
        &encoded[28..32]
    )
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn parse_duration(raw: &str) -> Result<u64, String> {
    let split = raw
        .find(|character: char| !character.is_ascii_digit())
        .ok_or_else(|| format!("duration `{raw}` needs a unit (s, m, h, or d)"))?;
    let amount = raw[..split]
        .parse::<u64>()
        .map_err(|_| format!("invalid duration `{raw}`"))?;
    let multiplier = match &raw[split..] {
        "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        _ => return Err(format!("invalid duration `{raw}`")),
    };
    amount
        .checked_mul(multiplier)
        .ok_or_else(|| format!("duration `{raw}` is too large"))
}

fn repeated(args: &[String], flag: &str) -> Vec<String> {
    args.windows(2)
        .filter(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
        .collect()
}

fn validate_atom(label: &str, value: &str) -> Result<(), String> {
    if value.is_empty()
        || !value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._-@".contains(character))
    {
        return Err(format!("{label} contains unsupported characters"));
    }
    Ok(())
}

fn value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str)
}

fn required<'a>(args: &'a [String], flag: &str) -> Result<&'a str, String> {
    value(args, flag).ok_or_else(|| format!("invite create needs {flag}"))
}

fn require_write(args: &[String]) -> Result<(), String> {
    args.iter()
        .any(|arg| arg == "--write")
        .then_some(())
        .ok_or_else(|| "invite creation needs --write".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_are_high_entropy_and_normalized_for_hashing() {
        let code = format_code(&[0xab; 16]);
        assert_eq!(code.len(), 43);
        assert_eq!(claim_hash(&code), claim_hash(&code.to_ascii_lowercase()));
    }

    #[test]
    fn durations_require_explicit_units() {
        assert_eq!(parse_duration("15m").unwrap(), 900);
        assert_eq!(parse_duration("2d").unwrap(), 172_800);
        assert!(parse_duration("15").is_err());
    }

    #[test]
    fn create_persists_only_the_claim_hash() {
        let root = std::env::temp_dir().join(format!(
            "mycelium-invite-test-{}-{}",
            std::process::id(),
            now().unwrap()
        ));
        let store_path = root.join("invites.json");
        let args = [
            "create",
            "--name",
            "buddy",
            "--unix-user",
            "operator",
            "--ttl",
            "15m",
            "--credential-ttl",
            "8h",
            "--invite-store",
            store_path.to_str().unwrap(),
            "--write",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let output = create(&args).unwrap();
        let claim = &output.code;
        let raw = fs::read_to_string(&store_path).unwrap();
        assert!(!raw.contains(claim));
        let store = load(&store_path).unwrap();
        assert_eq!(store.invitations.len(), 1);
        assert_eq!(store.invitations[0].code_hash, claim_hash(claim));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pairing_claim_carries_rendezvous_without_changing_secret() {
        assert!(decode_pair_claim("MYC1-aéa").is_err());
        let encoded = encode_pair_claim(
            "http://192.168.1.2:8788",
            "MYC-SECRET",
            "james",
            InvitationKind::Peer,
        )
        .unwrap();
        let decoded = decode_pair_claim(&encoded).unwrap().unwrap();
        assert_eq!(decoded.0, "http://192.168.1.2:8788");
        assert_eq!(decoded.1, "MYC-SECRET");
        assert_eq!(decoded.2, "james");
        assert_eq!(decoded.3, InvitationKind::Peer);
    }
}

#[cfg(test)]
mod one_producer_tests {
    use super::*;

    fn args(store: &Path, extra: &[&str]) -> Vec<String> {
        let mut base = vec![
            "create".to_owned(),
            "--name".into(),
            "alice".into(),
            "--unix-user".into(),
            "alice".into(),
            "--invite-store".into(),
            store.to_string_lossy().into_owned(),
            "--write".into(),
        ];
        base.extend(extra.iter().map(|value| value.to_string()));
        base
    }

    #[test]
    fn invite_create_alias_emits_canonical_myc1_claim() {
        let dir =
            std::env::temp_dir().join(format!("mycelium-one-producer-{}", std::process::id()));
        let store = dir.join("invites.json");
        let lines = run(&args(&store, &["--advertise", "https://pair.example.test"])).unwrap();
        let claim = lines
            .iter()
            .find_map(|line| line.strip_prefix("Pairing claim: "))
            .expect("canonical claim line");
        assert!(claim.starts_with("MYC1-"), "one format only: {claim}");
        let (endpoint, secret, name, kind) = decode_pair_claim(claim).unwrap().unwrap();
        assert_eq!(endpoint, "https://pair.example.test");
        assert!(secret.starts_with("MYC-"));
        assert_eq!(name, "alice");
        assert_eq!(kind, InvitationKind::Access);
        assert!(lines.iter().all(|line| !line.starts_with("Claim code:")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invite_create_without_endpoint_fails_with_replacement() {
        let dir =
            std::env::temp_dir().join(format!("mycelium-one-producer-bare-{}", std::process::id()));
        let store = dir.join("invites.json");
        let error = run(&args(&store, &[])).unwrap_err();
        assert!(error.contains("mycelium pair"), "{error}");
        assert!(!store.exists(), "no invitation minted on migration error");
    }
}
