//! Local provider lifecycle commands.
//!
//! These commands use the canonical `mycelium-core` provider contract and the
//! existing scoped credential broker. They never read a raw provider token from
//! argv or write one to disk: `--credential-ref` is resolved at use time.

use mycelium_core::{
    CloudflareReadOnlyAdapter, HttpRequest, HttpResponse, HttpTransport,
    PalisadeRouteReceiverAdapter, ProviderAdapter, ProviderApplyResult, ProviderApproval,
    ProviderAuthorization, ProviderError, ProviderPlan, ProviderPlanner, ProviderResourceSpec,
    ProviderRisk,
};
use myceliumd::client::ClientError;

struct Options {
    adapter: String,
    endpoint: String,
    credential_ref: String,
    purpose: String,
    state: String,
    account: String,
    project: String,
    source_name: String,
    zones: Vec<String>,
    desired: Option<String>,
    auth: Option<String>,
    plan: Option<String>,
    approval: Option<String>,
    risk: ProviderRisk,
    json: bool,
    write: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, ClientError> {
        let mut options = Self {
            adapter: String::new(),
            endpoint: String::new(),
            credential_ref: String::new(),
            purpose: "mycelium.ingress".into(),
            state: String::new(),
            account: String::new(),
            project: "sites".into(),
            source_name: "native".into(),
            zones: Vec::new(),
            desired: None,
            auth: None,
            plan: None,
            approval: None,
            risk: ProviderRisk::Fluid,
            json: false,
            write: false,
        };
        let mut index = 0;
        while index < args.len() {
            let key = args[index].as_str();
            let take = |index: &mut usize| -> Result<String, ClientError> {
                *index += 1;
                args.get(*index)
                    .cloned()
                    .ok_or_else(|| err_usage(&format!("{key} needs a value")))
            };
            match key {
                "--adapter" => options.adapter = take(&mut index)?,
                "--endpoint" => options.endpoint = take(&mut index)?,
                "--credential-ref" => options.credential_ref = take(&mut index)?,
                "--purpose" => options.purpose = take(&mut index)?,
                "--state" => options.state = take(&mut index)?,
                "--account" => options.account = take(&mut index)?,
                "--project" => options.project = take(&mut index)?,
                "--source-name" => options.source_name = take(&mut index)?,
                "--zones" => {
                    options.zones = take(&mut index)?
                        .split(',')
                        .map(str::trim)
                        .filter(|zone| !zone.is_empty())
                        .map(str::to_owned)
                        .collect()
                }
                "--desired" => options.desired = Some(take(&mut index)?),
                "--auth" => options.auth = Some(take(&mut index)?),
                "--plan" => options.plan = Some(take(&mut index)?),
                "--approval" => options.approval = Some(take(&mut index)?),
                "--risk" => {
                    options.risk = match take(&mut index)?.as_str() {
                        "strict" => ProviderRisk::Strict,
                        "fluid" => ProviderRisk::Fluid,
                        other => return Err(err_usage(&format!("unknown risk `{other}`"))),
                    }
                }
                "--json" => options.json = true,
                "--write" => options.write = true,
                other => return Err(err_usage(&format!("unknown provider option `{other}`"))),
            }
            index += 1;
        }
        if options.adapter.is_empty() {
            return Err(err_usage("provider needs --adapter palisade|cloudflare"));
        }
        if options.endpoint.is_empty() {
            options.endpoint = match options.adapter.as_str() {
                "cloudflare" => "https://api.cloudflare.com/client/v4".into(),
                _ => return Err(err_usage("palisade provider needs --endpoint")),
            };
        }
        if options.account.is_empty() {
            return Err(err_usage("provider needs --account"));
        }
        if options.credential_ref.is_empty() {
            return Err(err_usage("provider needs --credential-ref"));
        }
        Ok(options)
    }
}

pub fn command(args: &[String]) -> Result<Vec<String>, ClientError> {
    match args.first().map(String::as_str) {
        Some("observe" | "plan" | "apply") => {
            let options = Options::parse(&args[1..])?;
            match args[0].as_str() {
                "observe" => observe(options),
                "plan" => plan(options),
                "apply" => apply(options),
                _ => unreachable!(),
            }
        }
        Some("help" | "--help" | "-h") | None => Ok(vec![
            "usage: mycelium provider observe|plan|apply --adapter palisade|cloudflare ...".into(),
            "  --endpoint URL --credential-ref REF [--purpose PURPOSE] --account ID".into(),
            "  palisade: --state PATH [--project PROJECT] [--source-name native]".into(),
            "  cloudflare: --zones ZONE[,ZONE] (read-only observe)".into(),
            "  plan: --desired FILE --auth FILE [--risk strict|fluid] [--json]".into(),
            "  apply: --plan FILE --approval FILE --auth FILE --write [--json]".into(),
        ]),
        Some(other) => Err(err_usage(&format!("unknown provider command `{other}`"))),
    }
}

fn observe(options: Options) -> Result<Vec<String>, ClientError> {
    let adapter = build_adapter(&options)?;
    let observed = adapter.observe().map_err(provider_error)?;
    if options.json {
        Ok(vec![serde_json::to_string(&observed).map_err(protocol)?])
    } else {
        Ok(vec![format!(
            "observed {} resources at {} (revision {})",
            observed.resources.len(),
            observed.provider_account,
            observed.revision
        )])
    }
}

fn plan(options: Options) -> Result<Vec<String>, ClientError> {
    let desired: Vec<ProviderResourceSpec> = read_json(
        options
            .desired
            .as_deref()
            .ok_or_else(|| err_usage("provider plan needs --desired"))?,
    )?;
    let auth: ProviderAuthorization = read_json(
        options
            .auth
            .as_deref()
            .ok_or_else(|| err_usage("provider plan needs --auth"))?,
    )?;
    let adapter = build_adapter(&options)?;
    let observed = adapter.observe().map_err(provider_error)?;
    let plan = ProviderPlanner::new(options.account.clone(), options.risk)
        .plan(&desired, &observed, &auth)
        .map_err(provider_error)?;
    if options.json {
        Ok(vec![serde_json::to_string(&plan).map_err(protocol)?])
    } else {
        Ok(vec![format!(
            "plan {}: {} operation(s), destructive={}, risk={:?}",
            plan.plan_digest,
            plan.operations.len(),
            plan.destructive,
            plan.risk
        )])
    }
}

fn apply(options: Options) -> Result<Vec<String>, ClientError> {
    if !options.write {
        return Err(err_usage("provider apply requires --write"));
    }
    let plan: ProviderPlan = read_json(
        options
            .plan
            .as_deref()
            .ok_or_else(|| err_usage("provider apply needs --plan"))?,
    )?;
    let approval: ProviderApproval = read_json(
        options
            .approval
            .as_deref()
            .ok_or_else(|| err_usage("provider apply needs --approval"))?,
    )?;
    let auth: ProviderAuthorization = read_json(
        options
            .auth
            .as_deref()
            .ok_or_else(|| err_usage("provider apply needs --auth"))?,
    )?;
    let mut adapter = build_adapter(&options)?;
    let result: ProviderApplyResult =
        mycelium_core::ProviderApplier::apply(&plan, &approval, &auth, &mut adapter)
            .map_err(provider_error)?;
    if options.json {
        Ok(vec![serde_json::to_string(&result).map_err(protocol)?])
    } else {
        Ok(vec![format!(
            "{}: plan {} ({} applied)",
            result.status,
            result.plan_digest,
            result.applied.len()
        )])
    }
}

enum AnyAdapter {
    Palisade(PalisadeRouteReceiverAdapter<ReqwestTransport>),
    Cloudflare(CloudflareReadOnlyAdapter<ReqwestTransport>),
}

impl ProviderAdapter for AnyAdapter {
    fn account(&self) -> &str {
        match self {
            Self::Palisade(adapter) => adapter.account(),
            Self::Cloudflare(adapter) => adapter.account(),
        }
    }

    fn observe(&self) -> Result<mycelium_core::ObservedState, ProviderError> {
        match self {
            Self::Palisade(adapter) => adapter.observe(),
            Self::Cloudflare(adapter) => adapter.observe(),
        }
    }

    fn apply(
        &mut self,
        operation: &mycelium_core::ProviderOperation,
    ) -> Result<mycelium_core::ObservedResource, ProviderError> {
        match self {
            Self::Palisade(adapter) => adapter.apply(operation),
            Self::Cloudflare(adapter) => adapter.apply(operation),
        }
    }

    fn lock(&mut self) -> Result<(), ProviderError> {
        match self {
            Self::Palisade(adapter) => adapter.lock(),
            Self::Cloudflare(adapter) => adapter.lock(),
        }
    }

    fn unlock(&mut self) {
        match self {
            Self::Palisade(adapter) => adapter.unlock(),
            Self::Cloudflare(adapter) => adapter.unlock(),
        }
    }
}

fn build_adapter(options: &Options) -> Result<AnyAdapter, ClientError> {
    let token = resolve_token(&options.credential_ref, &options.purpose)?;
    let transport = ReqwestTransport::new();
    match options.adapter.as_str() {
        "palisade" => {
            if options.state.is_empty() {
                return Err(err_usage("palisade provider needs --state"));
            }
            Ok(AnyAdapter::Palisade(PalisadeRouteReceiverAdapter::new(
                transport,
                options.endpoint.clone(),
                token,
                options.state.clone(),
                options.account.clone(),
                options.project.clone(),
                options.source_name.clone(),
            )))
        }
        "cloudflare" => {
            if options.zones.is_empty() {
                return Err(err_usage("cloudflare provider needs --zones"));
            }
            Ok(AnyAdapter::Cloudflare(CloudflareReadOnlyAdapter::new(
                transport,
                options.endpoint.clone(),
                token,
                options.account.clone(),
                options.zones.clone(),
            )))
        }
        other => Err(err_usage(&format!("unknown provider adapter `{other}`"))),
    }
}

fn resolve_token(reference: &str, purpose: &str) -> Result<String, ClientError> {
    let reference =
        mycelium_core::CredentialRef::parse(reference).map_err(|error| err_usage(&error))?;
    let secret = match reference.scheme() {
        "env" => mycelium_core::Secret::Env(reference.location().into()),
        "geode" => mycelium_core::Secret::Geode {
            reference,
            purpose: purpose.into(),
        },
        other => {
            return Err(err_usage(&format!(
                "unsupported credential provider `{other}`"
            )))
        }
    };
    secret
        .resolve()
        .map_err(|error| ClientError::Protocol(error.to_string()))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, ClientError> {
    let bytes = std::fs::read(path).map_err(ClientError::Io)?;
    serde_json::from_slice(&bytes).map_err(protocol)
}

fn protocol(error: serde_json::Error) -> ClientError {
    ClientError::Protocol(error.to_string())
}

fn provider_error(error: ProviderError) -> ClientError {
    ClientError::Protocol(error.to_string())
}

fn err_usage(message: &str) -> ClientError {
    ClientError::Protocol(format!("usage: {message}"))
}

struct ReqwestTransport {
    client: reqwest::blocking::Client,
}

impl ReqwestTransport {
    fn new() -> Self {
        Self {
            client: reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("reqwest client"),
        }
    }
}

impl HttpTransport for ReqwestTransport {
    fn send(&mut self, request: &HttpRequest) -> Result<HttpResponse, ProviderError> {
        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|error| ProviderError::Invalid(format!("http method: {error}")))?;
        let mut builder = self.client.request(method, &request.url);
        for (key, value) in &request.headers {
            builder = builder.header(key, value);
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }
        let response = builder
            .send()
            .map_err(|error| ProviderError::Provider(format!("http request failed: {error}")))?;
        let status = response.status().as_u16();
        let body = response
            .text()
            .map_err(|error| ProviderError::Provider(format!("http body failed: {error}")))?;
        Ok(HttpResponse { status, body })
    }
}
