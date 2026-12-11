//! Cloudflare's v4 JSON read into our types: the envelope
//! `{success, errors, result, result_info}`
//! (https://developers.cloudflare.com/fundamentals/api/how-to/make-api-calls/),
//! its errors, its rate-limit headers, and the REST lists.

use super::{Account, PagesProject, Worker, Zone};
use crate::api::RateLimit;
use crate::https::Response;
use crate::model::{https_url, DeployState, Deployment};
use crate::text::one_line;
use crate::time::parse_ms;
use crate::wire::{json, lenient_i64};
use crate::Error;
use serde::de::DeserializeOwned;
use serde::Deserialize;

/// Error codes Cloudflare answered for a made-up token in a probe on
/// 2026-12-11 (`1000` "Invalid API Token" with 401, `9109` "Invalid access
/// token" with 403). They are not documented as a list; a 403 with one of
/// them is read as a dead token, any other 403 as a missing permission.
const DEAD_TOKEN_CODES: [i64; 2] = [1000, 9109];

#[derive(Deserialize)]
struct ErrorItem {
    #[serde(default, deserialize_with = "lenient_i64")]
    code: Option<i64>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct Envelope<T> {
    #[serde(default)]
    success: Option<bool>,
    #[serde(default)]
    errors: Vec<ErrorItem>,
    result: Option<T>,
    #[serde(default)]
    result_info: Option<ResultInfo>,
}

/// One page of a list: its items and paging facts.
pub(super) type Page<T> = Result<(Vec<T>, Option<ResultInfo>), Error>;

/// Paging facts of a list answer.
#[derive(Deserialize, Default, Clone, Copy)]
pub(super) struct ResultInfo {
    #[serde(default, deserialize_with = "lenient_i64")]
    pub(super) total_pages: Option<i64>,
}

/// The `result` of a 2xx answer and its paging facts; a `success: false`
/// or a missing result is unexpected.
pub(super) fn result<T: DeserializeOwned>(
    response: &Response,
) -> Result<(T, Option<ResultInfo>), Error> {
    let envelope: Envelope<T> = json(response.status, &response.body)?;
    if envelope.success == Some(false) {
        return Err(Error::Unexpected {
            status: response.status,
            message: first_message(&envelope.errors),
        });
    }
    let result = envelope
        .result
        .ok_or_else(|| Error::unreadable(response.status, "the answer holds no result"))?;
    Ok((result, envelope.result_info))
}

fn first_message(errors: &[ErrorItem]) -> String {
    errors
        .iter()
        .filter_map(|error| error.message.as_deref())
        .map(one_line)
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| "no reason given".into())
}

/// The error for a non-2xx answer, from `errors[0]`.
pub(super) fn describe(response: &Response) -> Error {
    #[derive(Deserialize)]
    struct Body {
        #[serde(default)]
        errors: Vec<ErrorItem>,
    }
    let errors = serde_json::from_slice::<Body>(&response.body)
        .map(|body| body.errors)
        .unwrap_or_default();
    let dead = errors.iter().any(|error| {
        error
            .code
            .is_some_and(|code| DEAD_TOKEN_CODES.contains(&code))
    });
    if response.status == 403 && dead {
        return Error::ConnectAgain;
    }
    Error::from_status(response.status, first_message(&errors))
}

/// `Ratelimit: "default";r=50;t=30` (remaining, seconds to reset) and
/// `Ratelimit-Policy: "burst";q=100;w=60` (quota)
/// (https://developers.cloudflare.com/fundamentals/api/reference/limits/).
pub(super) fn rate_limit(response: &Response, _now_epoch: u64) -> Option<RateLimit> {
    let param = |header: &str, key: &str| -> Option<u64> {
        response.header(header)?.split(';').find_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            (name == key).then(|| value.trim().parse().ok())?
        })
    };
    let rate = RateLimit {
        limit: param("ratelimit-policy", "q"),
        remaining: param("ratelimit", "r"),
        reset_in_secs: param("ratelimit", "t"),
    };
    (rate != RateLimit::default()).then_some(rate)
}

/// `GET /user/tokens/verify`: the token's status word and expiry in ms.
pub(super) fn parse_verify(response: &Response) -> Result<(String, Option<i64>), Error> {
    #[derive(Deserialize)]
    struct Verify {
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        expires_on: Option<String>,
    }
    let (verify, _) = result::<Verify>(response)?;
    Ok((
        verify.status.unwrap_or_default(),
        verify.expires_on.as_deref().and_then(parse_ms),
    ))
}

pub(super) fn parse_accounts(
    response: &Response,
) -> Result<(Vec<Account>, Option<ResultInfo>), Error> {
    #[derive(Deserialize)]
    struct Item {
        id: String,
        #[serde(default)]
        name: Option<String>,
    }
    let (items, info) = result::<Vec<Item>>(response)?;
    let accounts = items
        .into_iter()
        .map(|item| Account {
            id: one_line(&item.id),
            name: one_line(item.name.as_deref().unwrap_or_default()),
        })
        .collect();
    Ok((accounts, info))
}

pub(super) fn parse_zones(response: &Response) -> Result<(Vec<Zone>, Option<ResultInfo>), Error> {
    #[derive(Deserialize)]
    struct Item {
        id: String,
        name: String,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        plan: Option<Plan>,
    }
    #[derive(Deserialize)]
    struct Plan {
        #[serde(default)]
        legacy_id: Option<String>,
        #[serde(default)]
        name: Option<String>,
    }
    let (items, info) = result::<Vec<Item>>(response)?;
    let zones = items
        .into_iter()
        .map(|item| Zone {
            id: one_line(&item.id),
            name: one_line(&item.name),
            status: one_line(item.status.as_deref().unwrap_or_default()),
            plan: item
                .plan
                .and_then(|plan| plan.legacy_id.or(plan.name))
                .map(|text| one_line(&text)),
        })
        .collect();
    Ok((zones, info))
}

pub(super) fn parse_workers(
    response: &Response,
) -> Result<(Vec<Worker>, Option<ResultInfo>), Error> {
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        id: Option<String>,
        name: String,
        #[serde(default)]
        created_on: Option<String>,
        #[serde(default)]
        deployed_on: Option<String>,
    }
    let (items, info) = result::<Vec<Item>>(response)?;
    let workers = items
        .into_iter()
        .map(|item| Worker {
            id: item.id.map(|text| one_line(&text)),
            name: one_line(&item.name),
            created_ms: item.created_on.as_deref().and_then(parse_ms),
            deployed_ms: item.deployed_on.as_deref().and_then(parse_ms),
        })
        .collect();
    Ok((workers, info))
}

/// `GET .../workers/scripts/{name}/deployments`: `result.deployments`,
/// newest first; the first one serves traffic.
pub(super) fn parse_worker_deployments(
    response: &Response,
) -> Result<(Vec<Deployment>, Option<ResultInfo>), Error> {
    #[derive(Deserialize)]
    struct Result {
        #[serde(default)]
        deployments: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        id: String,
        #[serde(default)]
        created_on: Option<String>,
        #[serde(default)]
        annotations: Option<Annotations>,
    }
    #[derive(Deserialize)]
    struct Annotations {
        #[serde(default, rename = "workers/message")]
        message: Option<String>,
    }
    let (body, info) = result::<Result>(response)?;
    let deployments = body
        .deployments
        .into_iter()
        .map(|item| Deployment {
            id: one_line(&item.id),
            state: DeployState::Other("previous".into()),
            environment: None,
            url: None,
            created_ms: item.created_on.as_deref().and_then(parse_ms),
            branch: None,
            commit: None,
            message: item
                .annotations
                .and_then(|annotations| annotations.message)
                .map(|text| one_line(&text)),
        })
        .collect();
    Ok((deployments, info))
}

/// A Pages deployment as Cloudflare sends it, alone or inside a project.
#[derive(Deserialize)]
struct PagesDeploymentWire {
    id: String,
    #[serde(default)]
    environment: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    created_on: Option<String>,
    #[serde(default)]
    latest_stage: Option<Stage>,
    #[serde(default)]
    deployment_trigger: Option<Trigger>,
}

#[derive(Deserialize)]
struct Stage {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Deserialize)]
struct Trigger {
    #[serde(default)]
    metadata: Option<TriggerMetadata>,
}

#[derive(Deserialize)]
struct TriggerMetadata {
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    commit_hash: Option<String>,
    #[serde(default)]
    commit_message: Option<String>,
}

impl From<PagesDeploymentWire> for Deployment {
    fn from(wire: PagesDeploymentWire) -> Deployment {
        let stage = wire.latest_stage.unwrap_or(Stage {
            name: None,
            status: None,
        });
        let metadata = wire.deployment_trigger.and_then(|trigger| trigger.metadata);
        let (branch, commit, message) = match metadata {
            Some(meta) => (meta.branch, meta.commit_hash, meta.commit_message),
            None => (None, None, None),
        };
        Deployment {
            id: one_line(&wire.id),
            state: pages_state(
                stage.name.as_deref().unwrap_or_default(),
                stage.status.as_deref().unwrap_or_default(),
            ),
            environment: wire.environment.map(|text| one_line(&text)),
            url: wire.url.as_deref().and_then(https_url),
            created_ms: wire.created_on.as_deref().and_then(parse_ms),
            branch: branch.map(|text| one_line(&text)),
            commit: commit.map(|text| one_line(&text)),
            message: message.map(|text| one_line(&text)),
        }
    }
}

/// A Pages deployment's state from its latest stage: `queued`,
/// `initialize`, `clone_repo`, `build` or `deploy`, with `success`,
/// `idle`, `active`, `failure`, `canceled` or `skipped`.
pub(super) fn pages_state(stage: &str, status: &str) -> DeployState {
    match (stage, status) {
        (_, "failure") => DeployState::Failed,
        (_, "canceled") => DeployState::Canceled,
        (_, "skipped") => DeployState::Skipped,
        ("deploy", "success") => DeployState::Ready,
        ("queued", _) => DeployState::Queued,
        ("initialize" | "clone_repo" | "build" | "deploy", _) => DeployState::Building,
        (stage, status) => DeployState::Other(one_line(&format!("{stage} {status}"))),
    }
}

pub(super) fn parse_pages_projects(
    response: &Response,
) -> Result<(Vec<PagesProject>, Option<ResultInfo>), Error> {
    #[derive(Deserialize)]
    struct Item {
        name: String,
        #[serde(default)]
        subdomain: Option<String>,
        #[serde(default)]
        production_branch: Option<String>,
        #[serde(default)]
        latest_deployment: Option<PagesDeploymentWire>,
    }
    let (items, info) = result::<Vec<Item>>(response)?;
    let projects = items
        .into_iter()
        .map(|item| PagesProject {
            name: one_line(&item.name),
            subdomain: item.subdomain.map(|text| one_line(&text)),
            production_branch: item.production_branch.map(|text| one_line(&text)),
            latest: item.latest_deployment.map(Deployment::from),
        })
        .collect();
    Ok((projects, info))
}

pub(super) fn parse_pages_deployments(
    response: &Response,
) -> Result<(Vec<Deployment>, Option<ResultInfo>), Error> {
    let (items, info) = result::<Vec<PagesDeploymentWire>>(response)?;
    Ok((items.into_iter().map(Deployment::from).collect(), info))
}
