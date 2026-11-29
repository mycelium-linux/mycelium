//! `mycelium-workspace`: a small launcher/update client for signed release lanes.
//!
//! It is intentionally a separate binary: the daemon's update path changes
//! system services, while a lane is a side-by-side workspace profile. Both use
//! the same signed `ReleaseManifest` contract.

use mycelium_workspace_lane::{
    read_gate, remainder_args, LaneChannel, LaneManager, LaneSource, CANARY, STABLE,
};
use std::process::ExitCode;

const USAGE: &str = "\
mycelium-workspace — signed stable/canary workspace lanes

usage:
  mycelium-workspace [--root DIR] init --channel stable|canary --base URL|DIR
      --key HEX... [--target TRIPLE...] [--force]
  mycelium-workspace [--root DIR] status [--channel stable|canary] [--json]
  mycelium-workspace [--root DIR] check [--channel stable|canary] [--json]
  mycelium-workspace [--root DIR] stage [--channel stable|canary] [--json]
  mycelium-workspace [--root DIR] apply [--channel stable|canary] --write [--allow-stable] [--json]
  mycelium-workspace [--root DIR] update [--channel stable|canary] --write [--allow-stable]
  mycelium-workspace [--root DIR] rollback [--channel stable|canary] --write [--json]
  mycelium-workspace [--root DIR] test [--channel stable|canary] [--json]
  mycelium-workspace [--root DIR] launch [--channel stable|canary] [-- ARGS...]
  mycelium-workspace [--root DIR] promote --stable-base URL|DIR --stable-key HEX...
      [--stable-target TRIPLE...] [--gate FILE] [--write --allow-stable]
  mycelium-workspace [--root DIR] doctor
  mycelium-workspace _self-check

Lanes own separate profiles, homes, caches, release generations and
current/previous pointers. Stable is read-only unless --allow-stable is passed.
The default root is $MYCELIUM_WORKSPACE_LANES or the platform data directory.
";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("mycelium-workspace: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    let mut index = 0;
    let mut root = LaneManager::default_root();
    while index < args.len() {
        if args[index] == "--root" {
            let value = args.get(index + 1).ok_or("--root needs a directory")?;
            root = value.into();
            index += 2;
        } else {
            break;
        }
    }
    let manager = LaneManager::new(root);
    let command = args.get(index).ok_or("missing command")?.as_str();
    let rest = &args[index + 1..];
    match command {
        "_self-check" => {
            println!(
                "mycelium-workspace {} lanes=signed-stable-canary",
                env!("CARGO_PKG_VERSION")
            );
            Ok(ExitCode::SUCCESS)
        }
        "init" => command_init(&manager, rest),
        "status" => command_status(&manager, rest),
        "check" => command_check(&manager, rest),
        "stage" => command_stage(&manager, rest),
        "apply" => command_apply(&manager, rest),
        "update" => command_update(&manager, rest),
        "rollback" => command_rollback(&manager, rest),
        "test" => command_test(&manager, rest),
        "launch" => command_launch(&manager, rest),
        "promote" => command_promote(&manager, rest),
        "doctor" => command_doctor(&manager, rest),
        other => Err(format!("unknown command `{other}`; try --help")),
    }
}

fn command_init(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channel = channel_arg(args)?;
    let base = value(args, "--base").ok_or("init needs --base")?;
    let keys = repeated(args, "--key");
    let keys = if keys.is_empty() {
        std::env::var("MYCELIUM_RELEASE_KEYS")
            .unwrap_or_default()
            .split([',', ' '])
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        keys
    };
    let source = LaneSource {
        base,
        channel: channel.as_str().into(),
        trusted_keys: keys,
        targets: repeated(args, "--target"),
    };
    let paths = manager.init(channel, &source, has(args, "--force"))?;
    println!(
        "initialized {} lane at {} (profile {}, home {}, cache {})",
        channel.as_str(),
        paths.lane.display(),
        channel.profile_id(),
        paths.home.display(),
        paths.cache.display()
    );
    Ok(ExitCode::SUCCESS)
}

fn command_status(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channels = if let Ok(channel) = channel_arg(args) {
        vec![channel]
    } else {
        vec![LaneChannel::Stable, LaneChannel::Canary]
    };
    let statuses: Vec<_> = channels
        .iter()
        .map(|channel| manager.status(*channel))
        .collect::<Result<_, _>>()?;
    if has(args, "--json") {
        let values: Vec<_> = statuses
            .iter()
            .map(|status| {
                serde_json::json!({
                    "channel": status.channel.as_str(),
                    "profile_id": status.profile.as_ref().map(|profile| profile.profile_id.clone()),
                    "home": status.profile.as_ref().map(|profile| profile.home.clone()),
                    "cache": status.profile.as_ref().map(|profile| profile.cache.clone()),
                    "current_version": status.state.current_version,
                    "current_digest": status.state.current_digest,
                    "installed_digest": status.installed_digest,
                    "installed_matches_state": status.installed_matches_state,
                    "previous_version": status.state.previous_version,
                    "previous_digest": status.state.previous_digest,
                    "rollback_available": status.rollback_available,
                    "staged_version": status.state.staged_version,
                    "staged_digest": status.state.staged_digest,
                    "activation_state": status.state.activation_state,
                    "last_error": status.state.last_error,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&values).map_err(|error| error.to_string())?
        );
    } else {
        for status in statuses {
            println!(
                "{}: current={} digest={} previous={} rollback={} state={} staged={}",
                status.channel.as_str(),
                status.state.current_version.as_deref().unwrap_or("none"),
                short(status.installed_digest.as_deref()),
                status.state.previous_version.as_deref().unwrap_or("none"),
                if status.rollback_available {
                    "available"
                } else {
                    "none"
                },
                if status.state.activation_state.is_empty() {
                    "uninitialized"
                } else {
                    status.state.activation_state.as_str()
                },
                status.state.staged_version.as_deref().unwrap_or("none"),
            );
            if let Some(error) = status.state.last_error {
                println!("  last-error: {error}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn command_check(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channel = channel_arg(args)?;
    let checked = manager.check(channel)?;
    if has(args, "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "channel": channel.as_str(),
                "manifest": checked.manifest,
                "already_staged": checked.already_staged,
            }))
            .map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "{}: {} {} artifact={} signer={}… staged={}",
            channel.as_str(),
            checked.manifest.version,
            checked.manifest.target,
            if checked.already_staged {
                "ready"
            } else {
                "not-staged"
            },
            &checked.manifest.signer[..12.min(checked.manifest.signer.len())],
            checked.already_staged
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn command_stage(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channel = channel_arg(args)?;
    let checked = manager.check(channel)?;
    let staged = manager.stage(channel, &checked)?;
    if has(args, "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "channel": channel.as_str(),
                "manifest": staged.manifest,
                "release_dir": staged.release_dir,
                "binary": staged.binary,
            }))
            .map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "staged {} {} in {}",
            channel.as_str(),
            staged.manifest.version,
            staged.release_dir.display()
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn command_apply(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channel = channel_arg(args)?;
    let receipt = manager.apply(channel, has(args, "--allow-stable"), has(args, "--write"))?;
    print_apply(channel, &receipt, has(args, "--json"))
}

fn command_update(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channel = channel_arg(args)?;
    println!("{}: checking signed release", channel.as_str());
    let checked = manager.check(channel)?;
    println!(
        "{}: verified {} (signer {}…)",
        channel.as_str(),
        checked.manifest.version,
        &checked.manifest.signer[..12.min(checked.manifest.signer.len())]
    );
    println!("{}: staging", channel.as_str());
    let staged = manager.stage(channel, &checked)?;
    println!(
        "{}: staged {}",
        channel.as_str(),
        staged.release_dir.display()
    );
    let receipt = manager.apply(channel, has(args, "--allow-stable"), has(args, "--write"))?;
    print_apply(channel, &receipt, has(args, "--json"))
}

fn command_rollback(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channel = channel_arg(args)?;
    let receipt = manager.rollback(channel, has(args, "--write"))?;
    print_apply(channel, &receipt, has(args, "--json"))
}

fn print_apply(
    channel: LaneChannel,
    receipt: &mycelium_workspace_lane::ApplyReceipt,
    json: bool,
) -> Result<ExitCode, String> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "channel": channel.as_str(),
                "version": receipt.version,
                "digest": receipt.digest,
                "previous_version": receipt.previous_version,
                "previous_digest": receipt.previous_digest,
                "release_dir": receipt.release_dir,
            }))
            .map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "{}: active {} ({}) release={}",
            channel.as_str(),
            receipt.version,
            short(Some(&receipt.digest)),
            receipt.release_dir.display()
        );
        if let Some(previous) = &receipt.previous_version {
            println!(
                "  previous: {} ({})",
                previous,
                short(receipt.previous_digest.as_deref())
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn command_test(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channel = channel_arg(args)?;
    let receipt = manager.test(channel)?;
    if has(args, "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&receipt).map_err(|error| error.to_string())?
        );
    } else {
        println!(
            "{}: test {} for {} ({}): {}",
            channel.as_str(),
            receipt.result,
            receipt.version,
            short(Some(&receipt.digest)),
            receipt.health
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn command_launch(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let channel = channel_arg(args)?;
    let code = manager.launch(channel, &remainder_args(args))?;
    Ok(ExitCode::from(code.clamp(0, 255) as u8))
}

fn command_promote(manager: &LaneManager, args: &[String]) -> Result<ExitCode, String> {
    let base = value(args, "--stable-base").ok_or("promote needs --stable-base")?;
    let keys = repeated(args, "--stable-key");
    if keys.is_empty() {
        return Err("promote needs at least one --stable-key".into());
    }
    let stable_source = LaneSource {
        base,
        channel: STABLE.into(),
        trusted_keys: keys,
        targets: repeated(args, "--stable-target"),
    };
    let manifest = manager.promotion_eligibility(&stable_source)?;
    let canary = manager.status(LaneChannel::Canary)?;
    let digest = canary
        .state
        .current_digest
        .as_deref()
        .ok_or("canary has no active digest")?;
    if let Some(gate_path) = value(args, "--gate") {
        let gate = read_gate(std::path::Path::new(&gate_path))?;
        if gate.get("artifact_digest").map(String::as_str) != Some(digest) {
            return Err(format!(
                "promotion gate does not name canary digest {digest}"
            ));
        }
        if gate
            .get("approved_by")
            .map(String::as_str)
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            return Err("promotion gate has no approved_by".into());
        }
        println!("gate: approved by {}", gate["approved_by"]);
    } else if has(args, "--write") {
        return Err("promote --write needs --gate FILE naming the founder approval".into());
    }
    if !has(args, "--write") {
        println!(
            "eligible: canary {} ({}) has a passing test; stable manifest names the same bytes",
            manifest.version,
            short(Some(&manifest.artifact_digest))
        );
        println!("no change: pass --write --allow-stable with a founder gate to promote");
        return Ok(ExitCode::SUCCESS);
    }
    if !has(args, "--allow-stable") {
        return Err("promote --write also needs --allow-stable".into());
    }
    manager.init(LaneChannel::Stable, &stable_source, false)?;
    let checked = manager.check_with_source(LaneChannel::Stable, &stable_source)?;
    manager.stage(LaneChannel::Stable, &checked)?;
    let receipt = manager.apply(LaneChannel::Stable, true, true)?;
    print_apply(LaneChannel::Stable, &receipt, has(args, "--json"))
}

fn command_doctor(manager: &LaneManager, _args: &[String]) -> Result<ExitCode, String> {
    let mut failed = false;
    for channel in [LaneChannel::Stable, LaneChannel::Canary] {
        match manager.status(channel) {
            Ok(status) => {
                let source = manager.source(channel);
                println!(
                    "{}: profile={} source={} current={} digest-ok={} rollback={}",
                    channel.as_str(),
                    status.profile.is_some(),
                    source.is_ok(),
                    status.state.current_version.as_deref().unwrap_or("none"),
                    status.installed_matches_state,
                    status.rollback_available
                );
                if source.is_err()
                    || (status.state.current_digest.is_some() && !status.installed_matches_state)
                {
                    failed = true;
                }
            }
            Err(error) => {
                println!("{}: {error}", channel.as_str());
                failed = true;
            }
        }
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn channel_arg(args: &[String]) -> Result<LaneChannel, String> {
    LaneChannel::parse(value(args, "--channel").as_deref().unwrap_or(CANARY))
}

fn value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

fn repeated(args: &[String], name: &str) -> Vec<String> {
    args.iter()
        .enumerate()
        .filter_map(|(index, arg)| {
            (arg == name)
                .then(|| args.get(index + 1).cloned())
                .flatten()
        })
        .collect()
}

fn has(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

fn short(digest: Option<&str>) -> String {
    digest
        .map(|value| format!("{}…", &value[..12.min(value.len())]))
        .unwrap_or_else(|| "none".into())
}
