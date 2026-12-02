use std::{
    collections::BTreeSet,
    process::Stdio,
    sync::Arc,
    time::{Duration, SystemTime},
};

use anyhow::{anyhow, bail, Context, Result};
use futures::{stream, StreamExt};
use jiff::Timestamp;
use ptu_core::{
    AppliedScopeType, CollectionError, Deployment, Reservation, ResourceScope, Snapshot,
    Subscription,
};
use reqwest::{header::RETRY_AFTER, StatusCode};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::Value;
use tokio::{process::Command, sync::Mutex, time::sleep};

const MANAGEMENT_RESOURCE: &str = "https://management.azure.com/";
const COGNITIVE_API_VERSION: &str = "2023-05-01";
const DEPLOYMENTS_API_VERSION: &str = "2024-10-01";
const RESERVATIONS_API_VERSION: &str = "2022-11-01";
const MAX_DISCOVERY_PAGES: usize = 32;
const MAX_DISCOVERY_ITEMS: usize = 10_000;

mod usage;

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AzureAccount {
    pub id: String,
    pub name: String,
    pub tenant_id: String,
    #[serde(default)]
    pub state: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ReservationOrder {
    pub id: uuid::Uuid,
    pub name: String,
}

pub async fn discover_reservation_orders(auth: AzureAuth) -> Result<Vec<ReservationOrder>> {
    let client = ArmClient::new(auth, CollectionOptions::default())?;
    let url = format!(
        "{MANAGEMENT_RESOURCE}providers/Microsoft.Capacity/reservationOrders?api-version={RESERVATIONS_API_VERSION}"
    );
    let values = client.get_all_bounded(&url).await?;
    let mut orders = values
        .iter()
        .map(parse_reservation_order)
        .collect::<Result<Vec<_>>>()?;
    orders.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    orders.dedup_by_key(|order| order.id);
    Ok(orders)
}

fn parse_reservation_order(value: &Value) -> Result<ReservationOrder> {
    let resource_id = value["id"]
        .as_str()
        .context("reservation order payload is missing id")?;
    let parts = resource_id.split('/').collect::<Vec<_>>();
    if parts.len() != 5
        || !parts[0].is_empty()
        || !parts[1].eq_ignore_ascii_case("providers")
        || !parts[2].eq_ignore_ascii_case("Microsoft.Capacity")
        || !parts[3].eq_ignore_ascii_case("reservationOrders")
    {
        bail!("reservation order payload has an invalid resource path");
    }
    let id = uuid::Uuid::parse_str(parts[4]).context("reservation order ID must be a UUID")?;
    if id.is_nil() {
        bail!("reservation order ID must be a nonzero UUID");
    }
    let name = value["properties"]["displayName"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| id.to_string());
    Ok(ReservationOrder { id, name })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccessTokenResponse {
    access_token: String,
    #[serde(default, alias = "expiresOn")]
    expires_on: Value,
}

#[derive(Clone)]
struct CachedToken {
    value: String,
    expires_at: SystemTime,
}

impl std::fmt::Debug for CachedToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CachedToken")
            .field("value", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct AzureAuth {
    tenant_id: String,
    subscriptions: Vec<AzureAccount>,
    token: Arc<Mutex<Option<CachedToken>>>,
}

pub type AzureCliAuth = AzureAuth;

/// Read CLI account metadata without acquiring or returning access tokens.
pub async fn cli_accounts() -> Result<Vec<AzureAccount>> {
    let accounts =
        run_az_json::<Vec<AzureAccount>>(&["account", "list", "--all", "--output", "json"]).await?;
    Ok(accounts
        .into_iter()
        .filter(|account| account.state.is_empty() || account.state.eq_ignore_ascii_case("enabled"))
        .collect())
}

fn select_cli_subscriptions(
    accounts: Vec<AzureAccount>,
    tenant_id: &str,
    filters: &[String],
    all_subscriptions: bool,
) -> Result<Vec<AzureAccount>> {
    validate_subscription_selection(filters, all_subscriptions)?;
    let mut subscriptions: Vec<_> = accounts
        .into_iter()
        .filter(|account| account.tenant_id.eq_ignore_ascii_case(tenant_id))
        .filter(|account| account.state.is_empty() || account.state.eq_ignore_ascii_case("enabled"))
        .filter(|account| {
            filters.is_empty()
                || filters.iter().any(|filter| {
                    account.id.eq_ignore_ascii_case(filter)
                        || account.name.eq_ignore_ascii_case(filter)
                })
        })
        .collect();
    subscriptions.sort_by(|a, b| a.id.cmp(&b.id));
    if subscriptions.is_empty() {
        bail!("no enabled subscriptions matched tenant {tenant_id}");
    }
    for filter in filters {
        match subscriptions
            .iter()
            .filter(|account| {
                account.id.eq_ignore_ascii_case(filter) || account.name.eq_ignore_ascii_case(filter)
            })
            .count()
        {
            0 => bail!("subscription filter `{filter}` did not match an enabled subscription"),
            1 => {}
            _ => bail!("subscription filter `{filter}` is ambiguous; select subscriptions by UUID"),
        }
    }
    Ok(subscriptions)
}

impl AzureAuth {
    pub async fn select(
        tenant_id: Option<&str>,
        filters: &[String],
        all_subscriptions: bool,
    ) -> Result<Self> {
        validate_subscription_selection(filters, all_subscriptions)?;
        let active = run_az_json::<AzureAccount>(&["account", "show", "--output", "json"])
            .await
            .context("reading the active Azure CLI account")?;
        let tenant_id = tenant_id.unwrap_or(&active.tenant_id).to_owned();
        let all =
            run_az_json::<Vec<AzureAccount>>(&["account", "list", "--all", "--output", "json"])
                .await
                .context("listing Azure CLI accounts")?;
        let subscriptions = select_cli_subscriptions(all, &tenant_id, filters, all_subscriptions)?;
        Ok(Self {
            tenant_id,
            subscriptions,
            token: Arc::new(Mutex::new(None)),
        })
    }

    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }

    pub fn subscriptions(&self) -> &[AzureAccount] {
        &self.subscriptions
    }

    pub async fn access_token(&self) -> Result<String> {
        let mut cached = self.token.lock().await;
        if let Some(token) = cached.as_ref() {
            if token
                .expires_at
                .duration_since(SystemTime::now())
                .unwrap_or_default()
                > Duration::from_secs(120)
            {
                return Ok(token.value.clone());
            }
        }
        let response = run_az_json::<AccessTokenResponse>(&[
            "account",
            "get-access-token",
            "--tenant",
            &self.tenant_id,
            "--resource",
            MANAGEMENT_RESOURCE,
            "--output",
            "json",
        ])
        .await
        .context("acquiring an Azure Resource Manager access token")?;
        let expires_at = parse_expiry(&response.expires_on)
            .unwrap_or_else(|| SystemTime::now() + Duration::from_secs(300));
        *cached = Some(CachedToken {
            value: response.access_token.clone(),
            expires_at,
        });
        Ok(response.access_token)
    }
}

fn arm_http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!(
            "ptu-reservation-monitor/",
            env!("CARGO_PKG_VERSION")
        ))
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("creating ARM HTTP client")
}

fn validate_subscription_selection(filters: &[String], all_subscriptions: bool) -> Result<()> {
    if filters.is_empty() != all_subscriptions {
        bail!("select subscriptions explicitly or opt in to all subscriptions, but not both");
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct CollectionOptions {
    pub resource_group: Option<String>,
    pub account: Option<String>,
    pub inventory_only: bool,
    pub reservation_orders: Vec<String>,
    pub retain_raw: bool,
}

impl CollectionOptions {
    pub fn validate(&self, subscription_count: usize) -> Result<()> {
        if self.inventory_only && !self.reservation_orders.is_empty() {
            bail!("inventory-only collection cannot include reservation orders");
        }
        for order in &self.reservation_orders {
            uuid::Uuid::parse_str(order).context("reservation order must be a UUID")?;
        }
        if self.resource_group.is_some() && subscription_count != 1 {
            bail!("resource-group collection requires exactly one selected subscription");
        }
        if self.account.is_some() && self.resource_group.is_none() {
            bail!("account collection requires a resource group");
        }
        for name in [self.resource_group.as_deref(), self.account.as_deref()]
            .into_iter()
            .flatten()
        {
            if name.is_empty()
                || name == "."
                || name == ".."
                || !name.chars().all(|character| {
                    character.is_ascii_alphanumeric() || "-_.()".contains(character)
                })
            {
                bail!("invalid resource group or account name `{name}`; use ASCII letters, digits, hyphens, underscores, periods or parentheses");
            }
        }
        Ok(())
    }

    fn accounts_url(&self, subscription_id: &str) -> String {
        let mut url = url::Url::parse(MANAGEMENT_RESOURCE).expect("constant ARM URL");
        {
            let mut segments = url.path_segments_mut().expect("ARM URL supports paths");
            segments
                .pop_if_empty()
                .push("subscriptions")
                .push(subscription_id);
            if let Some(group) = &self.resource_group {
                segments.push("resourceGroups").push(group);
            }
            segments
                .push("providers")
                .push("Microsoft.CognitiveServices")
                .push("accounts");
            if let Some(account) = &self.account {
                segments.push(account);
            }
        }
        url.query_pairs_mut()
            .append_pair("api-version", COGNITIVE_API_VERSION);
        url.into()
    }
}

async fn run_az_json<T: DeserializeOwned>(args: &[&str]) -> Result<T> {
    let output = azure_cli_command()?
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .context("failed to invoke Azure CLI; install `az` and sign in with `az login`")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        bail!("Azure CLI exited with {}: {}", output.status, stderr);
    }
    serde_json::from_slice(&output.stdout).context("Azure CLI returned invalid JSON")
}

#[cfg(not(windows))]
fn azure_cli_command() -> Result<Command> {
    Ok(Command::new("az"))
}

#[cfg(windows)]
fn azure_cli_command() -> Result<Command> {
    windows_azure_cli_command(std::env::var_os("PATH").as_deref())
}

#[cfg(any(windows, test))]
fn windows_azure_cli_command(path: Option<&std::ffi::OsStr>) -> Result<Command> {
    for directory in path.into_iter().flat_map(std::env::split_paths) {
        if !directory.is_absolute() {
            continue;
        }
        let executable = directory.join("az.exe");
        if executable.is_file() {
            return Ok(Command::new(executable));
        }
        if ["az.cmd", "az.bat"]
            .iter()
            .any(|name| directory.join(name).is_file())
        {
            // Invoke the launcher's Python directly so tenant arguments never enter cmd.exe.
            for python in [
                directory.join("python.exe"),
                directory.join("../python.exe"),
            ] {
                if python.is_file() {
                    let mut command = Command::new(python);
                    command.args(["-I", "-B", "-m", "azure.cli"]);
                    return Ok(command);
                }
            }
        }
    }
    bail!("Azure CLI was not found on PATH with its Python runtime; install the official Azure CLI for Windows, reopen your terminal, and run az login")
}

fn parse_expiry(value: &Value) -> Option<SystemTime> {
    if let Some(seconds) = value.as_i64() {
        return Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds as u64));
    }
    let text = value.as_str()?;
    if let Ok(seconds) = text.parse::<u64>() {
        return Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
    }
    text.parse::<Timestamp>()
        .ok()
        .and_then(|time| SystemTime::try_from(time).ok())
}

#[derive(Clone)]
pub struct ArmClient {
    http: reqwest::Client,
    auth: AzureAuth,
    max_retries: usize,
    options: CollectionOptions,
    progress: Option<ProgressReporter>,
    #[cfg(test)]
    metrics_test_endpoint: Option<url::Url>,
}

pub type ProgressReporter = Arc<dyn Fn(&'static str, String) + Send + Sync>;

impl ArmClient {
    pub fn new(auth: AzureAuth, options: CollectionOptions) -> Result<Self> {
        options.validate(auth.subscriptions().len())?;
        Ok(Self {
            http: arm_http_client()?,
            auth,
            max_retries: 5,
            options,
            progress: None,
            #[cfg(test)]
            metrics_test_endpoint: None,
        })
    }

    fn report(&self, stage: &'static str, message: String) {
        if let Some(progress) = &self.progress {
            progress(stage, message);
        }
    }

    fn validate_url(&self, url: &str) -> Result<url::Url> {
        let parsed = url::Url::parse(url).context("invalid ARM request URL")?;
        if parsed.scheme() != "https"
            || parsed.host_str() != Some("management.azure.com")
            || parsed.port().is_some()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.fragment().is_some()
        {
            bail!("request must target the public Azure Resource Manager HTTPS endpoint");
        }
        let path = parsed.path().trim_start_matches('/').to_ascii_lowercase();
        let parts: Vec<_> = path.split('/').collect();
        if parts
            .iter()
            .any(|part| part.is_empty() || part.contains('%'))
        {
            bail!("invalid ARM resource path");
        }
        let (allowed, expected_version) = if parts.first() == Some(&"subscriptions")
            && parts.len() >= 5
        {
            if !self
                .auth
                .subscriptions()
                .iter()
                .any(|subscription| subscription.id.eq_ignore_ascii_case(parts[1]))
            {
                bail!("request is outside the selected subscriptions");
            }
            let provider_index = if parts.get(2) == Some(&"resourcegroups") {
                if let Some(group) = &self.options.resource_group {
                    if !group.eq_ignore_ascii_case(parts[3]) {
                        bail!("request is outside the selected resource group");
                    }
                }
                4
            } else {
                if self.options.resource_group.is_some() {
                    bail!("subscription-wide discovery is disabled for resource-group collection");
                }
                2
            };
            let resource = &parts[provider_index..];
            let accounts =
                resource.starts_with(&["providers", "microsoft.cognitiveservices", "accounts"]);
            let allowed_shape = match resource.len() {
                3 => self.options.account.is_none(),
                4 => self.options.account.is_some(),
                5 => resource[4] == "deployments",
                7 => {
                    provider_index == 4
                        && resource[4..] == ["providers", "microsoft.insights", "metrics"]
                }
                _ => false,
            };
            let account_matches = self.options.account.as_ref().is_none_or(|account| {
                resource
                    .get(3)
                    .is_some_and(|name| account.eq_ignore_ascii_case(name))
            });
            (
                accounts && allowed_shape && account_matches,
                if resource.len() == 7 {
                    usage::API_VERSION
                } else if resource.len() == 5 {
                    DEPLOYMENTS_API_VERSION
                } else {
                    COGNITIVE_API_VERSION
                },
            )
        } else {
            (
                !self.options.inventory_only
                    && parts.starts_with(&["providers", "microsoft.capacity", "reservationorders"])
                    && ((parts.len() == 3 && self.options.reservation_orders.is_empty())
                        || (parts.len() == 5
                            && parts[4] == "reservations"
                            && (self.options.reservation_orders.is_empty()
                                || self
                                    .options
                                    .reservation_orders
                                    .iter()
                                    .any(|order| order.eq_ignore_ascii_case(parts[3]))))),
                RESERVATIONS_API_VERSION,
            )
        };
        if !allowed {
            bail!("ARM endpoint is not in the read-only inventory allowlist");
        }
        let versions: Vec<_> = parsed
            .query_pairs()
            .filter(|(key, _)| key == "api-version")
            .map(|(_, value)| value.into_owned())
            .collect();
        if versions.len() != 1 || versions[0] != expected_version {
            bail!("ARM request has an unexpected API version");
        }
        if expected_version == usage::API_VERSION {
            usage::validate_query(&parsed)?;
        }
        Ok(parsed)
    }

    fn get_request(&self, url: url::Url, token: &str) -> Result<reqwest::Request> {
        self.http
            .get(url)
            .bearer_auth(token)
            .build()
            .context("building read-only ARM request")
    }

    pub async fn get_json(&self, url: &str) -> Result<Value> {
        let validated = self.validate_url(url)?;
        let mut retry = 0usize;
        loop {
            let request = self.get_request(validated.clone(), &self.auth.access_token().await?)?;
            let response = self
                .http
                .execute(request)
                .await
                .map_err(|_| anyhow!("ARM inventory transport failed"))?;
            let status = response.status();
            if status.is_success() {
                return response.json().await.context("decoding Azure response");
            }
            if (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
                && retry < self.max_retries
            {
                let delay = retry_delay(&response, retry);
                retry += 1;
                self.report("retry", format!(
                    "Azure returned HTTP {status}. Waiting {} seconds before read-only retry {retry}/{}.",
                    delay.as_secs_f64(), self.max_retries,
                ));
                sleep(delay).await;
                continue;
            }
            let body = if self.options.retain_raw {
                response
                    .text()
                    .await
                    .context("reading Azure error response")?
            } else {
                "Azure response body omitted; use --retain-raw for local diagnostics".into()
            };
            return Err(ArmError {
                status,
                url: url.to_owned(),
                body,
            }
            .into());
        }
    }

    pub async fn get_all(&self, url: &str) -> Result<Vec<Value>> {
        self.get_all_with_bounds(url, false).await
    }

    async fn get_all_bounded(&self, url: &str) -> Result<Vec<Value>> {
        self.get_all_with_bounds(url, true).await
    }

    async fn get_all_with_bounds(&self, url: &str, bounded: bool) -> Result<Vec<Value>> {
        let mut next = Some(url.to_owned());
        let mut values = Vec::new();
        let initial = self.validate_url(url)?;
        let mut pages = 0;
        while let Some(page_url) = next.take() {
            if bounded {
                pages += 1;
                if pages > MAX_DISCOVERY_PAGES {
                    bail!("ARM inventory page limit exceeded");
                }
                self.validate_continuation(&initial, &page_url)?;
            }
            let page = self.get_json(&page_url).await?;
            match page.get("value").and_then(Value::as_array) {
                Some(items) => values.extend(items.iter().cloned()),
                None if page.is_array() => values.extend(page.as_array().unwrap().iter().cloned()),
                None => bail!("Azure list response did not contain `value`"),
            }
            if bounded && values.len() > MAX_DISCOVERY_ITEMS {
                bail!("ARM inventory record limit exceeded");
            }
            next = page
                .get("nextLink")
                .or_else(|| page.get("next_link"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            if next.is_some() {
                self.report(
                    "pagination",
                    format!(
                        "Read {} resource records; fetching the next Azure metadata page.",
                        values.len()
                    ),
                );
            }
        }
        Ok(values)
    }

    fn validate_continuation(&self, initial: &url::Url, candidate: &str) -> Result<()> {
        let candidate = self.validate_url(candidate)?;
        if candidate.path() != initial.path() || candidate.as_str().len() > 16_384 {
            bail!("Azure continuation changed operation scope or exceeded URL length limit");
        }
        let mut keys = BTreeSet::new();
        for (key, value) in candidate.query_pairs() {
            if !keys.insert(key.to_string())
                || !matches!(key.as_ref(), "api-version" | "$skiptoken" | "$skipToken")
                || value.len() > 8192
            {
                bail!("Azure continuation has unapproved query parameters");
            }
        }
        Ok(())
    }
}

fn retry_delay(response: &reqwest::Response, attempt: usize) -> Duration {
    response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(|seconds| Duration::from_secs(seconds.min(60)))
        .unwrap_or_else(|| Duration::from_millis(500 * 2u64.pow(attempt.min(5) as u32)))
}

#[derive(Debug, thiserror::Error)]
#[error("Azure ARM request to {url} failed with {status}: {body}")]
pub struct ArmError {
    pub status: StatusCode,
    pub url: String,
    pub body: String,
}

pub async fn collect_snapshot(auth: AzureAuth, options: CollectionOptions) -> Result<Snapshot> {
    collect_snapshot_with_progress(auth, options, None).await
}

pub async fn collect_snapshot_with_progress(
    auth: AzureAuth,
    options: CollectionOptions,
    progress: Option<ProgressReporter>,
) -> Result<Snapshot> {
    collect_snapshot_with_deadline(
        auth,
        options,
        progress,
        tokio::time::Instant::now() + Duration::from_secs(840),
    )
    .await
}

pub async fn collect_snapshot_with_deadline(
    auth: AzureAuth,
    options: CollectionOptions,
    progress: Option<ProgressReporter>,
    usage_deadline: tokio::time::Instant,
) -> Result<Snapshot> {
    let mut client = ArmClient::new(auth, options)?;
    client.progress = progress;
    let mut errors = Vec::new();
    let mut deployments = Vec::new();
    let collections = stream::iter(client.auth.subscriptions().iter().cloned())
        .map(|subscription| {
            let client = client.clone();
            async move {
                let result = collect_deployments(&client, &subscription).await;
                client.report(
                    "inventory",
                    format!(
                    "Finished subscription {}: {} provisioned deployments, {} collection issues.",
                    subscription.name, result.0.len(), result.1.len(),
                ),
                );
                result
            }
        })
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
    for (mut collected, mut collection_errors) in collections {
        deployments.append(&mut collected);
        errors.append(&mut collection_errors);
    }
    let reservations = if client.options.inventory_only {
        client.report(
            "reservations",
            "Reservation reads skipped: inventory-only mode keeps reservation coverage unknown."
                .into(),
        );
        errors.push(CollectionError {
            collector: "reservation-orders".into(),
            subscription_id: None,
            resource_id: None,
            message: ptu_core::INVENTORY_ONLY_DIAGNOSTIC.into(),
            status_code: None,
            raw: Value::Null,
        });
        Vec::new()
    } else {
        client.report(
            "reservations",
            "Reading approved reservation orders and their available PTU benefits.".into(),
        );
        collect_reservations(&client, &mut errors).await
    };
    let subscriptions = client
        .auth
        .subscriptions()
        .iter()
        .map(|account| Subscription {
            id: account.id.clone(),
            name: account.name.clone(),
        })
        .collect();
    client.report(
        "coverage",
        format!(
            "Calculating coverage for {} deployments and {} reservations without double counting.",
            deployments.len(),
            reservations.len(),
        ),
    );
    let mut snapshot = Snapshot::new(
        client.auth.tenant_id().to_owned(),
        subscriptions,
        deployments,
        reservations,
        errors,
    );
    snapshot.usage = Some(
        usage::collect(
            &client,
            &snapshot.deployments,
            snapshot.collected_at,
            usage_deadline,
        )
        .await,
    );
    if !client.options.retain_raw {
        snapshot.discard_raw_payloads();
    }
    Ok(snapshot)
}

async fn collect_deployments(
    client: &ArmClient,
    subscription: &AzureAccount,
) -> (Vec<Deployment>, Vec<CollectionError>) {
    let scope_label = client.options.resource_group.as_ref().map_or_else(
        || format!("subscription {}", subscription.name),
        |group| {
            format!(
                "resource group {group} in subscription {}",
                subscription.name
            )
        },
    );
    client.report(
        "inventory",
        match &client.options.account {
            Some(account) => format!("Reading selected account {account} in {scope_label}."),
            None => format!("Discovering Azure AI/OpenAI accounts in {scope_label}."),
        },
    );
    let mut errors = Vec::new();
    let url = client.options.accounts_url(&subscription.id);
    let result = if client.options.account.is_some() {
        client.get_json(&url).await.map(|account| vec![account])
    } else {
        client.get_all(&url).await
    };
    let accounts = match result {
        Ok(accounts) => accounts,
        Err(error) => {
            client.report("inventory", format!("Could not read accounts in subscription {}. Recording a collection diagnostic.", subscription.name));
            errors.push(collection_error(
                "cognitive-accounts",
                Some(subscription.id.clone()),
                None,
                &error,
            ));
            return (Vec::new(), errors);
        }
    };
    client.report(
        "inventory",
        format!(
            "Found {} accounts in subscription {}.",
            accounts.len(),
            subscription.name
        ),
    );
    let mut deployments = Vec::new();
    for account in accounts {
        let Some(account_id) = text(&account, &["id"]) else {
            errors.push(payload_error(
                "cognitive-accounts",
                Some(subscription.id.clone()),
                None,
                "account payload is missing id",
                account,
            ));
            continue;
        };
        let url = format!(
            "{MANAGEMENT_RESOURCE}{}/deployments?api-version={DEPLOYMENTS_API_VERSION}",
            account_id.trim_start_matches('/')
        );
        let account_name = text(&account, &["name"]).unwrap_or_else(|| tail(&account_id));
        client.report(
            "inventory",
            format!(
                "Reading provisioned deployments in account {account_name} ({}).",
                subscription.name
            ),
        );
        let previous_count = deployments.len();
        match client.get_all(&url).await {
            Ok(items) => {
                for item in items {
                    match parse_deployment(&account, item.clone(), &subscription.id) {
                        Ok(Some(deployment)) => {
                            deployments.push(deployment);
                        }
                        Ok(None) => {}
                        Err(error) => errors.push(payload_error(
                            "cognitive-deployments",
                            Some(subscription.id.clone()),
                            Some(account_id.clone()),
                            &error.to_string(),
                            item,
                        )),
                    }
                }
                client.report(
                    "inventory",
                    format!(
                        "Read {} provisioned deployments in account {account_name}.",
                        deployments.len() - previous_count
                    ),
                );
            }
            Err(error) => {
                client.report("inventory", format!("Could not read deployments in account {account_name}. Recording a collection diagnostic."));
                errors.push(collection_error(
                    "cognitive-deployments",
                    Some(subscription.id.clone()),
                    Some(account_id),
                    &error,
                ));
            }
        }
    }
    (deployments, errors)
}

async fn collect_reservations(
    client: &ArmClient,
    errors: &mut Vec<CollectionError>,
) -> Vec<Reservation> {
    let url = format!(
        "{MANAGEMENT_RESOURCE}providers/Microsoft.Capacity/reservationOrders?api-version={RESERVATIONS_API_VERSION}"
    );
    let orders = if client.options.reservation_orders.is_empty() {
        match client.get_all(&url).await {
            Ok(orders) => orders,
            Err(error) => {
                errors.push(collection_error("reservation-orders", None, None, &error));
                return Vec::new();
            }
        }
    } else {
        client.options.reservation_orders.iter().map(|order| {
            serde_json::json!({"id": format!("/providers/Microsoft.Capacity/reservationOrders/{order}")})
        }).collect()
    };
    let mut reservations = Vec::new();
    for order in orders {
        let Some(order_id) = text(&order, &["id"]) else {
            errors.push(payload_error(
                "reservation-orders",
                None,
                None,
                "reservation order payload is missing id",
                order,
            ));
            continue;
        };
        let url = format!(
            "{MANAGEMENT_RESOURCE}{}/reservations?api-version={RESERVATIONS_API_VERSION}",
            order_id.trim_start_matches('/')
        );
        client.report(
            "reservations",
            format!("Reading reservations in order {}.", tail(&order_id)),
        );
        match client.get_all(&url).await {
            Ok(items) => {
                for item in items {
                    match parse_reservation(&order_id, item.clone()) {
                        Ok(Some(reservation)) => {
                            reservations.push(reservation);
                        }
                        Ok(None) => {}
                        Err(error) => errors.push(payload_error(
                            "reservations",
                            None,
                            Some(order_id.clone()),
                            &error.to_string(),
                            item,
                        )),
                    }
                }
                client.report(
                    "reservations",
                    format!(
                        "Processed reservation order {}; {} PTU reservations read so far.",
                        tail(&order_id),
                        reservations.len()
                    ),
                );
            }
            Err(error) => {
                client.report(
                    "reservations",
                    format!(
                        "Could not read reservation order {}. Recording a collection diagnostic.",
                        tail(&order_id)
                    ),
                );
                errors.push(collection_error(
                    "reservations",
                    None,
                    Some(order_id.clone()),
                    &error,
                ));
            }
        }
    }
    reservations
}

fn parse_deployment(
    account: &Value,
    raw: Value,
    subscription_id: &str,
) -> Result<Option<Deployment>> {
    let id = required_text(&raw, &["id"])?;
    let sku = text(&raw, &["sku", "name"]).unwrap_or_default();
    if !sku.to_ascii_lowercase().contains("provisioned") {
        return Ok(None);
    }
    let (created_at, creation_date_warning) = match raw.pointer("/systemData/createdAt") {
        None | Some(Value::Null) => (None, None),
        Some(value) => match value.as_str().and_then(|value| value.parse::<Timestamp>().ok()) {
            Some(date) if date <= Timestamp::now() => (Some(date), None),
            _ => (None, Some("Azure deployment creation timestamp is invalid or in the future; deployment date is unknown.".into())),
        },
    };
    Ok(Some(Deployment {
        name: text(&raw, &["name"]).unwrap_or_else(|| tail(&id)),
        account_id: required_text(account, &["id"])?,
        account_name: text(account, &["name"]).unwrap_or_default(),
        scope: scope_from_id(&id).unwrap_or_else(|| ResourceScope::subscription(subscription_id)),
        region: text(&raw, &["location"])
            .or_else(|| text(account, &["location"]))
            .unwrap_or_default(),
        sku,
        model: text(&raw, &["properties", "model", "name"]),
        model_version: text(&raw, &["properties", "model", "version"]),
        capacity: unsigned(&raw, &["sku", "capacity"])
            .or_else(|| unsigned(&raw, &["properties", "capacity"])),
        created_at,
        creation_date_warning,
        provisioning_state: text(&raw, &["properties", "provisioningState"]).unwrap_or_default(),
        id,
        raw,
    }))
}

fn parse_reservation(order_id: &str, raw: Value) -> Result<Option<Reservation>> {
    let id = required_text(&raw, &["id"])?;
    let reserved_resource_type =
        text(&raw, &["properties", "reservedResourceType"]).unwrap_or_default();
    let compatible = reserved_resource_type.to_ascii_lowercase();
    if !(compatible.contains("openai")
        && (compatible.contains("ptu") || compatible.contains("provisioned")))
    {
        return Ok(None);
    }
    let applied_scope_type = match text(&raw, &["properties", "appliedScopeType"])
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "shared" => AppliedScopeType::Shared,
        "single" => AppliedScopeType::Single,
        "managementgroup" => AppliedScopeType::ManagementGroup,
        _ => AppliedScopeType::Unknown,
    };
    let mut applied_scopes: Vec<ResourceScope> = raw
        .pointer("/properties/appliedScopes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(scope_from_id)
        .collect();
    if let Some(scope) = text(
        &raw,
        &["properties", "appliedScopeProperties", "resourceGroupId"],
    )
    .and_then(|scope| scope_from_id(&scope))
    {
        if !applied_scopes.contains(&scope) {
            applied_scopes.push(scope);
        }
    }
    let expires_at = text(&raw, &["properties", "expiryDateTime"])
        .or_else(|| text(&raw, &["properties", "expiryDate"]))
        .and_then(|value| parse_azure_datetime(&value));
    Ok(Some(Reservation {
        name: text(&raw, &["name"]).unwrap_or_else(|| tail(&id)),
        order_id: order_id.to_owned(),
        reserved_resource_type,
        applied_scope_type,
        applied_scopes,
        region: text(&raw, &["properties", "location"]).or_else(|| text(&raw, &["location"])),
        sku: text(&raw, &["sku", "name"]).unwrap_or_default(),
        benefit: text(&raw, &["properties", "benefit"])
            .or_else(|| text(&raw, &["properties", "benefitStartTime"])),
        model: text(&raw, &["properties", "reservedResourceProperties", "model"])
            .or_else(|| text(&raw, &["properties", "model", "name"])),
        model_version: text(
            &raw,
            &["properties", "reservedResourceProperties", "modelVersion"],
        )
        .or_else(|| text(&raw, &["properties", "model", "version"])),
        quantity: unsigned(&raw, &["properties", "quantity"])
            .or_else(|| unsigned(&raw, &["sku", "capacity"])),
        status: text(&raw, &["properties", "provisioningState"])
            .or_else(|| text(&raw, &["properties", "status"]))
            .unwrap_or_default(),
        term: text(&raw, &["properties", "term"]),
        utilization: parse_utilization(&raw),
        expires_at,
        id,
        raw,
    }))
}

fn scope_from_id(id: &str) -> Option<ResourceScope> {
    let segments: Vec<_> = id
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let after = |name: &str| {
        segments
            .iter()
            .position(|segment| segment.eq_ignore_ascii_case(name))
            .and_then(|index| segments.get(index + 1))
            .map(|value| (*value).to_owned())
    };
    Some(ResourceScope {
        subscription_id: after("subscriptions")?,
        resource_group: after("resourceGroups"),
        resource_id: if segments
            .iter()
            .any(|segment| segment.eq_ignore_ascii_case("providers"))
        {
            Some(id.to_owned())
        } else {
            None
        },
    })
}

fn required_text(value: &Value, path: &[&str]) -> Result<String> {
    text(value, path).ok_or_else(|| anyhow!("payload is missing {}", path.join(".")))
}

fn text(value: &Value, path: &[&str]) -> Option<String> {
    path.iter()
        .try_fold(value, |current, key| current.get(*key))
        .and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
}

fn unsigned(value: &Value, path: &[&str]) -> Option<u32> {
    path.iter()
        .try_fold(value, |current, key| current.get(*key))
        .and_then(|value| {
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        })
        .and_then(|value| value.try_into().ok())
}

fn decimal(value: &Value, path: &[&str]) -> Option<f64> {
    path.iter()
        .try_fold(value, |current, key| current.get(*key))
        .and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        })
}

fn parse_azure_datetime(value: &str) -> Option<Timestamp> {
    value
        .parse::<Timestamp>()
        .ok()
        .or_else(|| format!("{value}T00:00:00Z").parse().ok())
}

fn parse_utilization(value: &Value) -> Option<f64> {
    decimal(value, &["properties", "utilization"]).or_else(|| {
        value
            .pointer("/properties/utilization/aggregates")
            .and_then(Value::as_array)
            .and_then(|aggregates| {
                aggregates
                    .iter()
                    .filter_map(|aggregate| {
                        let grain = decimal(aggregate, &["grain"])?;
                        let value = decimal(aggregate, &["value"])?;
                        Some((grain, value))
                    })
                    .min_by(|(left, _), (right, _)| left.total_cmp(right))
                    .map(|(_, value)| value)
            })
    })
}

fn tail(id: &str) -> String {
    id.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(id)
        .to_owned()
}

fn payload_error(
    collector: &str,
    subscription_id: Option<String>,
    resource_id: Option<String>,
    message: &str,
    raw: Value,
) -> CollectionError {
    CollectionError {
        collector: collector.into(),
        subscription_id,
        resource_id,
        message: message.into(),
        status_code: None,
        raw,
    }
}

fn collection_error(
    collector: &str,
    subscription_id: Option<String>,
    resource_id: Option<String>,
    error: &anyhow::Error,
) -> CollectionError {
    CollectionError {
        collector: collector.into(),
        subscription_id,
        resource_id,
        message: format!("{error:#}"),
        status_code: error
            .downcast_ref::<ArmError>()
            .map(|error| error.status.as_u16()),
        raw: Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_tokens_are_redacted_in_debug_output() {
        let token = CachedToken {
            value: "private-token-marker".into(),
            expires_at: SystemTime::now(),
        };
        assert!(!format!("{token:?}").contains("private-token-marker"));
    }

    #[tokio::test]
    #[ignore = "requires an installed Azure CLI; exercised explicitly in native CI"]
    async fn installed_azure_cli_returns_version() {
        let version: Value = run_az_json(&["version", "--output", "json"]).await.unwrap();
        assert!(version["azure-cli"].as_str().is_some());
    }

    #[test]
    fn windows_launcher_uses_python_without_shell_interpolation() {
        let directory = std::env::temp_dir().join(format!("ptu CLI {}", uuid::Uuid::new_v4()));
        let wbin = directory.join("wbin");
        std::fs::create_dir_all(&wbin).unwrap();
        std::fs::write(wbin.join("az.cmd"), "@echo should not execute").unwrap();
        std::fs::write(directory.join("python.exe"), "").unwrap();
        let path = std::env::join_paths([&wbin]).unwrap();
        let mut command = windows_azure_cli_command(Some(&path)).unwrap();
        command.args(["account", "show", "--tenant", "tenant & echo %PATH%"]);
        let standard = command.as_std();
        assert_eq!(
            std::path::Path::new(standard.get_program())
                .canonicalize()
                .unwrap(),
            directory.join("python.exe").canonicalize().unwrap()
        );
        assert_eq!(
            standard.get_args().collect::<Vec<_>>(),
            [
                "-I",
                "-B",
                "-m",
                "azure.cli",
                "account",
                "show",
                "--tenant",
                "tenant & echo %PATH%"
            ]
        );
        std::fs::remove_file(directory.join("python.exe")).unwrap();
        assert!(windows_azure_cli_command(Some(&path)).is_err());
        std::fs::write(wbin.join("az.exe"), "").unwrap();
        let native = windows_azure_cli_command(Some(&path)).unwrap();
        assert_eq!(native.as_std().get_program(), wbin.join("az.exe"));
        assert_eq!(native.as_std().get_args().count(), 0);
        std::fs::remove_file(wbin.join("az.exe")).unwrap();
        std::fs::remove_file(wbin.join("az.cmd")).unwrap();
        std::fs::remove_dir(wbin).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn cli_selection_limits_subsets_to_enabled_subscriptions_in_one_tenant() {
        let accounts = vec![
            AzureAccount {
                id: "a".into(),
                name: "Production".into(),
                tenant_id: "tenant".into(),
                state: "Enabled".into(),
            },
            AzureAccount {
                id: "b".into(),
                name: "Production".into(),
                tenant_id: "tenant".into(),
                state: "Enabled".into(),
            },
            AzureAccount {
                id: "c".into(),
                name: "Lab".into(),
                tenant_id: "tenant".into(),
                state: "Disabled".into(),
            },
            AzureAccount {
                id: "d".into(),
                name: "Other".into(),
                tenant_id: "other-tenant".into(),
                state: "Enabled".into(),
            },
            AzureAccount {
                id: "e".into(),
                name: "Research".into(),
                tenant_id: "tenant".into(),
                state: "Enabled".into(),
            },
        ];
        let select = |filters: &[&str], all| {
            select_cli_subscriptions(
                accounts.clone(),
                "TENANT",
                &filters
                    .iter()
                    .map(|value| (*value).into())
                    .collect::<Vec<_>>(),
                all,
            )
        };
        assert_eq!(
            select(&["e", "a"], false)
                .unwrap()
                .iter()
                .map(|account| account.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "e"]
        );
        assert_eq!(select(&[], true).unwrap().len(), 3);
        assert!(select(&["Production"], false)
            .unwrap_err()
            .to_string()
            .contains("ambiguous"));
        for filters in [&["c"][..], &["d"][..], &["missing"][..], &[][..]] {
            assert!(select(filters, false).is_err());
        }
        assert!(select(&["a"], true).is_err());
    }

    #[tokio::test]
    async fn inventory_only_progress_reports_skipped_reads_and_coverage_without_changing_results() {
        let options = CollectionOptions {
            inventory_only: true,
            ..Default::default()
        };
        let mut auth = client(options.clone()).auth;
        auth.subscriptions.clear();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = events.clone();
        let progress: ProgressReporter = Arc::new(move |stage, message| {
            recorded.lock().unwrap().push((stage, message));
        });
        let with_progress =
            collect_snapshot_with_progress(auth.clone(), options.clone(), Some(progress))
                .await
                .unwrap();
        let without_progress = collect_snapshot(auth, options).await.unwrap();
        assert_eq!(with_progress.deployments, without_progress.deployments);
        assert_eq!(with_progress.reservations, without_progress.reservations);
        assert_eq!(with_progress.errors, without_progress.errors);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, "reservations");
        assert!(events[0].1.contains("skipped"));
        assert_eq!(events[1].0, "coverage");
        assert!(events[1].1.contains("0 deployments and 0 reservations"));
    }

    pub(super) fn client(options: CollectionOptions) -> ArmClient {
        ArmClient::new(
            AzureCliAuth {
                tenant_id: "tenant".into(),
                subscriptions: vec![AzureAccount {
                    id: "sub-1".into(),
                    name: "Production".into(),
                    tenant_id: "tenant".into(),
                    state: "Enabled".into(),
                }],
                token: Arc::new(Mutex::new(None)),
            },
            options,
        )
        .unwrap()
    }

    #[test]
    fn subscription_discovery_requires_explicit_consent() {
        assert!(validate_subscription_selection(&[], false).is_err());
        assert!(validate_subscription_selection(&[], true).is_ok());
        assert!(validate_subscription_selection(&["sub-1".into()], false).is_ok());
        assert!(validate_subscription_selection(&["sub-1".into()], true).is_err());
    }

    #[test]
    fn discovery_continuations_preserve_origin_operation_and_approved_query() {
        let client = client(CollectionOptions::default());
        let initial = client.validate_url(&format!(
            "{MANAGEMENT_RESOURCE}providers/Microsoft.Capacity/reservationOrders?api-version={RESERVATIONS_API_VERSION}"
        )).unwrap();
        assert!(client
            .validate_continuation(&initial, &format!("{initial}&$skiptoken=opaque"))
            .is_ok());
        for candidate in [
            initial
                .to_string()
                .replace("management.azure.com", "evil.example"),
            initial.to_string().replace("https:", "http:"),
            initial.to_string().replace(
                "reservationOrders?",
                "reservationOrders/order/reservations?",
            ),
            initial
                .to_string()
                .replace(RESERVATIONS_API_VERSION, "2020-01-01"),
            format!("{initial}&api-version={RESERVATIONS_API_VERSION}"),
            format!("{initial}&scope=/subscriptions/foreign"),
            format!("{initial}&$skiptoken=first&$skiptoken=second"),
            format!("{initial}&$skiptoken={}", "x".repeat(8193)),
            format!("{initial}#fragment"),
            initial
                .to_string()
                .replace("management.azure.com", "user@management.azure.com"),
            initial
                .to_string()
                .replace("management.azure.com", "management.azure.com:444"),
        ] {
            assert!(
                client.validate_continuation(&initial, &candidate).is_err(),
                "{candidate}"
            );
        }
    }

    #[test]
    fn builds_only_get_requests_for_inventory_endpoints() {
        let client = client(CollectionOptions::default());
        for url in [
            "https://management.azure.com/subscriptions/sub-1/providers/Microsoft.CognitiveServices/accounts?api-version=2023-05-01",
            "https://management.azure.com/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts/aoai/deployments?api-version=2024-10-01",
            "https://management.azure.com/providers/Microsoft.Capacity/reservationOrders?api-version=2022-11-01",
            "https://management.azure.com/providers/Microsoft.Capacity/reservationOrders/order/reservations?api-version=2022-11-01&$skiptoken=page2",
        ] {
            let request = client.get_request(client.validate_url(url).unwrap(), "test-token").unwrap();
            assert_eq!(request.method(), reqwest::Method::GET);
            assert!(request.body().is_none());
            assert_eq!(request.headers()[reqwest::header::AUTHORIZATION], "Bearer test-token");
        }
    }

    #[tokio::test]
    async fn rejects_out_of_scope_urls_before_authentication() {
        let client = client(CollectionOptions::default());
        for url in [
            "https://example.com/subscriptions/sub-1/providers/Microsoft.CognitiveServices/accounts?api-version=2023-05-01",
            "http://management.azure.com/subscriptions/sub-1/providers/Microsoft.CognitiveServices/accounts?api-version=2023-05-01",
            "https://user@management.azure.com/subscriptions/sub-1/providers/Microsoft.CognitiveServices/accounts?api-version=2023-05-01",
            "https://management.azure.com:8443/subscriptions/sub-1/providers/Microsoft.CognitiveServices/accounts?api-version=2023-05-01",
            "https://management.azure.com/subscriptions/sub-2/providers/Microsoft.CognitiveServices/accounts?api-version=2023-05-01",
            "https://management.azure.com/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts/aoai/listKeys?api-version=2024-10-01",
            "https://management.azure.com/subscriptions/sub-1/providers/Microsoft.Authorization/roleAssignments?api-version=2023-05-01",
            "https://management.azure.com/providers/Microsoft.Capacity/reservationOrders/order/reservations/reservation?api-version=2022-11-01",
            "https://management.azure.com/providers/Microsoft.Capacity/reservationOrders?api-version=2022-11-01#fragment",
            "https://management.azure.com/providers/Microsoft.Capacity/reservationOrders?api-version=other",
            "https://management.azure.com/providers/Microsoft.Capacity/reservationOrders?api-version=2022-11-01&api-version=2022-11-01",
            "https://management.azure.com/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts/aoai%2Fother/deployments?api-version=2024-10-01",
        ] {
            let error = client.get_json(url).await.unwrap_err().to_string();
            assert!(!error.contains("Azure CLI"), "{url}: {error}");
        }
        assert!(client.auth.token.lock().await.is_none());
    }

    #[test]
    fn scoped_discovery_never_requires_subscription_wide_account_reads() {
        let options = CollectionOptions {
            resource_group: Some("rg".into()),
            account: Some("aoai".into()),
            ..Default::default()
        };
        let url = options.accounts_url("sub-1");
        assert_eq!(url, "https://management.azure.com/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts/aoai?api-version=2023-05-01");
        let client = client(options);
        assert!(client.validate_url(&url).is_ok());
        assert!(client.validate_url("https://management.azure.com/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts/aoai/deployments?api-version=2024-10-01").is_ok());
        for path in [
            "subscriptions/sub-1/providers/Microsoft.CognitiveServices/accounts",
            "subscriptions/sub-1/resourceGroups/other/providers/Microsoft.CognitiveServices/accounts/aoai",
            "subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts",
            "subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts/other",
        ] {
            assert!(client.validate_url(&format!("{MANAGEMENT_RESOURCE}{path}?api-version={COGNITIVE_API_VERSION}")).is_err());
        }
        let grouped = CollectionOptions {
            resource_group: Some("rg".into()),
            ..Default::default()
        };
        assert_eq!(grouped.accounts_url("sub-1"), "https://management.azure.com/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts?api-version=2023-05-01");
        assert!(grouped.validate(2).is_err());
        assert!(CollectionOptions {
            account: Some("aoai".into()),
            ..Default::default()
        }
        .validate(1)
        .is_err());
        for name in [
            "",
            "..",
            "../other",
            "rg?query",
            "rg#fragment",
            "rg%2Fother",
        ] {
            assert!(CollectionOptions {
                resource_group: Some(name.into()),
                ..Default::default()
            }
            .validate(1)
            .is_err());
        }
    }

    #[tokio::test]
    async fn inventory_only_cannot_request_reservations() {
        let client = client(CollectionOptions {
            inventory_only: true,
            ..Default::default()
        });
        assert!(client.get_json("https://management.azure.com/providers/Microsoft.Capacity/reservationOrders?api-version=2022-11-01").await.is_err());
        assert!(client.get_json("https://management.azure.com/providers/Microsoft.Capacity/reservationOrders/order/reservations?api-version=2022-11-01").await.is_err());
        assert!(client.auth.token.lock().await.is_none());
    }

    #[test]
    fn explicit_orders_disable_tenant_wide_reservation_discovery() {
        let client = client(CollectionOptions {
            reservation_orders: vec!["00000000-0000-0000-0000-000000000001".into()],
            ..Default::default()
        });
        assert!(client.validate_url("https://management.azure.com/providers/Microsoft.Capacity/reservationOrders?api-version=2022-11-01").is_err());
        assert!(client.validate_url("https://management.azure.com/providers/Microsoft.Capacity/reservationOrders/00000000-0000-0000-0000-000000000001/reservations?api-version=2022-11-01").is_ok());
        assert!(client.validate_url("https://management.azure.com/providers/Microsoft.Capacity/reservationOrders/00000000-0000-0000-0000-000000000002/reservations?api-version=2022-11-01").is_err());
    }

    #[test]
    fn account_name_does_not_determine_the_api_version() {
        let options = CollectionOptions {
            resource_group: Some("rg".into()),
            account: Some("deployments".into()),
            ..Default::default()
        };
        let url = options.accounts_url("sub-1");
        assert!(client(options).validate_url(&url).is_ok());
    }

    #[test]
    fn published_roles_grant_only_the_documented_reads() {
        let inventory: Value = serde_json::from_str(include_str!(
            "../../../permissions/ptu-inventory-reader.json"
        ))
        .unwrap();
        let discovery: Value = serde_json::from_str(include_str!(
            "../../../permissions/ptu-subscription-reader.json"
        ))
        .unwrap();
        assert_eq!(
            inventory["Actions"],
            serde_json::json!([
                "Microsoft.CognitiveServices/accounts/read",
                "Microsoft.CognitiveServices/accounts/deployments/read",
                "Microsoft.Insights/metrics/read",
            ])
        );
        assert_eq!(
            discovery["Actions"],
            serde_json::json!(["Microsoft.Resources/subscriptions/read"])
        );
        for role in [inventory, discovery] {
            assert_eq!(role["DataActions"], serde_json::json!([]));
            assert_eq!(role["NotActions"], serde_json::json!([]));
        }
    }

    #[test]
    fn deployment_creation_uses_only_valid_deployment_system_data() {
        let account = serde_json::json!({"id":"/accounts/a","systemData":{"createdAt":"2020-01-01T00:00:00Z"}});
        let mut raw =
            serde_json::json!({"id":"/deployments/d","sku":{"name":"ProvisionedManaged"}});
        let parse = |raw| parse_deployment(&account, raw, "sub").unwrap().unwrap();
        assert_eq!(parse(raw.clone()).created_at, None);
        raw["systemData"] = serde_json::json!({"createdAt":"2026-01-02T03:04:05Z"});
        let mut deployment = parse(raw.clone());
        let date = "2026-01-02T03:04:05Z".parse::<Timestamp>().unwrap();
        assert_eq!(deployment.created_at, Some(date));
        deployment.raw = Value::Null;
        assert_eq!(
            serde_json::to_value(deployment).unwrap()["createdAt"],
            "2026-01-02T03:04:05Z"
        );
        for value in [
            serde_json::json!("invalid"),
            serde_json::json!(123),
            serde_json::json!("9999-01-01T00:00:00Z"),
        ] {
            raw["systemData"]["createdAt"] = value;
            let deployment = parse(raw.clone());
            assert!(deployment.created_at.is_none());
            assert!(deployment.creation_date_warning.is_some());
        }
    }

    #[test]
    fn only_parses_provisioned_deployments() {
        let account: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/azure/cognitive-account.json"
        ))
        .unwrap();
        let deployment: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/azure/cognitive-deployment.json"
        ))
        .unwrap();
        let parsed = parse_deployment(&account, deployment.clone(), "fallback")
            .unwrap()
            .unwrap();
        assert_eq!(parsed.model.as_deref(), Some("gpt-4o"));
        assert_eq!(parsed.capacity, Some(50));
        assert_eq!(parsed.sku, "ProvisionedManaged");
        assert_eq!(parsed.raw, deployment);

        let mut standard = parsed.raw.clone();
        standard["sku"]["name"] = Value::String("Standard".into());
        assert!(parse_deployment(&account, standard, "fallback")
            .unwrap()
            .is_none());
    }

    #[test]
    fn parses_only_openai_ptu_reservations_without_defaults() {
        let value: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/azure/reservation.json"
        ))
        .unwrap();
        let parsed = parse_reservation("/providers/Microsoft.Capacity/reservationOrders/o1", value)
            .unwrap()
            .unwrap();
        assert_eq!(parsed.quantity, Some(100));
        assert_eq!(parsed.model.as_deref(), Some("gpt-4o"));
        assert_eq!(parsed.applied_scope_type, AppliedScopeType::Single);
        assert_eq!(parsed.applied_scopes[0].subscription_id, "sub-1");

        let mut incompatible = parsed.raw.clone();
        incompatible["properties"]["reservedResourceType"] =
            Value::String("VirtualMachines".into());
        assert!(parse_reservation(
            "/providers/Microsoft.Capacity/reservationOrders/o1",
            incompatible
        )
        .unwrap()
        .is_none());
    }
}
