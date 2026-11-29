//! Side-by-side stable and canary lanes for a signed workspace artifact.
//!
//! The lane manager owns profile and cache isolation, signed-manifest
//! verification, staging, atomic activation, and rollback. It deliberately
//! consumes the same `ReleaseManifest` and `release-manifests.json` contract as
//! `mycelium update`; it is not a second release trust root.
//!
//! A lane has its own home, cache, profile identity, release generations and
//! `current`/`previous` pointers. Stable is read-only unless a caller explicitly
//! opts in, so canary work cannot replace what a person runs every day.

use mycelium_peer_protocol::ReleaseManifest;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::IsTerminal,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const STABLE: &str = "stable";
pub const CANARY: &str = "canary";
pub const MANIFESTS_ASSET: &str = "release-manifests.json";
pub const METADATA_ASSET: &str = "release-metadata.json";
pub const SUMS_ASSET: &str = "SHA256SUMS";
pub const SOURCE_FILE: &str = "release-source.json";
pub const ARTIFACT_NAME: &str = "mycelium";
const HEALTH_ARG: &str = "_self-check";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneChannel {
    Stable,
    Canary,
}

impl LaneChannel {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            STABLE => Ok(Self::Stable),
            CANARY => Ok(Self::Canary),
            other => Err(format!("unknown lane `{other}`; expected stable or canary")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => STABLE,
            Self::Canary => CANARY,
        }
    }

    pub fn profile_id(self) -> &'static str {
        match self {
            Self::Stable => "dev.fpl.mycelium.workspace.stable",
            Self::Canary => "dev.fpl.mycelium.workspace.canary",
        }
    }

    pub fn is_stable(self) -> bool {
        self == Self::Stable
    }
}

/// The release source a lane follows. This is intentionally the same shape as
/// `$MYCELIUM_HOME/release-source.json`, so `mycelium update fetch` can read a
/// lane home later without a translation layer.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LaneSource {
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub trusted_keys: Vec<String>,
    /// Optional target allow-list. Empty means this host's compatible targets.
    #[serde(default)]
    pub targets: Vec<String>,
}

impl LaneSource {
    pub fn validate(&self) -> Result<(), String> {
        if self.base.trim().is_empty() {
            return Err("lane source needs a release base".into());
        }
        if self.trusted_keys.is_empty() {
            return Err("lane source needs at least one pinned release key".into());
        }
        if self.channel != STABLE && self.channel != CANARY {
            return Err(format!(
                "lane source channel must be stable or canary, not `{}`",
                self.channel
            ));
        }
        for key in &self.trusted_keys {
            if key.len() != 64 || !key.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!(
                    "release key `{key}` is not a 64-character hex Ed25519 key"
                ));
            }
        }
        Ok(())
    }

    pub fn targets(&self) -> Vec<String> {
        if self.targets.is_empty() {
            mycelium_peer_protocol::local_compatible_targets()
        } else {
            self.targets.clone()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LaneProfile {
    pub schema: u32,
    pub profile_id: String,
    pub channel: String,
    pub app: String,
    pub root: String,
    pub home: String,
    pub cache: String,
    pub ingress: IngressProfile,
    pub shared_data: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IngressProfile {
    /// Only one lane owns the machine's public ingress. Canary is local-only
    /// until the ingress code itself becomes lane-aware.
    pub owner: String,
    pub public: bool,
    pub host: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LaneState {
    #[serde(default = "state_schema")]
    pub schema: u32,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub current_version: Option<String>,
    #[serde(default)]
    pub current_digest: Option<String>,
    #[serde(default)]
    pub current_release: Option<String>,
    #[serde(default)]
    pub previous_version: Option<String>,
    #[serde(default)]
    pub previous_digest: Option<String>,
    #[serde(default)]
    pub previous_release: Option<String>,
    #[serde(default)]
    pub staged_version: Option<String>,
    #[serde(default)]
    pub staged_digest: Option<String>,
    #[serde(default)]
    pub staged_at: Option<u64>,
    #[serde(default)]
    pub activation_state: String,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub last_attempt_at: Option<u64>,
    #[serde(default)]
    pub applied_at: Option<u64>,
}

fn state_schema() -> u32 {
    1
}

#[derive(Clone, Debug)]
pub struct LanePaths {
    pub root: PathBuf,
    pub lane: PathBuf,
    pub home: PathBuf,
    pub cache: PathBuf,
    pub releases: PathBuf,
    pub current: PathBuf,
    pub previous: PathBuf,
    pub profile_file: PathBuf,
    pub source_file: PathBuf,
    pub state_file: PathBuf,
    pub tests: PathBuf,
}

#[derive(Clone, Debug)]
pub struct CheckedRelease {
    pub manifest: ReleaseManifest,
    pub source: LaneSource,
    pub already_staged: bool,
}

#[derive(Clone, Debug)]
pub struct StagedRelease {
    pub manifest: ReleaseManifest,
    pub release_dir: PathBuf,
    pub binary: PathBuf,
}

#[derive(Clone, Debug)]
pub struct ApplyReceipt {
    pub version: String,
    pub digest: String,
    pub previous_version: Option<String>,
    pub previous_digest: Option<String>,
    pub release_dir: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestReceipt {
    pub schema: u32,
    pub channel: String,
    pub version: String,
    pub digest: String,
    pub result: String,
    pub checked_at: u64,
    pub health: String,
}

#[derive(Clone, Debug)]
pub struct LaneStatus {
    pub channel: LaneChannel,
    pub profile: Option<LaneProfile>,
    pub state: LaneState,
    pub installed_digest: Option<String>,
    pub installed_matches_state: bool,
    pub rollback_available: bool,
}

#[derive(Clone, Debug)]
pub struct LaneManager {
    root: PathBuf,
}

impl LaneManager {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn default_root() -> PathBuf {
        if let Ok(value) = env::var("MYCELIUM_WORKSPACE_LANES") {
            if !value.trim().is_empty() {
                return PathBuf::from(value);
            }
        }
        if cfg!(target_os = "macos") {
            if let Some(home) = env::var_os("HOME") {
                return PathBuf::from(home)
                    .join("Library/Application Support/Mycelium/WorkspaceLanes");
            }
        }
        if let Some(value) = env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(value).join("mycelium/workspace-lanes");
        }
        PathBuf::from(env::var_os("HOME").unwrap_or_else(|| ".".into()))
            .join(".local/share/mycelium/workspace-lanes")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn paths(&self, channel: LaneChannel) -> LanePaths {
        let lane = self.root.join("lanes").join(channel.as_str());
        LanePaths {
            root: self.root.clone(),
            lane: lane.clone(),
            home: lane.join("home"),
            cache: lane.join("cache"),
            releases: lane.join("releases"),
            current: lane.join("current"),
            previous: lane.join("previous"),
            profile_file: lane.join("profile.json"),
            source_file: lane.join("home").join(SOURCE_FILE),
            state_file: lane.join("state.json"),
            tests: lane.join("tests"),
        }
    }

    /// Create a lane without touching any other lane. Existing source and state
    /// are preserved unless `force` is set; identity is never copied from stable.
    pub fn init(
        &self,
        channel: LaneChannel,
        source: &LaneSource,
        force: bool,
    ) -> Result<LanePaths, String> {
        source.validate()?;
        let paths = self.paths(channel);
        for dir in [
            &paths.lane,
            &paths.home,
            &paths.cache,
            &paths.releases,
            &paths.tests,
        ] {
            fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            set_mode(dir, 0o700)?;
        }
        if force || !paths.source_file.is_file() {
            write_json(&paths.source_file, source)?;
            set_mode(&paths.source_file, 0o600)?;
        }
        if force || !paths.profile_file.is_file() {
            let profile = LaneProfile {
                schema: 1,
                profile_id: channel.profile_id().into(),
                channel: channel.as_str().into(),
                app: ARTIFACT_NAME.into(),
                root: paths.lane.to_string_lossy().into_owned(),
                home: paths.home.to_string_lossy().into_owned(),
                cache: paths.cache.to_string_lossy().into_owned(),
                ingress: IngressProfile {
                    owner: STABLE.into(),
                    public: false,
                    host: None,
                },
                shared_data: "none: lane credentials and mutable state are not shared".into(),
            };
            write_json(&paths.profile_file, &profile)?;
        }
        Ok(paths)
    }

    pub fn source(&self, channel: LaneChannel) -> Result<LaneSource, String> {
        let paths = self.paths(channel);
        let source: LaneSource = read_json(&paths.source_file)?;
        source.validate()?;
        if source.channel != channel.as_str() {
            return Err(format!(
                "{} lane source follows `{}`; refusing to cross channels",
                channel.as_str(),
                source.channel
            ));
        }
        Ok(source)
    }

    pub fn state(&self, channel: LaneChannel) -> LaneState {
        let paths = self.paths(channel);
        let mut state: LaneState = read_json(&paths.state_file).unwrap_or_default();
        if state.channel.is_empty() {
            state.channel = channel.as_str().into();
        }
        state
    }

    fn write_state(&self, channel: LaneChannel, state: &LaneState) -> Result<(), String> {
        let paths = self.paths(channel);
        fs::create_dir_all(&paths.lane)
            .map_err(|error| format!("{}: {error}", paths.lane.display()))?;
        write_json(&paths.state_file, state)?;
        set_mode(&paths.state_file, 0o600)
    }

    /// Select and verify the newest compatible signed release for the lane.
    pub fn check(&self, channel: LaneChannel) -> Result<CheckedRelease, String> {
        let source = self.source(channel)?;
        self.check_with_source(channel, &source)
    }

    pub fn check_with_source(
        &self,
        channel: LaneChannel,
        source: &LaneSource,
    ) -> Result<CheckedRelease, String> {
        source.validate()?;
        if source.channel != channel.as_str() {
            return Err(format!(
                "{} lane check was given a `{}` source",
                channel.as_str(),
                source.channel
            ));
        }
        let bytes = read_asset(&source.base, MANIFESTS_ASSET)?;
        let manifests = parse_manifests(&bytes)?;
        let manifest = select_verified(
            &manifests,
            channel.as_str(),
            &source.targets(),
            &source.trusted_keys,
        )?;
        let paths = self.paths(channel);
        let already_staged = release_dir_name(&manifest)
            .map(|name| paths.releases.join(name).join(ARTIFACT_NAME).is_file())
            .unwrap_or(false);
        Ok(CheckedRelease {
            manifest,
            source: source.clone(),
            already_staged,
        })
    }

    /// Download, verify, extract and stage the selected release into this lane's
    /// content-addressed release store. A partially written stage is never
    /// visible as a generation.
    pub fn stage(
        &self,
        channel: LaneChannel,
        checked: &CheckedRelease,
    ) -> Result<StagedRelease, String> {
        let paths = self.paths(channel);
        let manifest = &checked.manifest;
        let release_name = release_dir_name(manifest)?;
        let release_dir = paths.releases.join(&release_name);
        let binary = release_dir.join(ARTIFACT_NAME);
        if binary.is_file() {
            verify_file(manifest, &binary)?;
            self.record_staged(channel, manifest)?;
            return Ok(StagedRelease {
                manifest: manifest.clone(),
                release_dir,
                binary,
            });
        }
        let metadata = read_asset(&checked.source.base, METADATA_ASSET)?;
        let metadata: ReleaseMetadata = serde_json::from_slice(&metadata)
            .map_err(|error| format!("{METADATA_ASSET}: {error}"))?;
        let archive = metadata
            .targets
            .iter()
            .find(|entry| entry.target == manifest.target)
            .ok_or_else(|| format!("no archive for {} in {METADATA_ASSET}", manifest.target))?;
        if archive.sha256.is_empty() {
            return Err(format!(
                "{METADATA_ASSET} has no archive checksum for {}",
                manifest.target
            ));
        }
        let sums = read_asset(&checked.source.base, SUMS_ASSET)?;
        let sums = String::from_utf8(sums).map_err(|error| format!("{SUMS_ASSET}: {error}"))?;
        let beside = sums
            .lines()
            .find_map(|line| {
                let mut parts = line.split_whitespace();
                let digest = parts.next()?;
                let name = parts.next()?.trim_start_matches('*');
                (name == archive.archive).then_some(digest)
            })
            .ok_or_else(|| format!("{SUMS_ASSET} has no entry for {}", archive.archive))?;
        if beside != archive.sha256 {
            return Err(format!(
                "{METADATA_ASSET} and {SUMS_ASSET} disagree for {}",
                archive.archive
            ));
        }

        let download_dir = paths.cache.join("downloads");
        fs::create_dir_all(&download_dir)
            .map_err(|error| format!("{}: {error}", download_dir.display()))?;
        let archive_path = download_dir.join(&archive.archive);
        if !archive_path.is_file() {
            let temporary =
                download_dir.join(format!(".{}.{}.tmp", archive.archive, std::process::id()));
            fetch_asset(&checked.source.base, &archive.archive, &temporary)?;
            if let Err(error) = verify_digest(&temporary, &archive.sha256) {
                let _ = fs::remove_file(&temporary);
                return Err(format!("archive {}: {error}", archive.archive));
            }
            fs::rename(&temporary, &archive_path)
                .map_err(|error| format!("{}: {error}", archive_path.display()))?;
        }
        verify_digest(&archive_path, &archive.sha256)?;

        let scratch = paths
            .releases
            .join(format!(".stage-{}-{}", std::process::id(), unix_now()));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(&scratch).map_err(|error| format!("{}: {error}", scratch.display()))?;
        let extract = extract_archive(&archive_path, &scratch);
        if let Err(error) = extract {
            let _ = fs::remove_dir_all(&scratch);
            return Err(error);
        }
        let candidate = scratch.join(ARTIFACT_NAME);
        if !candidate.is_file() {
            let _ = fs::remove_dir_all(&scratch);
            return Err(format!(
                "{} does not contain {ARTIFACT_NAME}",
                archive.archive
            ));
        }
        if let Err(error) = verify_file(manifest, &candidate) {
            let _ = fs::remove_dir_all(&scratch);
            return Err(error);
        }
        write_json(&scratch.join("manifest.json"), manifest)?;
        write_json(&scratch.join("source.json"), &checked.source)?;
        write_json(
            &scratch.join("staged.json"),
            &serde_json::json!({"staged_at": unix_now(), "archive": archive.archive}),
        )?;
        set_mode(&candidate, 0o755)?;
        if release_dir.exists() {
            let _ = fs::remove_dir_all(&scratch);
        } else if let Err(error) = fs::rename(&scratch, &release_dir) {
            let _ = fs::remove_dir_all(&scratch);
            return Err(format!("{}: {error}", release_dir.display()));
        }
        self.record_staged(channel, manifest)?;
        Ok(StagedRelease {
            manifest: manifest.clone(),
            release_dir,
            binary,
        })
    }

    fn record_staged(
        &self,
        channel: LaneChannel,
        manifest: &ReleaseManifest,
    ) -> Result<(), String> {
        let mut state = self.state(channel);
        if state.staged_digest.as_deref() != Some(manifest.artifact_digest.as_str()) {
            state.staged_version = Some(manifest.version.clone());
            state.staged_digest = Some(manifest.artifact_digest.clone());
            state.staged_at = Some(unix_now());
            state.activation_state = "staged".into();
            state.last_error = None;
            self.write_state(channel, &state)?;
        }
        Ok(())
    }

    /// Install the staged generation for one lane. Stable requires an explicit
    /// opt-in; canary is the only lane in the normal dogfood path.
    pub fn apply(
        &self,
        channel: LaneChannel,
        allow_stable: bool,
        write: bool,
    ) -> Result<ApplyReceipt, String> {
        if !write {
            return Err("apply replaces the lane's current generation; pass --write".into());
        }
        if channel.is_stable() && !allow_stable {
            return Err("stable lane is read-only; promote from canary after tests and a founder release gate".into());
        }
        let mut state = self.state(channel);
        let digest = state
            .staged_digest
            .clone()
            .ok_or_else(|| format!("{} lane has no staged release", channel.as_str()))?;
        let version = state
            .staged_version
            .clone()
            .ok_or_else(|| format!("{} lane has no staged version", channel.as_str()))?;
        let release_name = format!("{version}-{}", &digest[..12.min(digest.len())]);
        let paths = self.paths(channel);
        let release_dir = paths.releases.join(&release_name);
        let candidate = release_dir.join(ARTIFACT_NAME);
        let manifest: ReleaseManifest = read_json(&release_dir.join("manifest.json"))?;
        manifest.verify()?;
        if manifest.artifact_digest != digest || manifest.version != version {
            return Err("staged manifest does not match the lane's staged state".into());
        }
        verify_file(&manifest, &candidate)?;
        if let Ok(current) = fs::read_link(&paths.current) {
            if current == release_dir {
                self.clear_staged(channel, &mut state, "active")?;
                return Ok(ApplyReceipt {
                    version,
                    digest,
                    previous_version: state.previous_version.clone(),
                    previous_digest: state.previous_digest.clone(),
                    release_dir,
                });
            }
        }

        let old_current = fs::read_link(&paths.current).ok();
        let old_state = self.state(channel);
        state.activation_state = "activating".into();
        state.last_attempt_at = Some(unix_now());
        state.last_error = None;
        self.write_state(channel, &state)?;

        if let Err(error) = health(&candidate, channel, &paths) {
            state.activation_state = "failed".into();
            state.last_error = Some(format!("candidate failed pre-activation health: {error}"));
            self.write_state(channel, &state)?;
            return Err(state.last_error.clone().unwrap_or_default());
        }
        if let Err(error) = switch_symlink(&paths.current, &release_dir) {
            state.activation_state = "failed".into();
            state.last_error = Some(error.clone());
            self.write_state(channel, &state)?;
            return Err(error);
        }
        if let Err(error) = health(&paths.current.join(ARTIFACT_NAME), channel, &paths) {
            if let Some(old) = &old_current {
                let _ = switch_symlink(&paths.current, old);
                let _ = health(&paths.current.join(ARTIFACT_NAME), channel, &paths);
            } else {
                let _ = fs::remove_file(&paths.current);
            }
            state.activation_state = "failed".into();
            state.last_error = Some(format!(
                "candidate failed post-activation health; previous generation restored: {error}"
            ));
            state.current_version = old_state.current_version;
            state.current_digest = old_state.current_digest;
            state.current_release = old_state.current_release;
            self.write_state(channel, &state)?;
            return Err(state.last_error.clone().unwrap_or_default());
        }

        if let Some(old) = &old_current {
            let _ = switch_symlink(&paths.previous, old);
        } else {
            let _ = fs::remove_file(&paths.previous);
        }
        state.previous_version = old_state.current_version;
        state.previous_digest = old_state.current_digest;
        state.previous_release = old_state.current_release;
        state.current_version = Some(version.clone());
        state.current_digest = Some(digest.clone());
        state.current_release = Some(release_name);
        self.clear_staged(channel, &mut state, "active")?;
        state.applied_at = Some(unix_now());
        self.write_state(channel, &state)?;
        Ok(ApplyReceipt {
            version,
            digest,
            previous_version: state.previous_version,
            previous_digest: state.previous_digest,
            release_dir,
        })
    }

    fn clear_staged(
        &self,
        channel: LaneChannel,
        state: &mut LaneState,
        activation: &str,
    ) -> Result<(), String> {
        state.activation_state = activation.into();
        state.last_error = None;
        state.staged_version = None;
        state.staged_digest = None;
        state.staged_at = None;
        self.write_state(channel, state)
    }

    /// Deliberately return this lane to the generation it ran before.
    pub fn rollback(&self, channel: LaneChannel, write: bool) -> Result<ApplyReceipt, String> {
        if !write {
            return Err("rollback replaces the lane's current generation; pass --write".into());
        }
        let paths = self.paths(channel);
        let previous = fs::read_link(&paths.previous)
            .map_err(|_| format!("{} lane has no previous generation", channel.as_str()))?;
        let manifest: ReleaseManifest = read_json(&previous.join("manifest.json"))?;
        manifest.verify()?;
        verify_file(&manifest, &previous.join(ARTIFACT_NAME))?;
        let old_current = fs::read_link(&paths.current).ok();
        let state = self.state(channel);
        health(&previous.join(ARTIFACT_NAME), channel, &paths)?;
        switch_symlink(&paths.current, &previous)?;
        if let Err(error) = health(&paths.current.join(ARTIFACT_NAME), channel, &paths) {
            if let Some(old) = &old_current {
                let _ = switch_symlink(&paths.current, old);
                let _ = health(&paths.current.join(ARTIFACT_NAME), channel, &paths);
            }
            let mut failed = state;
            failed.activation_state = "rollback-failed".into();
            failed.last_error = Some(format!("previous generation failed health: {error}"));
            self.write_state(channel, &failed)?;
            return Err(failed.last_error.unwrap_or_default());
        }
        if let Some(old) = &old_current {
            let _ = switch_symlink(&paths.previous, old);
        } else {
            let _ = fs::remove_file(&paths.previous);
        }
        let mut next = state;
        next.previous_version = next.current_version;
        next.previous_digest = next.current_digest;
        next.previous_release = next.current_release;
        next.current_version = Some(manifest.version.clone());
        next.current_digest = Some(manifest.artifact_digest.clone());
        next.current_release = previous
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        next.activation_state = "rolled_back".into();
        next.last_error = None;
        next.applied_at = Some(unix_now());
        self.write_state(channel, &next)?;
        Ok(ApplyReceipt {
            version: manifest.version,
            digest: manifest.artifact_digest,
            previous_version: next.previous_version,
            previous_digest: next.previous_digest,
            release_dir: previous,
        })
    }

    /// Record a real health test for the active generation. Promotion consumes
    /// this receipt; it is never inferred from a successful download.
    pub fn test(&self, channel: LaneChannel) -> Result<TestReceipt, String> {
        let paths = self.paths(channel);
        let state = self.state(channel);
        let version = state
            .current_version
            .clone()
            .ok_or_else(|| format!("{} lane has no active generation", channel.as_str()))?;
        let digest = state
            .current_digest
            .clone()
            .ok_or_else(|| format!("{} lane has no active digest", channel.as_str()))?;
        let output = health_output(&paths.current.join(ARTIFACT_NAME), channel, &paths)?;
        let receipt = TestReceipt {
            schema: 1,
            channel: channel.as_str().into(),
            version,
            digest: digest.clone(),
            result: "pass".into(),
            checked_at: unix_now(),
            health: output,
        };
        fs::create_dir_all(&paths.tests)
            .map_err(|error| format!("{}: {error}", paths.tests.display()))?;
        write_json(&paths.tests.join(format!("{digest}.json")), &receipt)?;
        Ok(receipt)
    }

    pub fn test_receipt(&self, channel: LaneChannel, digest: &str) -> Option<TestReceipt> {
        read_json(&self.paths(channel).tests.join(format!("{digest}.json"))).ok()
    }

    /// A promotion is eligible only when canary has a passing test receipt for
    /// exactly this digest and the release owner has published a stable-channel
    /// manifest for the same bytes. Stable is not modified by this check.
    pub fn promotion_eligibility(
        &self,
        stable_source: &LaneSource,
    ) -> Result<ReleaseManifest, String> {
        stable_source.validate()?;
        if stable_source.channel != STABLE {
            return Err("promotion needs a stable-channel release source".into());
        }
        let canary = self.state(LaneChannel::Canary);
        let digest = canary
            .current_digest
            .clone()
            .ok_or_else(|| "canary has no active generation to promote".to_string())?;
        let receipt = self
            .test_receipt(LaneChannel::Canary, &digest)
            .ok_or_else(|| format!("canary digest {digest} has no passing test receipt"))?;
        if receipt.result != "pass" {
            return Err(format!("canary digest {digest} has not passed its test"));
        }
        let bytes = read_asset(&stable_source.base, MANIFESTS_ASSET)?;
        let manifests = parse_manifests(&bytes)?;
        let stable = select_verified(
            &manifests,
            STABLE,
            &stable_source.targets(),
            &stable_source.trusted_keys,
        )?;
        if stable.artifact_digest != digest {
            return Err(format!(
                "stable manifest names {}, not the tested canary digest {digest}",
                stable.artifact_digest
            ));
        }
        Ok(stable)
    }

    pub fn status(&self, channel: LaneChannel) -> Result<LaneStatus, String> {
        let paths = self.paths(channel);
        let profile: Option<LaneProfile> = read_json(&paths.profile_file).ok();
        let state = self.state(channel);
        let installed = installed_digest(&paths.current.join(ARTIFACT_NAME));
        let rollback_available = fs::read_link(&paths.previous)
            .ok()
            .map(|path| path.join(ARTIFACT_NAME).is_file())
            .unwrap_or(false);
        Ok(LaneStatus {
            channel,
            profile,
            installed_matches_state: installed.is_some() && installed == state.current_digest,
            installed_digest: installed,
            rollback_available,
            state,
        })
    }

    /// Launch the active generation with a distinct home, channel and cache.
    /// The lane never inherits stable's node identity or credentials.
    pub fn launch(&self, channel: LaneChannel, args: &[String]) -> Result<i32, String> {
        let paths = self.paths(channel);
        let binary = paths.current.join(ARTIFACT_NAME);
        if !binary.is_file() {
            return Err(format!(
                "{} lane has no active generation",
                channel.as_str()
            ));
        }
        let mut command = Command::new(&binary);
        command.args(args);
        configure_env(&mut command, channel, &paths);
        let status = command
            .status()
            .map_err(|error| format!("launch {}: {error}", binary.display()))?;
        Ok(status.code().unwrap_or(1))
    }
}

fn configure_env(command: &mut Command, channel: LaneChannel, paths: &LanePaths) {
    command
        .env("MYCELIUM_HOME", &paths.home)
        .env("MYCELIUM_CHANNEL", channel.as_str())
        .env("MYCELIUM_WORKSPACE_LANE", channel.as_str())
        .env("MYCELIUM_PROFILE", channel.profile_id())
        .env("XDG_CACHE_HOME", &paths.cache);
}

fn health(binary: &Path, channel: LaneChannel, paths: &LanePaths) -> Result<(), String> {
    health_output(binary, channel, paths).map(|_| ())
}

fn health_output(binary: &Path, channel: LaneChannel, paths: &LanePaths) -> Result<String, String> {
    let mut command = Command::new(binary);
    command
        .arg(HEALTH_ARG)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_env(&mut command, channel, paths);
    let mut child = command
        .spawn()
        .map_err(|error| format!("health {}: {error}", binary.display()))?;
    let deadline = SystemTime::now() + Duration::from_secs(20);
    loop {
        match child
            .try_wait()
            .map_err(|error| format!("health: {error}"))?
        {
            Some(status) => {
                let output = child
                    .wait_with_output()
                    .map_err(|error| format!("health: {error}"))?;
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                if !status.success() {
                    return Err(format!(
                        "{} exited {}{}",
                        binary.display(),
                        status.code().unwrap_or(-1),
                        if stderr.is_empty() {
                            String::new()
                        } else {
                            format!(": {stderr}")
                        }
                    ));
                }
                return Ok(if stdout.is_empty() { stderr } else { stdout });
            }
            None if SystemTime::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} did not answer within 20s", binary.display()));
            }
            None => thread::sleep(Duration::from_millis(25)),
        }
    }
}

fn switch_symlink(link: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let temporary = link.with_extension(format!("tmp-{}", std::process::id()));
    let _ = fs::remove_file(&temporary);
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, &temporary)
        .map_err(|error| format!("{}: {error}", temporary.display()))?;
    #[cfg(not(unix))]
    return Err("atomic lane switching is Unix-only".into());
    fs::rename(&temporary, link).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!("{}: {error}", link.display())
    })
}

fn release_dir_name(manifest: &ReleaseManifest) -> Result<String, String> {
    if manifest.artifact_digest.len() < 12 {
        return Err("release digest is too short".into());
    }
    Ok(format!(
        "{}-{}",
        manifest.version,
        &manifest.artifact_digest[..12]
    ))
}

fn verify_file(manifest: &ReleaseManifest, path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() as u64 != manifest.artifact_size {
        return Err(format!(
            "{} has {} bytes, signed manifest says {}",
            path.display(),
            bytes.len(),
            manifest.artifact_size
        ));
    }
    let digest = mycelium_peer_protocol::sha256_hex(&bytes);
    if digest != manifest.artifact_digest {
        return Err(format!(
            "{} digest {digest} is not the signed digest {}",
            path.display(),
            manifest.artifact_digest
        ));
    }
    Ok(())
}

fn verify_digest(path: &Path, expected: &str) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let digest = mycelium_peer_protocol::sha256_hex(&bytes);
    if digest != expected {
        return Err(format!(
            "{} digest {digest} does not match {expected}",
            path.display()
        ));
    }
    Ok(())
}

fn installed_digest(binary: &Path) -> Option<String> {
    fs::read(binary)
        .ok()
        .map(|bytes| mycelium_peer_protocol::sha256_hex(&bytes))
}

pub fn parse_manifests(bytes: &[u8]) -> Result<Vec<ReleaseManifest>, String> {
    match serde_json::from_slice::<Vec<ReleaseManifest>>(bytes) {
        Ok(manifests) => Ok(manifests),
        Err(array_error) => serde_json::from_slice::<ReleaseManifest>(bytes)
            .map(|manifest| vec![manifest])
            .map_err(|_| format!("{MANIFESTS_ASSET}: {array_error}")),
    }
}

/// Verify before selecting: an invalid or untrusted manifest is never a
/// candidate, even when its version is highest.
pub fn select_verified(
    manifests: &[ReleaseManifest],
    channel: &str,
    targets: &[String],
    trusted: &[String],
) -> Result<ReleaseManifest, String> {
    if trusted.is_empty() {
        return Err("no trusted release keys; a lane source must pin at least one".into());
    }
    let mut best: Option<(ReleaseManifest, semver::Version, usize)> = None;
    let mut rejected = 0usize;
    for manifest in manifests
        .iter()
        .filter(|manifest| manifest.channel == channel)
    {
        let Some(rank) = targets.iter().position(|target| target == &manifest.target) else {
            continue;
        };
        let Ok(version) = semver::Version::parse(&manifest.version) else {
            continue;
        };
        let trusted_signer = trusted
            .iter()
            .any(|key| key.eq_ignore_ascii_case(&manifest.signer));
        if !trusted_signer || manifest.verify().is_err() {
            rejected += 1;
            continue;
        }
        let better = match &best {
            None => true,
            Some((_, current, current_rank)) => {
                version > *current || (version == *current && rank < *current_rank)
            }
        };
        if better {
            best = Some((manifest.clone(), version, rank));
        }
    }
    match best {
        Some((manifest, _, _)) => Ok(manifest),
        None if rejected > 0 => Err(format!(
            "{rejected} release manifest(s) on channel {channel} failed signature or trust"
        )),
        None => Err(format!(
            "no verified release on channel {channel} for {targets:?}"
        )),
    }
}

#[derive(Debug, Deserialize)]
struct ReleaseMetadata {
    #[serde(default)]
    targets: Vec<MetadataTarget>,
}

#[derive(Debug, Deserialize)]
struct MetadataTarget {
    target: String,
    archive: String,
    #[serde(default)]
    sha256: String,
}

fn read_asset(base: &str, name: &str) -> Result<Vec<u8>, String> {
    let location = asset_location(base, name);
    if let Some(path) = local_path(&location) {
        return fs::read(&path).map_err(|error| format!("{}: {error}", path.display()));
    }
    let output = Command::new("curl")
        .args(["-fsSL", "--retry", "2", &location])
        .output()
        .map_err(|error| format!("curl: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "could not fetch {location}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn fetch_asset(base: &str, name: &str, destination: &Path) -> Result<(), String> {
    let location = asset_location(base, name);
    if let Some(path) = local_path(&location) {
        fs::copy(&path, destination)
            .map(|_| ())
            .map_err(|error| format!("{}: {error}", path.display()))
    } else {
        eprintln!("  downloading {location}");
        let mut command = Command::new("curl");
        command
            .args(["-fL", "--retry", "2", "-o"])
            .arg(destination)
            .arg(&location);
        if std::io::stderr().is_terminal() {
            command.arg("--progress-bar");
        }
        let status = command.status().map_err(|error| format!("curl: {error}"))?;
        if !status.success() {
            let _ = fs::remove_file(destination);
            return Err(format!("could not download {location}"));
        }
        Ok(())
    }
}

fn asset_location(base: &str, name: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), name)
}

fn local_path(location: &str) -> Option<PathBuf> {
    if let Some(rest) = location.strip_prefix("file://") {
        return Some(PathBuf::from(rest));
    }
    if !location.contains("://") {
        return Some(PathBuf::from(location));
    }
    None
}

fn extract_archive(archive: &Path, destination: &Path) -> Result<(), String> {
    let status = Command::new("tar")
        .args(["-xzf"])
        .arg(archive)
        .arg("-C")
        .arg(destination)
        .status()
        .map_err(|error| format!("tar: {error}"))?;
    if !status.success() {
        return Err(format!("tar could not unpack {}", archive.display()));
    }
    Ok(())
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&temporary, bytes).map_err(|error| format!("{}: {error}", temporary.display()))?;
    fs::rename(&temporary, path).map_err(|error| format!("{}: {error}", path.display()))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
}

fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|error| format!("{}: {error}", path.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

/// Read a small JSON map from a promotion gate file. The signature authority is
/// still the stable-channel `ReleaseManifest`; this file names the humans and
/// the exact digest they approved so a release log can be audited.
pub fn read_gate(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let raw: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut gate = BTreeMap::new();
    for (key, value) in raw {
        let value = match value {
            serde_json::Value::String(value) => value,
            other => other.to_string(),
        };
        gate.insert(key, value);
    }
    Ok(gate)
}

/// Arguments passed to a launched lane are not parsed here. This keeps the
/// launcher from becoming a second CLI with its own opinion about flags.
pub fn remainder_args(args: &[String]) -> Vec<String> {
    if let Some(index) = args.iter().position(|arg| arg == "--") {
        args[index + 1..].to_vec()
    } else {
        Vec::new()
    }
}

/// Convenience for the command line: the binary name a user invokes.
pub fn program_name() -> OsString {
    env::args_os()
        .next()
        .and_then(|arg| {
            PathBuf::from(arg)
                .file_name()
                .map(|name| name.to_os_string())
        })
        .unwrap_or_else(|| OsString::from("mycelium-workspace"))
}
