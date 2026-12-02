use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use ptu_core::usage::{DeploymentUsage, UsageAnalysis, UsageSample, UsageStatus, USAGE_METRIC};
use tokio::time::{timeout_at, Instant};

use super::*;

pub(super) const API_VERSION: &str = "2023-10-01";
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_DEPLOYMENTS: usize = 500;
const MAX_SAMPLES: usize = 169;

fn filter(name: &str) -> String {
    format!("ModelDeploymentName eq '{}'", name.replace('\'', "''"))
}

fn metrics_url(
    deployment: &Deployment,
    start: Timestamp,
    end: Timestamp,
    interval: &str,
) -> Result<String> {
    let mut url = url::Url::parse(&format!(
        "{MANAGEMENT_RESOURCE}{}/providers/Microsoft.Insights/metrics",
        deployment.account_id.trim_start_matches('/')
    ))?;
    url.query_pairs_mut()
        .append_pair("api-version", API_VERSION)
        .append_pair("metricnamespace", "Microsoft.CognitiveServices/accounts")
        .append_pair("metricnames", USAGE_METRIC)
        .append_pair("timespan", &format!("{}/{}", start, end))
        .append_pair("interval", interval)
        .append_pair("aggregation", "Average,Maximum")
        .append_pair("$filter", &filter(&deployment.name))
        .append_pair("ValidateDimensions", "true");
    Ok(url.into())
}

pub(super) fn validate_query(url: &url::Url) -> Result<()> {
    let mut params = BTreeMap::new();
    for (key, value) in url.query_pairs() {
        if params
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            bail!("duplicate metrics query parameter");
        }
    }
    if params.len() != 8
        || params.get("api-version").map(String::as_str) != Some(API_VERSION)
        || params.get("metricnamespace").map(String::as_str)
            != Some("Microsoft.CognitiveServices/accounts")
        || params.get("metricnames").map(String::as_str) != Some(USAGE_METRIC)
        || params.get("aggregation").map(String::as_str) != Some("Average,Maximum")
        || params.get("ValidateDimensions").map(String::as_str) != Some("true")
        || !matches!(
            params.get("interval").map(String::as_str),
            Some("PT1H" | "FULL")
        )
    {
        bail!("unapproved metrics query");
    }
    let dimension = params.get("$filter").context("missing deployment filter")?;
    let name = dimension
        .strip_prefix("ModelDeploymentName eq '")
        .and_then(|value| value.strip_suffix('\''))
        .context("invalid deployment filter")?;
    if name.is_empty()
        || name.len() > 256
        || name.replace("''", "").contains('\'')
        || name.chars().any(char::is_control)
    {
        bail!("invalid deployment filter");
    }
    let (start, end) = params
        .get("timespan")
        .and_then(|value| value.split_once('/'))
        .context("invalid metrics window")?;
    let start: Timestamp = start.parse()?;
    let end: Timestamp = end.parse()?;
    if end <= start || end - start > jiff::SignedDuration::from_hours((7) * 24) {
        bail!("metrics window must be at most seven days");
    }
    Ok(())
}

async fn request(client: &ArmClient, url: &str, deadline: Instant) -> Result<Value> {
    timeout_at(
        deadline.min(Instant::now() + Duration::from_secs(25)),
        async {
            let url = client.validate_url(url)?;
            #[cfg(test)]
            let url = if let Some(endpoint) = &client.metrics_test_endpoint {
                endpoint.join(&format!("{}?{}", url.path(), url.query().unwrap()))?
            } else {
                url
            };
            let mut retry = 0;
            loop {
                let token = client.auth.access_token().await?;
                let response = client
                    .http
                    .execute(client.get_request(url.clone(), &token)?)
                    .await
                    .map_err(|_| anyhow!("metrics transport failed"))?;
                let status = response.status();
                if status.is_success() {
                    return read_response(response).await;
                }
                if (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
                    && retry < client.max_retries
                {
                    let delay = retry_delay(&response, retry);
                    retry += 1;
                    client.report(
                        "usage",
                        format!("Metrics returned HTTP {status}; retrying read {retry}."),
                    );
                    sleep(delay).await;
                    continue;
                }
                return Err(ArmError {
                    status,
                    url: url.to_string(),
                    body: "Metrics response body omitted".into(),
                }
                .into());
            }
        },
    )
    .await
    .context("metrics request timed out")?
}

async fn read_response(mut response: reqwest::Response) -> Result<Value> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
    {
        bail!("metrics response exceeds size limit");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            bail!("metrics response exceeds size limit");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).context("invalid metrics JSON")
}

fn parse(
    value: &Value,
    deployment: &Deployment,
    start: Timestamp,
    end: Timestamp,
    interval: &str,
) -> Result<Vec<UsageSample>> {
    if value.get("error").is_some() || value.get("nextLink").is_some_and(|next| !next.is_null()) {
        bail!("metrics response contains an error or unexpected continuation");
    }
    let returned_interval = value["interval"]
        .as_str()
        .context("missing metrics interval")?;
    if returned_interval != interval
        && !(interval == "FULL" && matches!(returned_interval, "P7D" | "PT168H"))
    {
        bail!("unexpected metrics interval");
    }
    let values = value["value"]
        .as_array()
        .context("missing metrics values")?;
    if values.is_empty() {
        return Ok(vec![]);
    }
    if values.len() != 1
        || values[0]["name"]["value"] != USAGE_METRIC
        || values[0]["unit"] != "Percent"
    {
        bail!("unexpected metric or unit");
    }
    let metric = &values[0];
    if metric["errorCode"]
        .as_str()
        .is_some_and(|code| code != "Success")
    {
        bail!("Azure returned a metric error");
    }
    let series = metric["timeseries"]
        .as_array()
        .context("missing metric timeseries")?;
    if series.len() > 1 {
        bail!("ambiguous deployment metric timeseries");
    }
    let Some(series) = series.first() else {
        return Ok(vec![]);
    };
    if let Some(metadata) = series["metadatavalues"].as_array() {
        if metadata.len() > 1 {
            bail!("unexpected split metric dimensions");
        }
        for dimension in metadata {
            if dimension["name"]["value"]
                .as_str()
                .is_none_or(|name| !name.eq_ignore_ascii_case("ModelDeploymentName"))
                || dimension["value"].as_str() != Some(&deployment.name)
            {
                bail!("unexpected deployment metric dimension");
            }
        }
    }
    let data = series["data"]
        .as_array()
        .context("missing metric samples")?;
    if data.len() > if interval == "FULL" { 1 } else { MAX_SAMPLES } {
        bail!("metrics sample limit exceeded");
    }
    let earliest = start.round(
        jiff::TimestampRound::new()
            .smallest(jiff::Unit::Hour)
            .mode(jiff::RoundMode::Floor),
    )?;
    let mut timestamps = BTreeSet::new();
    let mut samples = Vec::new();
    for point in data {
        let timestamp: Timestamp = point["timeStamp"]
            .as_str()
            .context("missing sample timestamp")?
            .parse()?;
        if timestamp < earliest || timestamp >= end || !timestamps.insert(timestamp) {
            bail!("invalid or duplicate metric timestamp");
        }
        let number = |name| -> Result<Option<f64>> {
            let value = &point[name];
            if value.is_null() {
                return Ok(None);
            }
            let value = value
                .as_f64()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .context("invalid utilization")?;
            Ok(Some(value))
        };
        let average_percent = number("average")?;
        let peak_percent = number("maximum")?;
        if average_percent
            .zip(peak_percent)
            .is_some_and(|(average, peak)| average > peak)
        {
            bail!("average utilization exceeds maximum");
        }
        samples.push(UsageSample {
            timestamp,
            average_percent,
            peak_percent,
        });
    }
    samples.sort_by_key(|point| point.timestamp);
    Ok(samples)
}

fn failure(error: &anyhow::Error) -> (UsageStatus, &'static str) {
    match error.downcast_ref::<ArmError>().map(|error| error.status) {
        Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) =>
            (UsageStatus::Forbidden, "Metrics access denied. Grant Microsoft.Insights/metrics/read at the approved account scope."),
        Some(StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND) =>
            (UsageStatus::Unsupported, "The deployment metric or requested aggregation is unavailable for this account."),
        _ => (UsageStatus::Failed, "Usage collection failed, timed out, or returned invalid data. Run collection again to retry."),
    }
}

fn unavailable(deployment: &Deployment, status: UsageStatus, message: &str) -> DeploymentUsage {
    DeploymentUsage {
        deployment_id: deployment.id.clone(),
        capacity: deployment.capacity,
        status,
        average_percent: None,
        peak_percent: None,
        samples: vec![],
        warnings: vec![message.into()],
    }
}

async fn collect_deployment(
    client: &ArmClient,
    deployment: &Deployment,
    start: Timestamp,
    end: Timestamp,
    deadline: Instant,
) -> DeploymentUsage {
    let mut result = unavailable(deployment, UsageStatus::NoData, "");
    result.warnings.clear();
    let mut failed = None;
    for interval in ["PT1H", "FULL"] {
        let response = async {
            if Instant::now() >= deadline {
                bail!("usage collection deadline reached");
            }
            let url = metrics_url(deployment, start, end, interval)?;
            let value = request(client, &url, deadline).await?;
            parse(&value, deployment, start, end, interval)
        }
        .await;
        match response {
            Ok(samples) if interval == "PT1H" => result.samples = samples,
            Ok(samples) => {
                if let Some(sample) = samples.first() {
                    result.average_percent = sample.average_percent;
                    result.peak_percent = sample.peak_percent;
                }
            }
            Err(error) => {
                let (status, warning) = failure(&error);
                result.warnings.push(format!("{interval}: {warning}"));
                failed = Some(status);
                if status == UsageStatus::Forbidden {
                    break;
                }
            }
        }
    }
    let observed = result
        .samples
        .iter()
        .filter(|point| point.average_percent.is_some() && point.peak_percent.is_some())
        .count();
    let any_data = result.average_percent.is_some()
        || result.peak_percent.is_some()
        || result
            .samples
            .iter()
            .any(|point| point.average_percent.is_some() || point.peak_percent.is_some());
    // Azure can align hourly buckets to UTC hours or to the query start.
    let offset = result.samples.first().map_or(0, |sample| {
        (start.as_millisecond() - sample.timestamp.as_millisecond()).rem_euclid(3_600_000)
    });
    let expected = ((end - start).as_millis() + i128::from(offset) + 3_599_999) / 3_600_000;
    result.status = if !any_data {
        failed.unwrap_or(UsageStatus::NoData)
    } else if failed.is_some()
        || observed < expected as usize
        || result.average_percent.is_none()
        || result.peak_percent.is_none()
    {
        UsageStatus::Partial
    } else {
        UsageStatus::Available
    };
    result
}

pub(super) async fn collect(
    client: &ArmClient,
    deployments: &[Deployment],
    end: Timestamp,
    deadline: Instant,
) -> UsageAnalysis {
    let start = end - jiff::SignedDuration::from_hours((7) * 24);
    let deadline = deadline.min(Instant::now() + Duration::from_secs(120));
    let mut accounts = BTreeMap::<String, Vec<Deployment>>::new();
    let mut results = Vec::new();
    for (index, deployment) in deployments.iter().enumerate() {
        if index < MAX_DEPLOYMENTS {
            accounts
                .entry(deployment.account_id.clone())
                .or_default()
                .push(deployment.clone());
        } else {
            results.push(unavailable(
                deployment,
                UsageStatus::Failed,
                "Usage collection limit reached; narrow the inventory scope and collect again.",
            ));
        }
    }
    if !deployments.is_empty() {
        client.report(
            "usage",
            format!(
                "Reading seven days of deployment utilization for {} PTU deployments.",
                deployments.len()
            ),
        );
    }
    let collected = stream::iter(accounts.into_values())
        .map(|deployments| {
            let client = client.clone();
            async move {
                let mut results = Vec::new();
                let mut denied = false;
                for deployment in deployments {
                    let result = if denied {
                        unavailable(
                            &deployment,
                            UsageStatus::Forbidden,
                            "Metrics access denied for this account. Grant Microsoft.Insights/metrics/read.",
                        )
                    } else {
                        collect_deployment(&client, &deployment, start, end, deadline).await
                    };
                    denied |= result.status == UsageStatus::Forbidden;
                    results.push(result);
                }
                results
            }
        })
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
    results.extend(collected.into_iter().flatten());
    results.sort_by(|a, b| a.deployment_id.cmp(&b.deployment_id));
    UsageAnalysis {
        start,
        end,
        interval: "PT1H".into(),
        metric: USAGE_METRIC.into(),
        deployments: results,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        matchers::{method, query_param},
        Mock, MockServer, ResponseTemplate,
    };

    fn deployment(account: &str, name: &str) -> Deployment {
        let account_id = format!("/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.CognitiveServices/accounts/{account}");
        serde_json::from_value(json!({
            "id": format!("{account_id}/deployments/{name}"), "name": name,
            "accountId": account_id, "accountName": account,
            "scope": {"subscriptionId": "sub-1", "resourceGroup": "rg"},
            "sku": "ProvisionedManaged", "region": "eastus", "capacity": 50
        }))
        .unwrap()
    }

    fn window() -> (Timestamp, Timestamp) {
        let end = "2026-10-06T12:00:00Z".parse::<Timestamp>().unwrap();
        (end - jiff::SignedDuration::from_hours((7) * 24), end)
    }

    fn response(interval: &str, data: Value) -> Value {
        json!({
            "interval": interval,
            "value": [{
                "name": {"value": USAGE_METRIC}, "unit": "Percent", "errorCode": "Success",
                "timeseries": [{"metadatavalues": [{"name": {"value": "ModelDeploymentName"}, "value": "prod"}], "data": data}]
            }]
        })
    }

    async fn client(server: &MockServer) -> ArmClient {
        let mut client = crate::tests::client(CollectionOptions {
            inventory_only: true,
            ..Default::default()
        });
        client.metrics_test_endpoint = Some(url::Url::parse(&server.uri()).unwrap());
        *client.auth.token.lock().await = Some(CachedToken {
            value: "test-only-token".into(),
            expires_at: SystemTime::now() + Duration::from_secs(3600),
        });
        client
    }

    #[test]
    fn metrics_queries_preserve_scope_and_reject_unapproved_parameters() {
        let deployment = deployment("aoai", "pro'd");
        let (start, end) = window();
        let url = metrics_url(&deployment, start, end, "PT1H").unwrap();
        let client = crate::tests::client(CollectionOptions {
            resource_group: Some("rg".into()),
            account: Some("aoai".into()),
            inventory_only: true,
            ..Default::default()
        });
        assert!(client.validate_url(&url).is_ok());
        assert!(url::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .any(|(key, value)| key == "$filter" && value == "ModelDeploymentName eq 'pro''d'"));
        for invalid in [
            url.replace("sub-1", "sub-2"),
            url.replace("/rg/", "/other/"),
            url.replace("/aoai/", "/other/"),
            url.replace("management.azure.com", "example.com"),
            url.replace("2023-10-01", "2024-01-01"),
            url.replace("PT1H", "PT1M"),
            url.replace(USAGE_METRIC, "AzureOpenAIRequests"),
            url.replace("Average%2CMaximum", "Total"),
            format!("{url}&top=100"),
            format!("{url}&interval=FULL"),
            url.replace("2026-09-29", "2026-09-28"),
            url.replace(
                "ModelDeploymentName+eq+%27pro%27%27d%27",
                "ModelDeploymentName+eq+%27%2A%27+or+Region+eq+%27%2A%27",
            ),
        ] {
            assert!(client.validate_url(&invalid).is_err(), "{invalid}");
        }
        let request = client
            .get_request(client.validate_url(&url).unwrap(), "test")
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::GET);
    }

    #[test]
    fn metric_parser_preserves_zeroes_nulls_and_over_capacity_and_rejects_bad_series() {
        let deployment = deployment("aoai", "prod");
        let (start, end) = window();
        let value = response(
            "PT1H",
            json!([
                {"timeStamp": start + jiff::SignedDuration::from_hours(2), "average": 110, "maximum": 125},
                {"timeStamp": start, "average": 0, "maximum": 0},
                {"timeStamp": start + jiff::SignedDuration::from_hours(1)}
            ]),
        );
        let samples = parse(&value, &deployment, start, end, "PT1H").unwrap();
        assert_eq!(samples[0].average_percent, Some(0.0));
        assert_eq!(samples[1].average_percent, None);
        assert_eq!(samples[2].peak_percent, Some(125.0));
        for (pointer, invalid) in [
            ("/value/0/unit", json!("Count")),
            ("/value/0/errorCode", json!("BadArgument")),
            (
                "/value/0/timeseries/0/metadatavalues/0/value",
                json!("other"),
            ),
            ("/value/0/timeseries/0/data/0/average", json!(-1)),
            ("/value/0/timeseries/0/data/0/maximum", json!(1)),
            ("/value/0/timeseries/0/data/0/timeStamp", json!(end)),
            ("/value/0/timeseries/0/data/0/timeStamp", json!(start)),
            ("/interval", json!("PT1M")),
        ] {
            let mut bad = value.clone();
            *bad.pointer_mut(pointer).unwrap() = invalid;
            assert!(
                parse(&bad, &deployment, start, end, "PT1H").is_err(),
                "{pointer}"
            );
        }
        let mut bad = value.clone();
        bad["value"][0]["timeseries"]
            .as_array_mut()
            .unwrap()
            .push(value["value"][0]["timeseries"][0].clone());
        assert!(parse(&bad, &deployment, start, end, "PT1H").is_err());
    }

    #[tokio::test]
    async fn inventory_only_metrics_use_full_period_aggregates_not_average_of_hourly_averages() {
        let server = MockServer::start().await;
        let client = client(&server).await;
        let (start, end) = window();
        Mock::given(method("GET"))
            .and(query_param("interval", "PT1H"))
            .and(query_param("$filter", "ModelDeploymentName eq 'prod'"))
            .and(query_param("aggregation", "Average,Maximum"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response(
                "PT1H",
                json!([
                    {"timeStamp": start, "average": 0, "maximum": 0},
                    {"timeStamp": start + jiff::SignedDuration::from_hours(2), "average": 80, "maximum": 125}
                ]),
            )))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(query_param("interval", "FULL"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response(
                "FULL",
                json!([
                    {"timeStamp": start, "average": 30, "maximum": 125}
                ]),
            )))
            .expect(1)
            .mount(&server)
            .await;
        let result = collect(
            &client,
            &[deployment("aoai", "prod")],
            end,
            Instant::now() + Duration::from_secs(5),
        )
        .await;
        let usage = &result.deployments[0];
        assert_eq!(usage.status, UsageStatus::Partial);
        assert_eq!(usage.average_percent, Some(30.0));
        assert_eq!(usage.estimate_ptu(usage.peak_percent), Some(62.5));
        assert_eq!(usage.samples.len(), 2);
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| !request.url.path().contains("reservation")));
        server.verify().await;
    }

    #[tokio::test]
    async fn same_names_in_other_accounts_are_collected_and_denials_are_not_repeated_per_account() {
        let server = MockServer::start().await;
        let client = client(&server).await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(403).set_body_string("private-error-marker"))
            .expect(2)
            .mount(&server)
            .await;
        let (_, end) = window();
        let result = collect(
            &client,
            &[
                deployment("one", "prod"),
                deployment("one", "other"),
                deployment("two", "prod"),
            ],
            end,
            Instant::now() + Duration::from_secs(5),
        )
        .await;
        assert_eq!(result.deployments.len(), 3);
        assert!(result
            .deployments
            .iter()
            .all(|usage| usage.status == UsageStatus::Forbidden));
        assert_ne!(
            result.deployments[0].deployment_id,
            result.deployments[2].deployment_id
        );
        assert!(!serde_json::to_string(&result)
            .unwrap()
            .contains("private-error-marker"));
        server.verify().await;
    }

    #[tokio::test]
    async fn failed_summary_retains_hourly_data_and_retries_are_bounded() {
        let server = MockServer::start().await;
        let client = client(&server).await;
        let (start, end) = window();
        Mock::given(method("GET"))
            .and(query_param("interval", "PT1H"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response(
                "PT1H",
                json!([
                    {"timeStamp": start, "average": 0, "maximum": 0}
                ]),
            )))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(query_param("interval", "FULL"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
            .expect(6)
            .mount(&server)
            .await;
        let result = collect(
            &client,
            &[deployment("aoai", "prod")],
            end,
            Instant::now() + Duration::from_secs(5),
        )
        .await;
        let usage = &result.deployments[0];
        assert_eq!(usage.status, UsageStatus::Partial);
        assert_eq!(usage.average_percent, None);
        assert_eq!(usage.samples[0].average_percent, Some(0.0));
        assert_eq!(usage.warnings.len(), 1);
        server.verify().await;
    }

    #[tokio::test]
    async fn deadlines_no_data_unsupported_oversize_and_redirects_remain_explicit() {
        let (_, end) = window();
        for status in [200, 400, 302] {
            let server = MockServer::start().await;
            let client = client(&server).await;
            for interval in ["PT1H", "FULL"] {
                Mock::given(method("GET"))
                    .and(query_param("interval", interval))
                    .respond_with(
                        ResponseTemplate::new(status)
                            .set_body_json(json!({"interval":interval,"value":[]})),
                    )
                    .mount(&server)
                    .await;
            }
            let result = collect(
                &client,
                &[deployment("aoai", "prod")],
                end,
                Instant::now() + Duration::from_secs(5),
            )
            .await;
            assert_eq!(
                result.deployments[0].status,
                match status {
                    200 => UsageStatus::NoData,
                    400 => UsageStatus::Unsupported,
                    _ => UsageStatus::Failed,
                }
            );
        }
        let server = MockServer::start().await;
        let client = client(&server).await;
        let result = collect(&client, &[deployment("aoai", "prod")], end, Instant::now()).await;
        assert_eq!(result.deployments[0].status, UsageStatus::Failed);
        assert!(server.received_requests().await.unwrap().is_empty());
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("x".repeat(MAX_RESPONSE_BYTES + 1)),
            )
            .mount(&server)
            .await;
        let result = collect(
            &client,
            &[deployment("aoai", "prod")],
            end,
            Instant::now() + Duration::from_secs(5),
        )
        .await;
        assert_eq!(result.deployments[0].status, UsageStatus::Failed);
    }

    #[tokio::test]
    async fn complete_zero_usage_is_available_with_query_aligned_hourly_buckets() {
        let server = MockServer::start().await;
        let client = client(&server).await;
        let (start, end) = window();
        let start = start + jiff::SignedDuration::from_mins(17);
        let end = end + jiff::SignedDuration::from_mins(17);
        let samples = (0..168)
            .map(|hour| {
                json!({
                    "timeStamp": start + jiff::SignedDuration::from_hours(hour), "average": 0, "maximum": 0
                })
            })
            .collect::<Vec<_>>();
        for (interval, samples) in [
            ("PT1H", json!(samples)),
            ("FULL", json!([{"timeStamp":start,"average":0,"maximum":0}])),
        ] {
            Mock::given(method("GET"))
                .and(query_param("interval", interval))
                .respond_with(ResponseTemplate::new(200).set_body_json(response(interval, samples)))
                .mount(&server)
                .await;
        }
        let usage = collect_deployment(
            &client,
            &deployment("aoai", "prod"),
            start,
            end,
            Instant::now() + Duration::from_secs(5),
        )
        .await;
        assert_eq!(usage.status, UsageStatus::Available);
        assert_eq!(usage.average_percent, Some(0.0));
        assert_eq!(usage.samples.len(), 168);
    }

    #[tokio::test]
    async fn expired_usage_budget_preserves_completed_requests_and_all_deployment_identities() {
        let server = MockServer::start().await;
        let client = client(&server).await;
        let (start, end) = window();
        Mock::given(method("GET"))
            .and(query_param("interval", "PT1H"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response(
                "PT1H",
                json!([
                    {"timeStamp":start,"average":25,"maximum":50}
                ]),
            )))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(query_param("interval", "FULL"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
            .mount(&server)
            .await;
        let result = collect(
            &client,
            &[deployment("aoai", "prod")],
            end,
            Instant::now() + Duration::from_secs(1),
        )
        .await;
        assert_eq!(result.deployments[0].status, UsageStatus::Partial);
        assert_eq!(result.deployments[0].samples[0].average_percent, Some(25.0));
        assert_eq!(result.deployments[0].average_percent, None);
        let deployments = (0..501)
            .map(|index| deployment("aoai", &format!("prod-{index}")))
            .collect::<Vec<_>>();
        let result = collect(&client, &deployments, end, Instant::now()).await;
        assert_eq!(result.deployments.len(), deployments.len());
        assert!(result.deployments.iter().any(|usage| usage
            .warnings
            .iter()
            .any(|warning| warning.contains("limit reached"))));
    }
}
