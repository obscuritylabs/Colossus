use crate::MAX_ACTIVE_WATCH_STREAMS;
use crate::auth::{
    MAX_CONCURRENT_AUTHENTICATED_DECODES, MAX_CONCURRENT_AUTHENTICATED_DECODES_PER_APPLICATION,
};
use crate::server::{
    MAX_ACCEPTED_CONNECTIONS, MAX_CONCURRENT_REQUESTS_PER_CONNECTION, MAX_CONCURRENT_STREAMS,
    MAX_CONNECTION_AGE, MAX_GLOBAL_CONCURRENT_REQUESTS, MAX_REQUEST_MESSAGE_BYTES,
    MAX_REQUEST_SETUP_DURATION, MAX_RESPONSE_MESSAGE_BYTES, RESERVED_UNARY_REQUEST_HEADROOM,
};
use colossus_api::{
    CallerContext, PLAN_CONTINUATION_CAPABILITY, SESSION_ACTIVITY_CAPABILITY, scopes,
};
use colossus_api_proto::v1alpha1::{
    ApiLimit, Capability, ConfiguredModelProfile, DeploymentMode, GetReadinessRequest,
    GetReadinessResponse, GetServerInfoRequest, GetServerInfoResponse, ReadinessCheck,
    ReadinessStatus, ServerInfo, system_service_server::SystemService,
};
use prost_types::Timestamp;
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tonic::{Request, Response, Status};

const API_PACKAGE: &str = "colossus.api.v1alpha1";

/// Credential-free server identity and compatibility metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemMetadata {
    /// Stable UUID-form instance identifier.
    pub instance_id: String,
    /// Colossus semantic version.
    pub server_version: String,
    /// Active runtime placement.
    pub deployment_mode: DeploymentMode,
}

/// One bounded caller-visible readiness result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicReadiness {
    /// Aggregate status.
    pub status: ReadinessStatus,
    /// Bounded checks with no raw adapter errors.
    pub checks: Vec<ReadinessCheck>,
}

/// Supplies safe readiness without exposing diagnostic internals.
pub trait ReadinessProvider: Send + Sync {
    /// Return a caller-authorized readiness snapshot.
    fn readiness(&self, caller: &CallerContext) -> PublicReadiness;
}

/// Supplies configured model metadata without resolving credentials or making effects.
pub trait ModelCatalogProvider: Send + Sync {
    /// Return at most 256 profiles, with only the caller's authorized default roles.
    fn model_profiles(&self, caller: &CallerContext) -> Vec<ConfiguredModelProfile>;
}

/// Fixed readiness provider useful for tests, sidecars, and embedded composition.
#[derive(Clone, Debug)]
pub struct FixedReadiness(PublicReadiness);

impl FixedReadiness {
    /// Construct a fixed snapshot.
    pub fn new(readiness: PublicReadiness) -> Self {
        Self(readiness)
    }

    /// Construct a ready snapshot.
    pub fn ready() -> Self {
        Self(PublicReadiness {
            status: ReadinessStatus::Ready,
            checks: vec![ReadinessCheck {
                name: "runtime".into(),
                status: ReadinessStatus::Ready as i32,
                detail: "the runtime can accept work".into(),
            }],
        })
    }
}

impl ReadinessProvider for FixedReadiness {
    fn readiness(&self, _caller: &CallerContext) -> PublicReadiness {
        self.0.clone()
    }
}

/// Authenticated implementation of the public system service.
#[derive(Clone)]
pub struct SystemServiceAdapter {
    metadata: SystemMetadata,
    readiness: Arc<dyn ReadinessProvider>,
    application_limits: Vec<ApiLimit>,
    plugin_discovery: bool,
    workflows: bool,
    policy_posture: bool,
    tool_interfaces: Option<Arc<dyn colossus_api::AgentRunApi>>,
    prompt_prediction: bool,
    session_transcript: bool,
    thread_summaries: bool,
    agent_communication: bool,
    human_terminals: bool,
    model_catalog: Option<Arc<dyn ModelCatalogProvider>>,
}

impl SystemServiceAdapter {
    /// Compose metadata and a bounded readiness provider.
    pub fn new(metadata: SystemMetadata, readiness: Arc<dyn ReadinessProvider>) -> Self {
        Self {
            metadata,
            readiness,
            application_limits: default_application_limits(),
            plugin_discovery: false,
            workflows: false,
            policy_posture: false,
            tool_interfaces: None,
            prompt_prediction: false,
            session_transcript: false,
            thread_summaries: false,
            agent_communication: false,
            human_terminals: false,
            model_catalog: None,
        }
    }

    /// Advertise terminals only after explicit native host opt-in.
    pub fn with_human_terminals(mut self, enabled: bool) -> Self {
        self.human_terminals = enabled;
        self
    }

    /// Replace application-resource limits with values enforced by the host.
    pub fn with_application_limits(mut self, limits: Vec<ApiLimit>) -> Self {
        self.application_limits = limits;
        self
    }

    /// Add safe, caller-scoped model discovery to authenticated compatibility metadata.
    pub fn with_model_catalog(mut self, catalog: Arc<dyn ModelCatalogProvider>) -> Self {
        self.model_catalog = Some(catalog);
        self
    }

    pub(crate) fn with_plugin_discovery(mut self) -> Self {
        self.plugin_discovery = true;
        self
    }
    pub(crate) fn with_workflows(mut self) -> Self {
        self.workflows = true;
        self
    }
    pub(crate) fn with_policy_posture(mut self) -> Self {
        self.policy_posture = true;
        self
    }
    pub(crate) fn with_tool_interfaces(mut self, runs: Arc<dyn colossus_api::AgentRunApi>) -> Self {
        self.tool_interfaces = Some(runs);
        self
    }
    pub(crate) fn with_prompt_prediction(mut self) -> Self {
        self.prompt_prediction = true;
        self
    }
    pub(crate) fn with_thread_summaries(mut self) -> Self {
        self.thread_summaries = true;
        self
    }
    pub(crate) fn with_session_transcript(mut self) -> Self {
        self.session_transcript = true;
        self
    }
    pub(crate) fn with_agent_communication(mut self) -> Self {
        self.agent_communication = true;
        self
    }
}

#[tonic::async_trait]
impl SystemService for SystemServiceAdapter {
    async fn get_server_info(
        &self,
        request: Request<GetServerInfoRequest>,
    ) -> Result<Response<GetServerInfoResponse>, Status> {
        let caller = caller_context(&request)?;
        let capabilities = [
            (
                colossus_api::HUMAN_TERMINAL_CAPABILITY,
                colossus_api::HUMAN_TERMINAL_SCOPE,
            ),
            ("agent_runs.create", scopes::RUNS_EXECUTE),
            ("tools.code_mode.v1", scopes::RUNS_EXECUTE),
            ("agent_runs.model_selection", scopes::RUNS_EXECUTE),
            ("agent_runs.read", scopes::RUNS_READ),
            (colossus_api::THREAD_SUMMARIES_CAPABILITY, scopes::RUNS_READ),
            (
                colossus_api::AGENT_COMMUNICATION_READ_CAPABILITY,
                scopes::AGENT_MESSAGES_READ,
            ),
            (
                colossus_api::AGENT_COMMUNICATION_SEND_CAPABILITY,
                scopes::AGENT_MESSAGES_SEND,
            ),
            ("runtime.policy_posture.v1", scopes::RUNS_READ),
            (colossus_api::NEXT_PROMPT_CAPABILITY, scopes::RUNS_EXECUTE),
            (SESSION_ACTIVITY_CAPABILITY, scopes::RUNS_READ),
            (
                colossus_api::SESSION_ACTIVITY_STATISTICS_CAPABILITY,
                scopes::RUNS_READ,
            ),
            (
                colossus_api::WORKSPACE_ACTIVITY_STATISTICS_CAPABILITY,
                scopes::WORKSPACE_ACTIVITY_READ,
            ),
            (
                colossus_api::SESSION_TRANSCRIPT_CAPABILITY,
                scopes::RUNS_READ,
            ),
            ("process_sessions.v1", scopes::RUNS_READ),
            ("agent_runs.cancel", scopes::RUNS_CONTROL),
            ("prompts.respond", scopes::PROMPTS_RESPOND),
            ("approvals.respond", scopes::APPROVALS_RESPOND),
            ("artifacts.read", scopes::ARTIFACTS_READ),
            ("artifacts.upload", scopes::ARTIFACTS_WRITE),
        ]
        .into_iter()
        .map(|(name, scope)| Capability {
            name: name.into(),
            enabled: caller.principal().has_scope(scope)
                && (name != colossus_api::HUMAN_TERMINAL_CAPABILITY || self.human_terminals)
                && (name != "tools.code_mode.v1"
                    || (self
                        .tool_interfaces
                        .as_ref()
                        .is_some_and(|runs| runs.supports_code_mode())
                        && caller.require_tool("code.exec").is_ok()))
                && (name != "runtime.policy_posture.v1" || self.policy_posture)
                && (name != colossus_api::WORKSPACE_ACTIVITY_STATISTICS_CAPABILITY
                    || (self.metadata.deployment_mode == DeploymentMode::Sidecar
                        && caller.can_read_workspace_activity()))
                && (name != colossus_api::SESSION_TRANSCRIPT_CAPABILITY || self.session_transcript)
                && (name != colossus_api::THREAD_SUMMARIES_CAPABILITY || self.thread_summaries)
                && (name != colossus_api::NEXT_PROMPT_CAPABILITY
                    || (self.prompt_prediction && caller.principal().has_scope(scopes::RUNS_READ)))
                && (!matches!(
                    name,
                    colossus_api::AGENT_COMMUNICATION_READ_CAPABILITY
                        | colossus_api::AGENT_COMMUNICATION_SEND_CAPABILITY
                ) || self.agent_communication)
                && (name != colossus_api::AGENT_COMMUNICATION_READ_CAPABILITY
                    || caller.principal().has_scope(scopes::RUNS_READ)),
            detail: String::new(),
        })
        .chain(
            [
                ("workflows.read", scopes::WORKFLOWS_READ),
                ("workflows.register", scopes::WORKFLOWS_REGISTER),
                ("workflow_runs.read", scopes::WORKFLOW_RUNS_READ),
                ("workflow_runs.start", scopes::WORKFLOW_RUNS_START),
                ("schedules.read", scopes::SCHEDULES_READ),
                ("schedules.create", scopes::SCHEDULES_CREATE),
                ("schedules.control", scopes::SCHEDULES_CONTROL),
                ("schedules.delete", scopes::SCHEDULES_CONTROL),
                ("schedules.calendar", scopes::SCHEDULES_READ),
                ("schedules.tasks", scopes::SCHEDULES_CREATE),
                ("workflow_runs.history", scopes::WORKFLOW_RUNS_READ),
            ]
            .into_iter()
            .map(|(name, scope)| Capability {
                name: name.into(),
                enabled: self.workflows
                    && caller.principal().has_scope(scope)
                    && match name {
                        "workflows.register" => {
                            caller.principal().has_scope(scopes::WORKFLOWS_READ)
                        }
                        "workflow_runs.start" => {
                            caller.principal().has_scope(scopes::WORKFLOW_RUNS_READ)
                        }
                        "schedules.tasks" => {
                            caller.principal().has_scope(scopes::SCHEDULES_READ)
                                && caller.principal().has_scope(scopes::WORKFLOWS_READ)
                                && caller.principal().has_scope(scopes::WORKFLOWS_REGISTER)
                        }
                        "schedules.create" | "schedules.control" | "schedules.delete" => {
                            caller.principal().has_scope(scopes::SCHEDULES_READ)
                        }
                        _ => true,
                    },
                detail: String::new(),
            }),
        )
        .chain(
            self.tool_interfaces
                .iter()
                .filter(|runs| {
                    runs.supports_code_mode()
                        && caller.principal().has_scope(scopes::RUNS_EXECUTE)
                        && caller.require_tool("code.exec").is_ok()
                })
                .flat_map(|runs| runs.workspace_capabilities(caller))
                .map(|name| Capability {
                    name: name.into(),
                    enabled: true,
                    detail: String::new(),
                }),
        )
        .chain(std::iter::once(Capability {
            name: "plugins.discovery".into(),
            enabled: self.plugin_discovery && caller.principal().has_scope(scopes::EXTENSIONS_READ),
            detail: String::new(),
        }))
        .chain(std::iter::once(Capability {
            name: "plugins.skill_selection".into(),
            enabled: self.plugin_discovery && caller.principal().has_scope(scopes::RUNS_EXECUTE),
            detail: String::new(),
        }))
        .chain(std::iter::once(Capability {
            name: "research.create".into(),
            enabled: caller.principal().has_scope(scopes::RUNS_EXECUTE),
            detail: String::new(),
        }))
        .chain(std::iter::once(Capability {
            name: "goal.create".into(),
            enabled: caller.principal().has_scope(scopes::RUNS_EXECUTE)
                && caller.principal().allows_tool("goal.show")
                && caller.principal().allows_tool("goal.update"),
            detail: String::new(),
        }))
        .chain(std::iter::once(Capability {
            name: "agent_runs.delegation".into(),
            enabled: caller.principal().has_scope(scopes::RUNS_EXECUTE)
                && caller.principal().allows_tool("agent.delegate"),
            detail: String::new(),
        }))
        .chain(std::iter::once(Capability {
            name: PLAN_CONTINUATION_CAPABILITY.into(),
            enabled: caller.principal().has_scope(scopes::RUNS_EXECUTE)
                && caller.principal().has_scope(scopes::RUNS_READ),
            detail: String::new(),
        }))
        .chain(std::iter::once(Capability {
            name: "attachments.run_input".into(),
            enabled: caller.principal().has_scope(scopes::ARTIFACTS_READ)
                && caller.principal().has_scope(scopes::ARTIFACTS_WRITE)
                && caller.principal().has_scope(scopes::RUNS_EXECUTE),
            detail: String::new(),
        }))
        .chain(std::iter::once(Capability {
            name: "attachments.image_input".into(),
            enabled: caller.principal().has_scope(scopes::ARTIFACTS_READ)
                && caller.principal().has_scope(scopes::ARTIFACTS_WRITE)
                && caller.principal().has_scope(scopes::RUNS_EXECUTE),
            detail: String::new(),
        }))
        .collect();
        let mut limits = self.application_limits.clone();
        limits.extend([
            ApiLimit {
                name: "transport.grpc_request_message".into(),
                value: MAX_REQUEST_MESSAGE_BYTES as u64,
                unit: "bytes".into(),
            },
            ApiLimit {
                name: "transport.grpc_response_message".into(),
                value: MAX_RESPONSE_MESSAGE_BYTES as u64,
                unit: "bytes".into(),
            },
            ApiLimit {
                name: "transport.concurrent_connections".into(),
                value: MAX_ACCEPTED_CONNECTIONS as u64,
                unit: "connections".into(),
            },
            ApiLimit {
                name: "transport.concurrent_request_setups".into(),
                value: MAX_GLOBAL_CONCURRENT_REQUESTS as u64,
                unit: "requests".into(),
            },
            ApiLimit {
                name: "transport.concurrent_request_setups_per_connection".into(),
                value: MAX_CONCURRENT_REQUESTS_PER_CONNECTION as u64,
                unit: "requests".into(),
            },
            ApiLimit {
                name: "transport.concurrent_streams_per_connection".into(),
                value: MAX_CONCURRENT_STREAMS as u64,
                unit: "streams".into(),
            },
            ApiLimit {
                name: "transport.active_watch_streams".into(),
                value: MAX_ACTIVE_WATCH_STREAMS as u64,
                unit: "streams".into(),
            },
            ApiLimit {
                name: "transport.reserved_unary_request_headroom".into(),
                value: RESERVED_UNARY_REQUEST_HEADROOM as u64,
                unit: "requests".into(),
            },
            ApiLimit {
                name: "transport.concurrent_authenticated_decodes".into(),
                value: MAX_CONCURRENT_AUTHENTICATED_DECODES as u64,
                unit: "requests".into(),
            },
            ApiLimit {
                name: "transport.concurrent_authenticated_decodes_per_application".into(),
                value: MAX_CONCURRENT_AUTHENTICATED_DECODES_PER_APPLICATION as u64,
                unit: "requests".into(),
            },
            ApiLimit {
                name: "transport.connection_age".into(),
                value: MAX_CONNECTION_AGE.as_secs(),
                unit: "seconds".into(),
            },
            ApiLimit {
                name: "transport.request_setup_timeout".into(),
                value: MAX_REQUEST_SETUP_DURATION.as_secs(),
                unit: "seconds".into(),
            },
        ]);
        let info = ServerInfo {
            instance_id: self.metadata.instance_id.clone(),
            server_version: self.metadata.server_version.clone(),
            api_packages: vec![API_PACKAGE.into()],
            deployment_mode: self.metadata.deployment_mode as i32,
            capabilities,
            limits,
            deprecations: Vec::new(),
            server_time: Some(now_timestamp()?),
            tool_interface_profiles: self.tool_interfaces.as_ref().map_or_else(Vec::new, |runs| {
                runs.tool_interface_profiles(caller)
                    .into_iter()
                    .map(
                        |profile| colossus_api_proto::v1alpha1::ToolInterfaceProfile {
                            model_override_interfaces: profile
                                .model_override_interfaces
                                .into_iter()
                                .map(|value| value.as_str().into())
                                .collect(),
                            role: profile.role,
                            default_interface: profile.default_interface.as_str().into(),
                            allowed_interfaces: profile
                                .allowed_interfaces
                                .into_iter()
                                .map(|value| value.as_str().into())
                                .collect(),
                            unavailable_reason: profile.unavailable_reason,
                        },
                    )
                    .collect()
            }),
            model_profiles: if caller.principal().has_scope(scopes::RUNS_EXECUTE) {
                self.model_catalog
                    .as_ref()
                    .map(|catalog| {
                        catalog
                            .model_profiles(caller)
                            .into_iter()
                            .take(256)
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            },
        };
        Ok(Response::new(GetServerInfoResponse {
            server_info: Some(info),
        }))
    }

    async fn get_readiness(
        &self,
        request: Request<GetReadinessRequest>,
    ) -> Result<Response<GetReadinessResponse>, Status> {
        let caller = caller_context(&request)?;
        let readiness = self.readiness.readiness(caller);
        if readiness.status == ReadinessStatus::Unspecified
            || readiness.checks.iter().any(|check| {
                ReadinessStatus::try_from(check.status)
                    .is_ok_and(|status| status == ReadinessStatus::Unspecified)
            })
        {
            return Err(Status::internal("readiness invariant failed"));
        }
        Ok(Response::new(GetReadinessResponse {
            status: readiness.status as i32,
            checks: readiness.checks,
        }))
    }
}

fn default_application_limits() -> Vec<ApiLimit> {
    [
        ("request.input", 1_048_576, "bytes"),
        ("request.input_parts", 128, "items"),
        ("stream.run_updates_page", 16, "items"),
        ("list.page", 3, "runs"),
        ("list.owner_index_read_batch", 8, "events"),
        ("list.owner_index_events_scanned", 64, "events"),
        ("list.run_stream_events", 4_099, "events/run"),
        ("list.reconstruct_run_events", 16_396, "events/request"),
        ("run.nonterminal_sequence_ceiling", 4_096, "sequence"),
        ("run.stream_events", 4_099, "events/run"),
        ("run.released_bytes", 16 * 1_048_576, "bytes"),
        (
            "run.max_turns",
            u64::from(colossus_contracts::MAX_MODEL_TURNS_PER_RUN),
            "turns",
        ),
        ("run.active_global", 32, "runs"),
        ("run.active_per_application", 8, "runs"),
        ("run.create_rate_global", 4, "runs/second"),
        ("run.create_burst_global", 16, "runs"),
        ("run.create_rate_per_application", 1, "runs/second"),
        ("run.create_burst_per_application", 4, "runs"),
        ("watch.active_global", 64, "streams"),
        ("watch.active_per_application", 8, "streams"),
        ("list.concurrent_global", 4, "requests"),
        ("list.concurrent_per_application", 1, "requests"),
        ("list.rate_global", 8, "requests/second"),
        ("list.burst_global", 8, "requests"),
        ("list.rate_per_application", 2, "requests/second"),
        ("list.burst_per_application", 2, "requests"),
    ]
    .into_iter()
    .map(|(name, value, unit)| ApiLimit {
        name: name.into(),
        value,
        unit: unit.into(),
    })
    .collect()
}

pub(crate) fn caller_context<T>(request: &Request<T>) -> Result<&CallerContext, Status> {
    request
        .extensions()
        .get::<CallerContext>()
        .ok_or_else(|| Status::unauthenticated("authenticated caller context is absent"))
}

fn now_timestamp() -> Result<Timestamp, Status> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Status::internal("server time is unavailable"))?;
    Ok(Timestamp {
        seconds: i64::try_from(duration.as_secs())
            .map_err(|_| Status::internal("server time is out of range"))?,
        nanos: i32::try_from(duration.subsec_nanos())
            .map_err(|_| Status::internal("server time is out of range"))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use colossus_api::{
        ApiScope, ApplicationKind, ApplicationPrincipal, RequestId, scopes::RUNS_READ,
    };

    fn service() -> SystemServiceAdapter {
        SystemServiceAdapter::new(
            SystemMetadata {
                instance_id: "019f7d38-649a-7580-a30f-01157b719c2a".into(),
                server_version: "0.9.0".into(),
                deployment_mode: DeploymentMode::SharedDaemon,
            },
            Arc::new(FixedReadiness::ready()),
        )
    }

    fn request<T>(body: T) -> Request<T> {
        request_with(body, [RUNS_READ], Vec::new())
    }

    fn request_with<T>(
        body: T,
        scopes: impl IntoIterator<Item = &'static str>,
        tools: Vec<String>,
    ) -> Request<T> {
        let principal = ApplicationPrincipal::authenticated(
            "app:test-ui",
            "credential-1",
            ApplicationKind::Enrolled,
            scopes
                .into_iter()
                .map(|scope| ApiScope::new(scope).expect("scope")),
            ["primary".into()],
            tools,
        )
        .expect("principal");
        let mut request = Request::new(body);
        request
            .extensions_mut()
            .insert(CallerContext::authenticated(
                principal,
                RequestId::new("request-1").expect("request id"),
            ));
        request
    }

    #[tokio::test]
    async fn terminal_capability_requires_host_opt_in_and_exact_scope() {
        for (enabled, scopes, expected) in [
            (false, vec![colossus_api::HUMAN_TERMINAL_SCOPE], false),
            (
                true,
                vec![
                    scopes::RUNS_READ,
                    scopes::RUNS_EXECUTE,
                    scopes::RUNS_CONTROL,
                ],
                false,
            ),
            (true, vec![colossus_api::HUMAN_TERMINAL_SCOPE], true),
        ] {
            let response = service()
                .with_human_terminals(enabled)
                .get_server_info(request_with(GetServerInfoRequest {}, scopes, vec![]))
                .await
                .unwrap()
                .into_inner()
                .server_info
                .unwrap();
            assert_eq!(
                response
                    .capabilities
                    .iter()
                    .find(|c| c.name == colossus_api::HUMAN_TERMINAL_CAPABILITY)
                    .unwrap()
                    .enabled,
                expected
            );
        }
    }

    #[tokio::test]
    async fn system_metadata_is_scope_filtered() {
        let response = service()
            .get_server_info(request(GetServerInfoRequest {}))
            .await
            .expect("server info")
            .into_inner()
            .server_info
            .expect("server info");
        assert_eq!(response.api_packages, [API_PACKAGE]);
        assert!(
            response
                .capabilities
                .iter()
                .any(|capability| capability.name == "agent_runs.read" && capability.enabled)
        );
        assert!(
            response
                .capabilities
                .iter()
                .any(|capability| capability.name == "plans.continue" && !capability.enabled)
        );
        assert!(
            response
                .capabilities
                .iter()
                .any(|capability| capability.name == "agent_runs.create" && !capability.enabled)
        );
        assert!(response.limits.iter().any(|limit| {
            limit.name == "run.active_global" && limit.value == 32 && limit.unit == "runs"
        }));
        assert!(response.limits.iter().any(|limit| {
            limit.name == "run.active_per_application" && limit.value == 8 && limit.unit == "runs"
        }));
        assert!(response.limits.iter().any(|limit| {
            limit.name == "list.owner_index_events_scanned"
                && limit.value == 64
                && limit.unit == "events"
        }));
        assert!(
            !response
                .limits
                .iter()
                .any(|limit| limit.name == "list.scan_global_events")
        );
        assert!(response.limits.iter().any(|limit| {
            limit.name == "transport.concurrent_request_setups"
                && limit.value == 80
                && limit.unit == "requests"
        }));
        assert!(response.limits.iter().any(|limit| {
            limit.name == "transport.active_watch_streams"
                && limit.value == 64
                && limit.unit == "streams"
        }));
        assert!(response.limits.iter().any(|limit| {
            limit.name == "transport.reserved_unary_request_headroom"
                && limit.value == 16
                && limit.unit == "requests"
        }));
    }

    #[tokio::test]
    async fn prediction_capability_requires_implementation_read_and_execute() {
        for (implemented, scopes, expected) in [
            (false, vec![scopes::RUNS_READ, scopes::RUNS_EXECUTE], false),
            (true, vec![scopes::RUNS_READ], false),
            (true, vec![scopes::RUNS_EXECUTE], false),
            (true, vec![scopes::RUNS_READ, scopes::RUNS_EXECUTE], true),
        ] {
            let service = if implemented {
                service().with_prompt_prediction()
            } else {
                service()
            };
            let info = service
                .get_server_info(request_with(GetServerInfoRequest {}, scopes, Vec::new()))
                .await
                .unwrap()
                .into_inner()
                .server_info
                .unwrap();
            assert_eq!(
                info.capabilities
                    .iter()
                    .find(|capability| capability.name == colossus_api::NEXT_PROMPT_CAPABILITY)
                    .unwrap()
                    .enabled,
                expected
            );
        }
    }

    #[tokio::test]
    async fn transcript_and_thread_capabilities_require_implementation_and_read_authority() {
        for (implemented, scopes, expected) in [
            (false, vec![scopes::RUNS_READ], false),
            (true, vec![], false),
            (
                true,
                vec![scopes::RUNS_EXECUTE, scopes::RUNS_CONTROL],
                false,
            ),
            (true, vec![scopes::RUNS_READ], true),
        ] {
            let service = if implemented {
                service().with_session_transcript().with_thread_summaries()
            } else {
                service()
            };
            let info = service
                .get_server_info(request_with(GetServerInfoRequest {}, scopes, Vec::new()))
                .await
                .unwrap()
                .into_inner()
                .server_info
                .unwrap();
            for name in [
                colossus_api::SESSION_TRANSCRIPT_CAPABILITY,
                colossus_api::THREAD_SUMMARIES_CAPABILITY,
            ] {
                assert_eq!(
                    info.capabilities
                        .iter()
                        .find(|capability| capability.name == name)
                        .unwrap()
                        .enabled,
                    expected,
                    "{name}"
                );
            }
        }
    }

    #[tokio::test]
    async fn optional_capabilities_follow_authenticated_scopes_and_tool_ceiling() {
        let response = service()
            .get_server_info(request_with(
                GetServerInfoRequest {},
                [
                    scopes::RUNS_EXECUTE,
                    scopes::RUNS_READ,
                    scopes::ARTIFACTS_READ,
                    scopes::ARTIFACTS_WRITE,
                ],
                vec!["agent.delegate".into()],
            ))
            .await
            .expect("server info")
            .into_inner()
            .server_info
            .expect("server info");
        let enabled = response
            .capabilities
            .into_iter()
            .filter(|capability| capability.enabled)
            .map(|capability| capability.name)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(enabled.contains("agent_runs.delegation"));
        assert!(!enabled.contains("goal.create"));
        assert!(enabled.contains("plans.continue"));
        assert!(enabled.contains(SESSION_ACTIVITY_CAPABILITY));
        assert!(enabled.contains("artifacts.read"));
        assert!(enabled.contains("artifacts.upload"));
        assert!(enabled.contains("attachments.run_input"));
        assert!(enabled.contains("attachments.image_input"));

        let without_run_scope = service()
            .get_server_info(request_with(
                GetServerInfoRequest {},
                [scopes::ARTIFACTS_READ],
                vec!["agent.delegate".into()],
            ))
            .await
            .expect("server info without run scope")
            .into_inner()
            .server_info
            .expect("server info");
        let disabled = without_run_scope
            .capabilities
            .into_iter()
            .filter(|capability| !capability.enabled)
            .map(|capability| capability.name)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(disabled.contains("agent_runs.delegation"));
        assert!(disabled.contains("goal.create"));
        assert!(disabled.contains(PLAN_CONTINUATION_CAPABILITY));
        assert!(disabled.contains(SESSION_ACTIVITY_CAPABILITY));
    }

    #[tokio::test]
    async fn standalone_goal_capability_requires_run_scope_and_both_goal_tools() {
        for (run_scope, tools, expected) in [
            (true, vec!["goal.show", "goal.update"], true),
            (true, vec!["goal.show"], false),
            (true, vec!["goal.update"], false),
            (false, vec!["goal.show", "goal.update"], false),
        ] {
            let scopes = if run_scope {
                vec![scopes::RUNS_EXECUTE]
            } else {
                vec![]
            };
            let info = service()
                .get_server_info(request_with(
                    GetServerInfoRequest {},
                    scopes,
                    tools.into_iter().map(str::to_owned).collect(),
                ))
                .await
                .unwrap()
                .into_inner()
                .server_info
                .unwrap();
            assert_eq!(
                info.capabilities
                    .iter()
                    .find(|item| item.name == "goal.create")
                    .unwrap()
                    .enabled,
                expected
            );
        }
    }

    #[tokio::test]
    async fn workflow_discovery_requires_hosting_and_matching_read_scopes() {
        let granted = [
            scopes::WORKFLOWS_REGISTER,
            scopes::SCHEDULES_CREATE,
            scopes::SCHEDULES_CONTROL,
            scopes::WORKFLOW_RUNS_START,
        ];
        for hosted in [false, true] {
            let service = if hosted {
                service().with_workflows()
            } else {
                service()
            };
            let info = service
                .get_server_info(request_with(GetServerInfoRequest {}, granted, vec![]))
                .await
                .unwrap()
                .into_inner()
                .server_info
                .unwrap();
            assert!(!info.capabilities.iter().any(|c| c.enabled
                && (c.name.starts_with("workflow") || c.name.starts_with("schedules"))));
        }
        let info = service()
            .with_workflows()
            .get_server_info(request_with(
                GetServerInfoRequest {},
                granted.into_iter().chain([
                    scopes::WORKFLOWS_READ,
                    scopes::SCHEDULES_READ,
                    scopes::WORKFLOW_RUNS_READ,
                ]),
                vec![],
            ))
            .await
            .unwrap()
            .into_inner()
            .server_info
            .unwrap();
        for name in [
            "workflows.register",
            "schedules.create",
            "schedules.control",
            "workflow_runs.start",
        ] {
            assert!(
                info.capabilities
                    .iter()
                    .any(|c| c.name == name && c.enabled)
            );
        }
    }

    #[tokio::test]
    async fn model_discovery_requires_execute_scope_and_is_bounded() {
        struct Catalog;
        impl ModelCatalogProvider for Catalog {
            fn model_profiles(&self, caller: &CallerContext) -> Vec<ConfiguredModelProfile> {
                assert!(caller.principal().has_scope(scopes::RUNS_EXECUTE));
                vec![
                    ConfiguredModelProfile {
                        tool_calls: Some(true),
                        profile: "deep".into(),
                        model: "test-model".into(),
                        provider: "open_ai_compatible".into(),
                        provider_profile: "local".into(),
                        reasoning_effort: Some("high".into()),
                        default_roles: caller
                            .principal()
                            .allowed_roles()
                            .map(str::to_owned)
                            .collect(),
                    };
                    257
                ]
            }
        }
        let service = service().with_model_catalog(Arc::new(Catalog));
        let read_only = service
            .get_server_info(request(GetServerInfoRequest {}))
            .await
            .unwrap()
            .into_inner()
            .server_info
            .unwrap();
        assert!(read_only.model_profiles.is_empty());
        let executor = service
            .get_server_info(request_with(
                GetServerInfoRequest {},
                [scopes::RUNS_EXECUTE],
                Vec::new(),
            ))
            .await
            .unwrap()
            .into_inner()
            .server_info
            .unwrap();
        assert_eq!(executor.model_profiles.len(), 256);
        assert_eq!(executor.model_profiles[0].default_roles, ["primary"]);
        assert_eq!(
            executor.model_profiles[0].reasoning_effort.as_deref(),
            Some("high")
        );
        let error = service
            .get_server_info(Request::new(GetServerInfoRequest {}))
            .await
            .unwrap_err();
        assert_eq!(error.code(), tonic::Code::Unauthenticated);
    }

    #[tokio::test]
    async fn direct_call_without_transport_identity_fails_closed() {
        let error = service()
            .get_readiness(Request::new(GetReadinessRequest {}))
            .await
            .expect_err("missing caller must fail");
        assert_eq!(error.code(), tonic::Code::Unauthenticated);
    }
}
