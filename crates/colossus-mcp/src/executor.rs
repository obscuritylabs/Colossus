use super::*;
#[cfg(test)]
pub(super) use crate::remote::execute_remote_operation;
use crate::remote::execute_with_tasks;
mod task_transport;
use colossus_contracts::{
    McpDiagnosticCode, McpDiagnosticConfiguration, McpDiagnosticStage, McpDiagnosticTransport,
};
use colossus_ports::{CredentialResolver, EnvironmentCredentialResolver};
use http::{HeaderName, HeaderValue};
use rmcp::{
    ServiceError,
    model::{ContentBlock, ErrorData},
    transport::auth::{
        AuthClient, AuthError, AuthorizationManager, AuthorizationSession, CredentialStore as _,
        OAuthClientConfig,
    },
};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

mod oauth_browser;
use oauth_browser::BrowserOAuthSessions;
pub use oauth_browser::{McpOAuthBrowserCallbackPolicy, McpOAuthBrowserLogin};

/// Permit-bound configured MCP adapter.
pub struct McpExecutor {
    servers: BTreeMap<String, ConfiguredServer>,
    unavailable_servers: BTreeMap<String, McpServerSummary>,
    process: Arc<dyn EffectExecutor>,
    credentials: Arc<dyn CredentialResolver>,
    tls_roots: AdditionalRootCertificates,
    oauth_store: Option<OAuthStoreFactory>,
    oauth_resource_authority: ResourceAuthority,
    oauth_network_destinations: Vec<String>,
    oauth_allowed_environment: Vec<String>,
    oauth_timeout_ms: u64,
    oauth_max_output_bytes: u64,
    oauth_sessions: Arc<tokio::sync::Mutex<BTreeMap<String, PendingAuthorization>>>,
    // Serialize token read/refresh/write per server across run/read snapshots.
    oauth_locks: BTreeMap<String, Arc<tokio::sync::Mutex<()>>>,
    browser_oauth_sessions: Arc<BrowserOAuthSessions>,
    browser_oauth_generation: u64,
    browser_oauth_configuration: [u8; 32],
}

struct PendingAuthorization {
    session: AuthorizationSession,
    endpoint: Option<String>,
    oauth: McpOAuthConfig,
    provenance: Option<Value>,
}

impl McpExecutor {
    /// Resolve configured paths and construct a permit-bound adapter.
    pub fn new(
        config: &McpConfig,
        workspace: &Path,
        sandbox_backend: &str,
        process: Arc<dyn EffectExecutor>,
    ) -> Result<Self, McpError> {
        let mut servers = BTreeMap::new();
        let mut unavailable_servers = BTreeMap::new();
        for (name, server) in &config.servers {
            let allowed_tools = server.validate_allowlist(name)?;
            let command = match server.transport {
                McpTransportKind::Stdio if sandbox_backend == "oci" => server.command.clone(),
                McpTransportKind::Stdio => match fs::canonicalize(&server.command) {
                    Ok(command) => command,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        // A missing executable is an availability failure for this
                        // server, not a reason to disable every other MCP source.
                        unavailable_servers.insert(
                            name.clone(),
                            McpServerSummary {
                                name: name.clone(),
                                available: false,
                                transport: server.transport.as_str().into(),
                                allow_stateless: server.allow_stateless,
                                protocol_version: server.protocol_version,
                                allowed_tools: allowed_tools.summary(),
                                research_tools: server
                                    .research_tools
                                    .iter()
                                    .map(|tool| tool.tool.clone())
                                    .collect(),
                            },
                        );
                        continue;
                    }
                    Err(error) => {
                        return Err(McpError::Invalid(format!(
                            "server {name} command could not resolve: {error}"
                        )));
                    }
                },
                McpTransportKind::StreamableHttp => PathBuf::new(),
            };
            let cwd = match server.transport {
                McpTransportKind::Stdio => Some(server.working_directory.as_ref().map_or_else(
                    || Ok(workspace.to_owned()),
                    |path| resolve_path(workspace, path),
                )?),
                McpTransportKind::StreamableHttp => None,
            };
            let configured = ConfiguredServer {
                name: name.clone(),
                transport: server.transport,
                command,
                args: server.args.clone(),
                cwd,
                environment: server.environment.clone(),
                literal_environment: server.literal_environment.clone(),
                url: server.url.clone(),
                headers: server.headers.clone(),
                credential_headers: server.credential_headers.clone(),
                allow_stateless: server.allow_stateless,
                protocol_version: server.protocol_version,
                enable_tasks: server.enable_tasks,
                oauth: server.oauth.clone(),
                allowed_tools,
                research_tools: server.research_tools.clone(),
                timeout_ms: server.timeout_ms,
                max_output_bytes: server.max_output_bytes,
                effect_action_prefix: server.effect_action_prefix.clone(),
                provenance: server.provenance.clone(),
            };
            servers.insert(name.clone(), configured);
        }
        Ok(Self {
            servers,
            unavailable_servers,
            process,
            credentials: Arc::new(EnvironmentCredentialResolver),
            tls_roots: AdditionalRootCertificates::default(),
            oauth_store: None,
            oauth_resource_authority: ResourceAuthority::Declared,
            oauth_network_destinations: Vec::new(),
            oauth_allowed_environment: Vec::new(),
            oauth_timeout_ms: 30_000,
            oauth_max_output_bytes: 1024 * 1024,
            oauth_sessions: Arc::new(tokio::sync::Mutex::new(BTreeMap::new())),
            oauth_locks: config
                .servers
                .keys()
                .map(|name| (name.clone(), Arc::new(tokio::sync::Mutex::new(()))))
                .collect(),
            browser_oauth_sessions: Arc::new(BrowserOAuthSessions::default()),
            browser_oauth_generation: 0,
            browser_oauth_configuration: Sha256::digest(
                serde_json::to_vec(config).map_err(|_| {
                    McpError::Invalid("MCP configuration could not be encoded".into())
                })?,
            )
            .into(),
        })
    }

    /// Use one shared late-bound credential resolver for every MCP secret surface.
    #[must_use]
    pub fn with_credentials(mut self, credentials: Arc<dyn CredentialResolver>) -> Self {
        self.credentials = credentials;
        self
    }

    /// Freeze a newly validated server configuration while sharing the host's credential
    /// stores and transport policy. This never resolves credentials or opens a connection.
    pub fn snapshot_configuration(
        &self,
        config: &McpConfig,
        workspace: &Path,
        sandbox_backend: &str,
    ) -> Result<Self, McpError> {
        let mut snapshot = Self::new(
            config,
            workspace,
            sandbox_backend,
            Arc::clone(&self.process),
        )?;
        snapshot.credentials = Arc::clone(&self.credentials);
        snapshot.tls_roots = self.tls_roots.clone();
        snapshot.oauth_store = self.oauth_store.clone();
        snapshot.oauth_resource_authority = self.oauth_resource_authority;
        snapshot.oauth_network_destinations = self.oauth_network_destinations.clone();
        snapshot.oauth_allowed_environment = self.oauth_allowed_environment.clone();
        snapshot.oauth_timeout_ms = self.oauth_timeout_ms;
        snapshot.oauth_max_output_bytes = self.oauth_max_output_bytes;
        snapshot.oauth_sessions = Arc::clone(&self.oauth_sessions);
        for (name, lock) in &mut snapshot.oauth_locks {
            if let Some(existing) = self.oauth_locks.get(name) {
                *lock = existing.clone();
            }
        }
        snapshot.browser_oauth_generation =
            if snapshot.browser_oauth_configuration == self.browser_oauth_configuration {
                self.browser_oauth_generation
            } else {
                self.browser_oauth_sessions.advance_generation()?
            };
        snapshot.browser_oauth_sessions = Arc::clone(&self.browser_oauth_sessions);
        Ok(snapshot)
    }

    /// Add validated runtime-wide CA roots to remote MCP clients.
    #[must_use]
    pub fn with_tls_roots(mut self, tls_roots: AdditionalRootCertificates) -> Self {
        self.tls_roots = tls_roots;
        self
    }

    /// Describe the configuration actually loaded by this adapter, without resolving secrets.
    pub fn diagnostic_configuration(&self, name: &str) -> Option<McpDiagnosticConfiguration> {
        let server = self.servers.get(name)?;
        let mut fingerprints = self.tls_roots.fingerprints_sha256();
        fingerprints.sort();
        Some(McpDiagnosticConfiguration {
            runtime_version: env!("CARGO_PKG_VERSION").into(),
            transport: match server.transport {
                McpTransportKind::StreamableHttp => McpDiagnosticTransport::StreamableHttp,
                McpTransportKind::Stdio => McpDiagnosticTransport::Stdio,
            },
            endpoint_sha256: server
                .url
                .as_ref()
                .map(|url| hex::encode(Sha256::digest(url.as_bytes()))),
            additional_ca_certificates: self.tls_roots.len(),
            additional_ca_sha256: (!fingerprints.is_empty())
                .then(|| hex::encode(Sha256::digest(fingerprints.concat().as_bytes()))),
            direct_http: server.transport == McpTransportKind::StreamableHttp,
            credential_headers: server.credential_headers.len(),
            oauth: server.oauth.is_some(),
            allow_stateless: server.allow_stateless,
            protocol_version: server.protocol_version,
            configured_timeout_ms: server.timeout_ms,
        })
    }

    /// Configure the bounded network and environment grants used by operator OAuth commands.
    #[must_use]
    pub fn with_oauth_policy(
        mut self,
        network_destinations: Vec<String>,
        allowed_environment: Vec<String>,
        timeout_ms: u64,
        max_output_bytes: u64,
    ) -> Self {
        self.oauth_network_destinations = network_destinations;
        self.oauth_allowed_environment = allowed_environment;
        self.oauth_timeout_ms = timeout_ms;
        self.oauth_max_output_bytes = max_output_bytes;
        self
    }

    /// Select the acknowledged resource authority used by operator OAuth commands.
    #[must_use]
    pub fn with_oauth_resource_authority(mut self, authority: ResourceAuthority) -> Self {
        self.oauth_resource_authority = authority;
        self
    }

    /// Persist OAuth records through a host-composed protected credential vault.
    #[must_use]
    pub fn with_oauth_vault(
        mut self,
        vault: Arc<dyn colossus_ports::CredentialVault>,
        repository_id: impl Into<String>,
    ) -> Self {
        self.oauth_store = Some(OAuthStoreFactory::platform(vault, repository_id.into()));
        self
    }

    /// Retain OAuth records only for the lifetime of this process.
    pub fn with_ephemeral_oauth_storage(
        mut self,
        repository_id: impl Into<String>,
    ) -> Result<Self, McpError> {
        self.oauth_store = Some(
            OAuthStoreFactory::ephemeral_state(repository_id.into()).map_err(safe_oauth_error)?,
        );
        Ok(self)
    }

    /// Persist OAuth records in a dedicated encrypted redb sidecar.
    pub fn with_encrypted_oauth_storage(
        mut self,
        path: &Path,
        keys: Arc<dyn colossus_ports::KeyProvider>,
        repository_id: impl Into<String>,
    ) -> Result<Self, McpError> {
        self.oauth_store = Some(
            OAuthStoreFactory::encrypted_state(path, keys, repository_id.into())
                .map_err(safe_oauth_error)?,
        );
        Ok(self)
    }

    /// Persist OAuth records in an already no-follow, owner-validated encrypted file.
    pub fn with_encrypted_oauth_storage_file(
        mut self,
        file: std::fs::File,
        keys: Arc<dyn colossus_ports::KeyProvider>,
        repository_id: impl Into<String>,
    ) -> Result<Self, McpError> {
        self.oauth_store = Some(
            OAuthStoreFactory::encrypted_state_file(file, keys, repository_id.into())
                .map_err(safe_oauth_error)?,
        );
        Ok(self)
    }

    /// Persist OAuth records in a dedicated owner-private plaintext redb sidecar.
    pub fn with_plaintext_oauth_storage(
        mut self,
        path: &Path,
        repository_id: impl Into<String>,
    ) -> Result<Self, McpError> {
        self.oauth_store = Some(
            OAuthStoreFactory::plaintext_state(path, repository_id.into())
                .map_err(safe_oauth_error)?,
        );
        Ok(self)
    }

    /// Persist OAuth records in an already no-follow, owner-validated plaintext file.
    pub fn with_plaintext_oauth_storage_file(
        mut self,
        file: std::fs::File,
        repository_id: impl Into<String>,
    ) -> Result<Self, McpError> {
        self.oauth_store = Some(
            OAuthStoreFactory::plaintext_state_file(file, repository_id.into())
                .map_err(safe_oauth_error)?,
        );
        Ok(self)
    }

    /// Return the exact configured loopback callback port.
    pub fn oauth_callback_port(&self, server: &str) -> Result<u16, McpError> {
        self.oauth_server(server)
            .map(|(_, oauth)| oauth.callback_port)
    }

    /// Begin a PKCE-S256 OAuth authorization session.
    pub async fn oauth_login_begin(&self, server: &str) -> Result<McpOAuthLogin, McpError> {
        let (configured, oauth) = self.oauth_server(server)?;
        let callback_url = format!("http://127.0.0.1:{}/callback", oauth.callback_port);
        let manager = self
            .oauth_manager(
                configured,
                self.oauth_resource_authority,
                &self.oauth_network_destinations,
                &self.oauth_allowed_environment,
                self.oauth_timeout_ms,
                self.oauth_max_output_bytes,
            )
            .await?;
        let scopes = oauth.scopes.iter().map(String::as_str).collect::<Vec<_>>();
        let authorization_url = manager
            .get_authorization_url(&scopes)
            .await
            .map_err(safe_oauth_error)?;
        validate_oauth_authorization_url(
            &authorization_url,
            self.oauth_resource_authority,
            &self.oauth_network_destinations,
        )?;
        let session = AuthorizationSession::for_scope_upgrade(
            manager,
            authorization_url.clone(),
            &callback_url,
        );
        self.oauth_sessions.lock().await.insert(
            server.to_owned(),
            PendingAuthorization {
                session,
                endpoint: configured.url.clone(),
                oauth: oauth.clone(),
                provenance: configured.provenance.clone(),
            },
        );
        Ok(McpOAuthLogin {
            server: server.into(),
            authorization_url,
            callback_url,
        })
    }

    /// Complete a pending OAuth session from its final redirected URL.
    pub async fn oauth_login_complete(
        &self,
        server: &str,
        callback_url: &str,
    ) -> Result<McpOAuthStatus, McpError> {
        let _oauth_guard = self.lock_oauth(server, self.oauth_timeout_ms).await?;
        let port = self.oauth_callback_port(server)?;
        validate_callback_url(callback_url, port)?;
        let session = self
            .oauth_sessions
            .lock()
            .await
            .remove(server)
            .ok_or_else(|| McpError::OAuth("no pending authorization session".into()))?;
        let (configured, oauth) = self.oauth_server(server)?;
        if session.endpoint != configured.url
            || session.oauth != *oauth
            || session.provenance != configured.provenance
        {
            return Err(McpError::OAuth(
                "server changed during login; begin authorization again".into(),
            ));
        }
        session
            .session
            .handle_callback_url(callback_url)
            .await
            .map_err(safe_oauth_error)?;
        self.oauth_status(server).await
    }

    /// Inspect local OAuth token presence without initiating authorization.
    pub async fn oauth_status(&self, server: &str) -> Result<McpOAuthStatus, McpError> {
        let configured = self
            .servers
            .get(server)
            .ok_or_else(|| McpError::UnknownServer(server.into()))?;
        if configured.oauth.is_none() {
            return Ok(McpOAuthStatus {
                server: server.into(),
                configured: false,
                authenticated: false,
            });
        }
        let authenticated = self
            .oauth_credential_store(configured)?
            .load()
            .await
            .map_err(safe_oauth_error)?
            .is_some_and(|credentials| credentials.token_response.is_some());
        Ok(McpOAuthStatus {
            server: server.into(),
            configured: true,
            authenticated,
        })
    }

    /// Clear local OAuth tokens without remote revocation.
    pub async fn oauth_logout(&self, server: &str) -> Result<McpOAuthStatus, McpError> {
        let _oauth_guard = self.lock_oauth(server, self.oauth_timeout_ms).await?;
        let (configured, _) = self.oauth_server(server)?;
        self.oauth_credential_store(configured)?
            .clear()
            .await
            .map_err(safe_oauth_error)?;
        self.oauth_sessions.lock().await.remove(server);
        self.browser_oauth_sessions.cancel_server(server).await;
        self.oauth_status(server).await
    }

    async fn lock_oauth(
        &self,
        server: &str,
        timeout_ms: u64,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, McpError> {
        let lock = self
            .oauth_locks
            .get(server)
            .cloned()
            .ok_or_else(|| McpError::UnknownServer(server.into()))?;
        tokio::time::timeout(
            Duration::from_millis(timeout_ms.min(30_000)),
            lock.lock_owned(),
        )
        .await
        .map_err(|_| McpError::OAuth("OAuth credential access is busy".into()))
    }

    /// Whether at least one server is explicitly configured.
    pub fn is_configured(&self) -> bool {
        !self.servers.is_empty() || !self.unavailable_servers.is_empty()
    }

    pub(super) fn supports_task_calls(&self, name: &str) -> bool {
        self.servers
            .get(name)
            .is_some_and(|server| server.enable_tasks)
    }

    /// Safe configured discovery metadata.
    pub fn servers(&self) -> Vec<McpServerSummary> {
        let mut servers = self
            .servers
            .values()
            .map(|server| McpServerSummary {
                name: server.name.clone(),
                available: true,
                transport: server.transport.as_str().into(),
                allow_stateless: server.allow_stateless,
                protocol_version: server.protocol_version,
                allowed_tools: server.allowed_tools.summary(),
                research_tools: server
                    .research_tools
                    .iter()
                    .map(|tool| tool.tool.clone())
                    .collect(),
            })
            .collect::<Vec<_>>();
        servers.extend(self.unavailable_servers.values().cloned());
        servers.sort_by(|left, right| left.name.cmp(&right.name));
        servers
    }

    /// Deterministic configured server names.
    pub fn server_names(&self) -> Vec<String> {
        let mut names = self.servers.keys().cloned().collect::<Vec<_>>();
        names.extend(self.unavailable_servers.keys().cloned());
        names.sort();
        names
    }

    /// Return whether one configured server permits an exact tool name.
    pub fn allows_tool(&self, server: &str, tool: &str) -> Result<bool, McpError> {
        if self.unavailable_servers.contains_key(server) {
            return Err(McpError::Invalid(format!(
                "server {server} executable is unavailable"
            )));
        }
        let server = self
            .servers
            .get(server)
            .ok_or_else(|| McpError::UnknownServer(server.into()))?;
        Ok(server.allowed_tools.allows(tool))
    }

    /// Build research call templates with recursive `{query}` substitution.
    pub fn research_calls(&self, query: &str) -> Vec<McpResearchCall> {
        self.servers
            .values()
            .flat_map(|server| {
                server
                    .research_tools
                    .iter()
                    .map(move |configured| McpResearchCall {
                        server: server.name.clone(),
                        tool: configured.tool.clone(),
                        title: configured
                            .title
                            .clone()
                            .unwrap_or_else(|| format!("{} {}", server.name, configured.tool)),
                        arguments: template_value(&configured.arguments, query),
                    })
            })
            .collect()
    }

    /// Construct a complete logical effect request without resolving credentials.
    pub fn request(
        &self,
        actor: Actor,
        context: ExecutionContext,
        operation: McpOperation,
    ) -> Result<EffectRequest, McpError> {
        self.request_step(actor, context, operation, None)
    }

    pub(super) fn request_step(
        &self,
        actor: Actor,
        context: ExecutionContext,
        operation: McpOperation,
        task_step: Option<crate::tasks::TaskStep>,
    ) -> Result<EffectRequest, McpError> {
        if self.unavailable_servers.contains_key(operation.server()) {
            return Err(McpError::Invalid(format!(
                "server {} executable is unavailable",
                operation.server()
            )));
        }
        let server = self
            .servers
            .get(operation.server())
            .ok_or_else(|| McpError::UnknownServer(operation.server().into()))?;
        if let McpOperation::CallTool {
            tool,
            description,
            annotations,
            arguments,
            input_schema,
            output_schema,
            schema_sha256,
            ..
        } = &operation
        {
            if !server.allowed_tools.allows(tool) {
                return Err(McpError::ToolDenied(format!("{}:{tool}", server.name)));
            }
            validate_call_review_metadata(
                description.as_deref(),
                annotations.as_ref(),
                input_schema,
                output_schema.as_deref(),
                schema_sha256,
            )?;
            validate_arguments(input_schema, arguments)?;
        }
        let action = Self::operation_action(server, &operation, task_step.as_ref());
        let input = McpEffectInput {
            operation,
            task_step,
            transport: server.transport,
            cwd: server.cwd.clone(),
            args: server.args.clone(),
            environment: server.environment.clone(),
            literal_environment: server.literal_environment.clone(),
            url: server.url.clone(),
            headers: server.headers.clone(),
            credential_headers: server.credential_headers.clone(),
            allow_stateless: server.allow_stateless,
            protocol_version: server.protocol_version,
            oauth: server.oauth.clone(),
            timeout_ms: server.timeout_ms,
            max_output_bytes: server.max_output_bytes,
            provenance: server.provenance.clone(),
        };
        let resource = match server.transport {
            McpTransportKind::Stdio => server.command.display().to_string(),
            McpTransportKind::StreamableHttp => server.url.clone().ok_or_else(|| {
                McpError::Invalid(format!("server {} has no configured URL", server.name))
            })?,
        };
        let mut request = effect_request(
            actor,
            &action,
            resource,
            serde_json::to_value(input).map_err(|error| McpError::Invalid(error.to_string()))?,
        );
        request.capabilities = vec!["mcp.invoke".into()];
        request.credential_references = server
            .environment
            .values()
            .cloned()
            .chain(
                server
                    .credential_headers
                    .values()
                    .map(|credential| credential.reference.clone()),
            )
            .chain(
                server
                    .oauth
                    .iter()
                    .filter_map(|oauth| oauth.client_secret_reference.clone()),
            )
            .map(|reference| CredentialReference {
                reference,
                value_hash: None,
            })
            .collect();
        request.context = context;
        Ok(request)
    }

    fn operation_action(
        server: &ConfiguredServer,
        operation: &McpOperation,
        task_step: Option<&crate::tasks::TaskStep>,
    ) -> String {
        if let Some(step) = task_step {
            return step.action().to_owned();
        }
        server.effect_action_prefix.as_ref().map_or_else(
            || operation.action().to_owned(),
            |prefix| match operation {
                McpOperation::ListTools { .. } => format!("{prefix}.tools"),
                McpOperation::CallTool { .. } => format!("{prefix}.call"),
            },
        )
    }

    fn configured(
        &self,
        input: &McpEffectInput,
        request: &EffectRequest,
    ) -> Result<&ConfiguredServer, ExecutionError> {
        let server = self
            .servers
            .get(input.operation.server())
            .ok_or_else(|| failed("MCP server is not configured"))?;
        let expected_action =
            Self::operation_action(server, &input.operation, input.task_step.as_ref());
        let expected_resource = match server.transport {
            McpTransportKind::Stdio => server.command.display().to_string(),
            McpTransportKind::StreamableHttp => server.url.clone().unwrap_or_default(),
        };
        if request.action != expected_action
            || request.resource != expected_resource
            || input.transport != server.transport
            || input.cwd != server.cwd
            || input.args != server.args
            || input.environment != server.environment
            || input.literal_environment != server.literal_environment
            || input.url != server.url
            || input.headers != server.headers
            || input.credential_headers != server.credential_headers
            || input.allow_stateless != server.allow_stateless
            || input.protocol_version != server.protocol_version
            || input.oauth != server.oauth
            || input.timeout_ms != server.timeout_ms
            || input.max_output_bytes != server.max_output_bytes
            || input.provenance != server.provenance
            || input.task_step.is_some() && (!server.enable_tasks || !input.operation.is_call())
        {
            return Err(failed(
                "MCP effect does not match its configured server identity",
            ));
        }
        if let McpOperation::CallTool {
            tool,
            description,
            annotations,
            arguments,
            input_schema,
            output_schema,
            schema_sha256,
            ..
        } = &input.operation
        {
            if !server.allowed_tools.allows(tool) {
                return Err(failed("MCP tool is not allowlisted"));
            }
            validate_call_review_metadata(
                description.as_deref(),
                annotations.as_ref(),
                input_schema,
                output_schema.as_deref(),
                schema_sha256,
            )
            .map_err(failed)?;
            validate_arguments(input_schema, arguments).map_err(failed)?;
        }
        Ok(server)
    }

    fn oauth_server(&self, server: &str) -> Result<(&ConfiguredServer, &McpOAuthConfig), McpError> {
        let configured = self
            .servers
            .get(server)
            .ok_or_else(|| McpError::UnknownServer(server.into()))?;
        let oauth = configured
            .oauth
            .as_ref()
            .ok_or_else(|| McpError::OAuth(format!("server {server} does not configure OAuth")))?;
        Ok((configured, oauth))
    }

    fn oauth_credential_store(
        &self,
        server: &ConfiguredServer,
    ) -> Result<oauth_store::OAuthCredentialStore, McpError> {
        let endpoint = server
            .url
            .as_deref()
            .ok_or_else(|| McpError::OAuth("OAuth server has no endpoint".into()))?;
        self.oauth_store
            .as_ref()
            .map(|factory| factory.store(&server.name, endpoint))
            .ok_or_else(|| McpError::OAuth("OAuth credential storage is unavailable".into()))
    }

    async fn oauth_manager(
        &self,
        server: &ConfiguredServer,
        resource_authority: ResourceAuthority,
        network_destinations: &[String],
        allowed_environment: &[String],
        timeout_ms: u64,
        max_output_bytes: u64,
    ) -> Result<AuthorizationManager, McpError> {
        let oauth = server
            .oauth
            .as_ref()
            .ok_or_else(|| McpError::OAuth("OAuth is not configured".into()))?;
        let redirect_uri = format!("http://127.0.0.1:{}/callback", oauth.callback_port);
        self.oauth_manager_with_redirect(
            server,
            resource_authority,
            network_destinations,
            allowed_environment,
            timeout_ms,
            max_output_bytes,
            &redirect_uri,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn oauth_manager_with_redirect(
        &self,
        server: &ConfiguredServer,
        resource_authority: ResourceAuthority,
        network_destinations: &[String],
        allowed_environment: &[String],
        timeout_ms: u64,
        max_output_bytes: u64,
        redirect_uri: &str,
    ) -> Result<AuthorizationManager, McpError> {
        let oauth = server
            .oauth
            .as_ref()
            .ok_or_else(|| McpError::OAuth("OAuth is not configured".into()))?;
        let endpoint = server
            .url
            .as_deref()
            .ok_or_else(|| McpError::OAuth("OAuth server has no endpoint".into()))?;
        let max_output_bytes = usize::try_from(max_output_bytes)
            .map_err(|_| McpError::OAuth("OAuth output bound is invalid".into()))?;
        let http = Arc::new(HardenedOAuthHttpClient::new(
            resource_authority,
            network_destinations.to_vec(),
            self.tls_roots.clone(),
            timeout_ms,
            max_output_bytes,
        ));
        let mut manager = AuthorizationManager::new_with_oauth_http_client(endpoint, http)
            .await
            .map_err(safe_oauth_error)?;
        manager.set_credential_store(self.oauth_credential_store(server)?);
        let metadata = manager.resolve_metadata().await.map_err(safe_oauth_error)?;
        manager.set_metadata(metadata.metadata);
        let mut client = OAuthClientConfig::new(&oauth.client_id, redirect_uri)
            .with_scopes(oauth.scopes.clone());
        if let Some(reference) = oauth.client_secret_reference.as_deref() {
            client = client.with_client_secret(resolve_oauth_client_secret(
                reference,
                resource_authority,
                allowed_environment,
                self.credentials.as_ref(),
            )?);
        }
        manager.configure_client(client).map_err(safe_oauth_error)?;
        Ok(manager)
    }
}

pub(super) fn resolve_path(workspace: &Path, path: &Path) -> Result<PathBuf, McpError> {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        workspace.join(path)
    };
    fs::canonicalize(&path).map_err(|error| {
        McpError::Invalid(format!(
            "MCP working directory {} could not resolve: {error}",
            path.display()
        ))
    })
}

fn validate_arguments(schema: &Value, arguments: &Value) -> Result<(), McpError> {
    if !arguments.is_object() || !schema.is_object() {
        return Err(McpError::InvalidArguments(
            "arguments and input schema must be JSON objects".into(),
        ));
    }
    let validator = crate::schema::validator(schema)
        .map_err(|error| McpError::InvalidArguments(format!("schema is invalid: {error}")))?;
    let messages = validator
        .iter_errors(arguments)
        .take(8)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    if !messages.is_empty() {
        return Err(McpError::InvalidArguments(messages.join("; ")));
    }
    Ok(())
}

fn validate_call_review_metadata(
    description: Option<&str>,
    annotations: Option<&McpToolAnnotations>,
    input_schema: &Value,
    output_schema: Option<&Value>,
    schema_sha256: &str,
) -> Result<(), McpError> {
    if description.is_some_and(|value| value.len() > 32 * 1024)
        || annotations
            .and_then(|value| value.title.as_deref())
            .is_some_and(|value| value.len() > 8 * 1024)
    {
        return Err(McpError::InvalidArguments(
            "MCP review description or annotation title exceeds its bound".into(),
        ));
    }
    let schema_bytes = serde_json::to_vec(input_schema)
        .map_err(|error| McpError::InvalidArguments(error.to_string()))?;
    if schema_bytes.len() > 256 * 1024 || schema_sha256 != hex_sha256(&schema_bytes) {
        return Err(McpError::InvalidArguments(
            "MCP review schema hash does not match the bounded input schema".into(),
        ));
    }
    validate_output_schema(output_schema).map_err(McpError::InvalidArguments)?;
    Ok(())
}

/// Validate a call against one released discovery record.
pub fn validate_tool_arguments(tool: &McpToolSummary, arguments: &Value) -> Result<(), McpError> {
    validate_call_review_metadata(
        tool.description.as_deref(),
        tool.annotations.as_ref(),
        &tool.input_schema,
        tool.output_schema.as_ref(),
        &tool.schema_sha256,
    )?;
    validate_arguments(&tool.input_schema, arguments)
}

fn template_value(value: &Value, query: &str) -> Value {
    match value {
        Value::String(value) => Value::String(value.replace("{query}", query)),
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| template_value(value, query))
                .collect(),
        ),
        Value::Object(values) => Value::Object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), template_value(value, query)))
                .collect(),
        ),
        value => value.clone(),
    }
}

fn resolve_environment(
    references: &BTreeMap<String, String>,
    credentials: &dyn CredentialResolver,
) -> Result<(BTreeMap<String, String>, Vec<String>), ExecutionError> {
    let mut environment = BTreeMap::new();
    let mut secrets = Vec::new();
    for (child_name, reference) in references {
        let value = credentials
            .resolve(reference)
            .map_err(|_| failed("MCP credential is unavailable"))?;
        secrets.push(value.clone());
        environment.insert(child_name.clone(), value);
    }
    Ok((environment, secrets))
}

fn resolve_http_headers(
    server: &ConfiguredServer,
    permit: &ExecutionPermit,
    credentials: &dyn CredentialResolver,
) -> Result<(HashMap<HeaderName, HeaderValue>, Vec<String>), ExecutionError> {
    let mut headers = HashMap::new();
    for (name, value) in &server.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| failed("MCP HTTP header name is invalid"))?;
        let value =
            HeaderValue::from_str(value).map_err(|_| failed("MCP HTTP header value is invalid"))?;
        headers.insert(name, value);
    }
    let mut secrets = Vec::new();
    for (name, credential) in &server.credential_headers {
        let reference = credential_reference(&credential.reference)
            .ok_or_else(|| failed("MCP credential reference is invalid"))?;
        if let CredentialReferenceKind::Environment(variable) = reference
            && permit.obligations().resource_authority != ResourceAuthority::Ambient
            && !permit
                .obligations()
                .allowed_environment
                .iter()
                .any(|allowed| allowed == variable)
        {
            return Err(failed(format!(
                "MCP credential environment variable {variable} is absent from permit obligations"
            )));
        }
        let secret = credentials
            .resolve(&credential.reference)
            .map_err(|_| failed("MCP credential is unavailable"))?;
        if secret.is_empty() || secret.bytes().any(|byte| matches!(byte, b'\r' | b'\n')) {
            return Err(failed("MCP credential resolved to an invalid value"));
        }
        let value = credential
            .scheme
            .as_ref()
            .map_or_else(|| secret.clone(), |scheme| format!("{scheme} {secret}"));
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| failed("MCP credential header name is invalid"))?;
        let mut value = HeaderValue::from_str(&value)
            .map_err(|_| failed("MCP credential header value is invalid"))?;
        value.set_sensitive(true);
        secrets.push(secret);
        headers.insert(name, value);
    }
    Ok((headers, secrets))
}

fn resolve_oauth_client_secret(
    reference: &str,
    resource_authority: ResourceAuthority,
    allowed_environment: &[String],
    credentials: &dyn CredentialResolver,
) -> Result<String, McpError> {
    let credential = credential_reference(reference)
        .ok_or_else(|| McpError::OAuth("OAuth client secret reference is invalid".into()))?;
    if let CredentialReferenceKind::Environment(variable) = credential
        && resource_authority != ResourceAuthority::Ambient
        && !allowed_environment
            .iter()
            .any(|allowed| allowed == variable)
    {
        return Err(McpError::OAuth(format!(
            "OAuth client secret environment variable {variable} is not permitted"
        )));
    }
    let secret = credentials
        .resolve(reference)
        .map_err(|_| McpError::OAuth("OAuth client secret is unavailable".into()))?;
    if secret.is_empty() || secret.bytes().any(|byte| matches!(byte, b'\r' | b'\n')) {
        return Err(McpError::OAuth(
            "OAuth client secret resolved to an invalid value".into(),
        ));
    }
    Ok(secret)
}

fn validate_oauth_authorization_url(
    authorization_url: &str,
    resource_authority: ResourceAuthority,
    destinations: &[String],
) -> Result<(), McpError> {
    let url = url::Url::parse(authorization_url)
        .map_err(|_| McpError::OAuth("authorization URL is invalid".into()))?;
    let host = url
        .host_str()
        .ok_or_else(|| McpError::OAuth("authorization URL has no host".into()))?;
    let loopback = host.eq_ignore_ascii_case("localhost")
        || colossus_network::parse_host_ip(host).is_some_and(|address| address.is_loopback());
    if (resource_authority != ResourceAuthority::Ambient
        && url.scheme() != "https"
        && !(url.scheme() == "http" && loopback))
        || (resource_authority == ResourceAuthority::Ambient
            && !matches!(url.scheme(), "http" | "https"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(McpError::OAuth("authorization URL is unsafe".into()));
    }
    if resource_authority != ResourceAuthority::Ambient
        && colossus_policy::network_destination_match(destinations, authorization_url)
            .map_err(|_| McpError::OAuth("authorization URL origin is invalid".into()))?
            .is_none()
    {
        return Err(McpError::OAuth(
            "authorization URL origin is not permitted".into(),
        ));
    }
    Ok(())
}

fn validate_callback_url(callback_url: &str, port: u16) -> Result<(), McpError> {
    let url = url::Url::parse(callback_url)
        .map_err(|_| McpError::OAuth("callback URL is invalid".into()))?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port_or_known_default() != Some(port)
        || url.path() != "/callback"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(McpError::OAuth(
            "callback URL does not match the configured loopback endpoint".into(),
        ));
    }
    Ok(())
}

fn safe_oauth_error(error: AuthError) -> McpError {
    match error {
        AuthError::AuthorizationRequired | AuthError::TokenExpired => {
            McpError::AuthorizationRequired("interactive login is required".into())
        }
        AuthError::PkceUnsupported => {
            McpError::OAuth("authorization server does not support PKCE-S256".into())
        }
        AuthError::AuthorizationServerMismatch { .. }
        | AuthError::AuthorizationServerMissingIssuer { .. } => {
            McpError::OAuth("authorization server issuer validation failed".into())
        }
        AuthError::NoAuthorizationSupport => {
            McpError::OAuth("server does not advertise OAuth authorization support".into())
        }
        _ => McpError::OAuth("authorization protocol failed".into()),
    }
}

fn mcp_oauth_execution_error(error: McpError) -> ExecutionError {
    match error {
        McpError::AuthorizationRequired(_) => {
            failed("MCP authorization required; run `colossus mcp auth login SERVER`")
        }
        _ => failed("MCP OAuth setup failed"),
    }
}

fn auth_execution_error(error: AuthError) -> ExecutionError {
    mcp_oauth_execution_error(safe_oauth_error(error))
}

pub(super) fn protocol_input(operation: &McpOperation) -> Result<Vec<u8>, ExecutionError> {
    let _ = operation_message(operation)?;
    let initialize = InitializeRequestParams::new(
        ClientCapabilities::default(),
        Implementation::new("colossus", env!("CARGO_PKG_VERSION")),
    )
    .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE);
    // The sandbox sends subsequent frames after validating this reply.
    let message = json!({
        "jsonrpc": "2.0", "id": INITIALIZE_REQUEST_ID,
        "method": "initialize", "params": initialize,
    });
    let mut bytes = serde_json::to_vec(&message).map_err(failed)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn operation_message(operation: &McpOperation) -> Result<Value, ExecutionError> {
    Ok(match operation {
        McpOperation::ListTools { cursor, .. } => {
            if cursor.is_some() {
                return Err(failed("MCP cursors cannot be resumed across processes"));
            }
            json!({"jsonrpc":"2.0", "id":MCP_REQUEST_ID, "method":"tools/list", "params":{}})
        }
        McpOperation::CallTool {
            tool, arguments, ..
        } => {
            json!({"jsonrpc":"2.0", "id":MCP_REQUEST_ID, "method":"tools/call", "params":{"name":tool, "arguments":arguments}})
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxResult {
    backend: String,
    exit_code: Option<i32>,
    success: bool,
    timed_out: bool,
    resource_limit_exceeded: Option<String>,
    output_truncated: bool,
    stdout_base64: String,
    stderr_base64: String,
    #[serde(default)]
    observed_origins: Vec<String>,
}

fn process_stdout(bytes: &[u8], operation: &McpOperation) -> Result<Vec<u8>, ExecutionError> {
    let result: SandboxResult = serde_json::from_slice(bytes)
        .map_err(|error| operation_error(operation, format!("invalid sandbox result: {error}")))?;
    let _ = (
        &result.backend,
        &result.stderr_base64,
        &result.observed_origins,
    );
    if result.timed_out || result.resource_limit_exceeded.is_some() || result.output_truncated {
        McpDiagnosticCapture::current().fail(
            if result.timed_out {
                McpDiagnosticCode::Timeout
            } else if result.output_truncated {
                McpDiagnosticCode::ResponseTooLarge
            } else {
                McpDiagnosticCode::Process
            },
            None,
        );
        return Err(operation_error(
            operation,
            "MCP process timed out, exceeded a resource limit, or truncated protocol output",
        ));
    }
    let stdout = BASE64
        .decode(&result.stdout_base64)
        .map_err(|error| operation_error(operation, format!("invalid MCP stdout: {error}")))?;
    if !result.success || result.exit_code != Some(0) {
        // A valid complete response is still considered below; absence remains unknown for calls.
        if response_value(&stdout, MCP_REQUEST_ID).is_err() {
            McpDiagnosticCapture::current().fail(McpDiagnosticCode::Process, None);
            return Err(operation_error(
                operation,
                format!("MCP server exited with status {:?}", result.exit_code),
            ));
        }
    }
    Ok(stdout)
}

fn response_value(bytes: &[u8], id: i64) -> Result<Value, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "MCP stdout is not UTF-8".to_owned())?;
    let mut found = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if line.len() > MAX_PROTOCOL_LINE_BYTES {
            return Err("MCP response line exceeds its bound".into());
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|error| format!("MCP stdout contains non-protocol data: {error}"))?;
        if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err("MCP response has an invalid JSON-RPC version".into());
        }
        if value.get("id").and_then(Value::as_i64) == Some(id) && found.replace(value).is_some() {
            return Err(format!("MCP server returned duplicate response id {id}"));
        }
    }
    found.ok_or_else(|| format!("MCP server returned no response for id {id}"))
}

fn response_result(bytes: &[u8], id: i64) -> Result<Value, String> {
    let value = response_value(bytes, id)?;
    if let Some(error) = value.get("error") {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32_000);
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown MCP error");
        return Err(format!("MCP JSON-RPC error {code}: {message}"));
    }
    value
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP response has neither result nor error".into())
}

fn call_response_result(bytes: &[u8], id: i64) -> Result<CallToolResult, String> {
    let value = response_value(bytes, id)?;
    if let Some(error) = value.get("error") {
        let error: ErrorData = serde_json::from_value(error.clone())
            .map_err(|error| format!("invalid MCP JSON-RPC error: {error}"))?;
        return Ok(confirmed_protocol_error_result(error));
    }
    let result = value
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP response has neither result nor error".to_owned())?;
    serde_json::from_value(result).map_err(|error| format!("invalid MCP tool result: {error}"))
}

fn validate_initialize(stdout: &[u8]) -> Result<(), String> {
    McpDiagnosticCapture::current().stage(McpDiagnosticStage::Initialize);
    let result: InitializeResult =
        serde_json::from_value(response_result(stdout, INITIALIZE_REQUEST_ID)?)
            .map_err(|error| format!("invalid MCP initialize result: {error}"))?;
    if !ProtocolVersion::KNOWN_VERSIONS.contains(&result.protocol_version)
        || result.protocol_version > ProtocolVersion::LATEST_WITH_INITIALIZE
        || result.capabilities.tools.is_none()
    {
        return Err(format!(
            "MCP server negotiated unsupported protocol {} or omitted tools capability",
            result.protocol_version
        ));
    }
    Ok(())
}

pub(super) fn parse_tools(
    stdout: &[u8],
    server: &ConfiguredServer,
) -> Result<McpToolsPage, String> {
    validate_initialize(stdout)?;
    McpDiagnosticCapture::current().stage(McpDiagnosticStage::ListTools);
    let mut result = ListToolsResult::default();
    let mut cursors = BTreeSet::new();
    let mut names = BTreeSet::new();
    for page_number in 0..MAX_MCP_PAGES {
        let raw = response_result(stdout, MCP_REQUEST_ID + page_number as i64)?;
        let mut message = json!({"result": raw});
        let raw_tools = message
            .pointer("/result/tools")
            .and_then(Value::as_array)
            .ok_or_else(|| "invalid MCP tools result".to_owned())?;
        for tool in raw_tools {
            let name = tool
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| "invalid MCP tool name".to_owned())?;
            if !names.insert(name.to_owned()) || names.len() > MAX_MCP_TOOLS {
                return Err(
                    "MCP discovery returned duplicate tools or exceeded its tool bound".into(),
                );
            }
        }
        crate::wire::filter_unsupported_task_tools(&mut message);
        let page: ListToolsResult = serde_json::from_value(message["result"].take())
            .map_err(|_| "invalid MCP tools result".to_owned())?;
        let next = page.next_cursor;
        result.tools.extend(page.tools);
        let Some(next) = next else {
            break;
        };
        if next.is_empty()
            || next.len() > 8 * 1024
            || !cursors.insert(next)
            || page_number + 1 == MAX_MCP_PAGES
        {
            return Err(
                "MCP discovery returned an invalid cursor or exceeded its page bound".into(),
            );
        }
    }
    McpDiagnosticCapture::current().stage(McpDiagnosticStage::ValidateResponse);
    parse_tools_result(result, server)
}

pub(super) fn parse_tools_result(
    result: ListToolsResult,
    server: &ConfiguredServer,
) -> Result<McpToolsPage, String> {
    if result
        .next_cursor
        .as_ref()
        .is_some_and(|value| value.is_empty() || value.len() > 8 * 1024)
    {
        return Err("MCP tools cursor exceeds its bound or is empty".into());
    }
    if result.tools.len() > MAX_MCP_TOOLS {
        return Err(format!("MCP page exceeds {MAX_MCP_TOOLS} tools"));
    }
    let mut tools = Vec::new();
    let mut names = BTreeSet::new();
    for tool in result.tools {
        let name = tool.name.into_owned();
        if !server.allowed_tools.allows(&name) {
            continue;
        }
        validate_name(&name, "tool").map_err(|error| error.to_string())?;
        if !names.insert(name.clone()) {
            return Err(format!("MCP server returned duplicate tool {name}"));
        }
        let input_schema = Value::Object((*tool.input_schema).clone());
        let schema_bytes = serde_json::to_vec(&input_schema).map_err(|error| error.to_string())?;
        if schema_bytes.len() > 256 * 1024 {
            return Err(format!("MCP tool {name} schema exceeds its bound"));
        }
        crate::schema::validator(&input_schema)
            .map_err(|error| format!("MCP tool {name} schema is invalid: {error}"))?;
        let output_schema = tool
            .output_schema
            .map(|schema| Value::Object((*schema).clone()));
        validate_output_schema(output_schema.as_ref())?;
        if matches!(
            &server.allowed_tools,
            ToolAllowlist::All | ToolAllowlist::Patterns(_)
        ) && (tool
            .title
            .as_ref()
            .is_some_and(|value| value.len() > 8 * 1024)
            || tool
                .description
                .as_ref()
                .is_some_and(|value| value.len() > 32 * 1024)
            || tool
                .annotations
                .as_ref()
                .and_then(|annotations| annotations.title.as_ref())
                .is_some_and(|value| value.len() > 8 * 1024))
        {
            return Err(format!(
                "MCP tool {name} title, description, or annotation title exceeds its bound"
            ));
        }
        tools.push(McpToolSummary {
            server: server.name.clone(),
            name,
            title: tool.title.map(|value| bounded_string(&value, 8 * 1024)),
            description: tool
                .description
                .map(|value| bounded_string(&value, 32 * 1024)),
            annotations: tool.annotations.map(|annotations| McpToolAnnotations {
                title: annotations
                    .title
                    .map(|value| bounded_string(&value, 8 * 1024)),
                read_only_hint: annotations.read_only_hint,
                destructive_hint: annotations.destructive_hint,
                idempotent_hint: annotations.idempotent_hint,
                open_world_hint: annotations.open_world_hint,
            }),
            input_schema,
            output_schema,
            schema_sha256: hex_sha256(&schema_bytes),
        });
    }
    tools.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(McpToolsPage {
        server: server.name.clone(),
        tools,
        next_cursor: result.next_cursor.filter(|value| !value.is_empty()),
    })
}

pub(super) fn parse_call(
    stdout: &[u8],
    server: &ConfiguredServer,
    tool: &str,
    secrets: &[String],
) -> Result<McpCallOutput, String> {
    validate_initialize(stdout)?;
    let result = call_response_result(stdout, MCP_REQUEST_ID)?;
    parse_call_result(result, server, tool, secrets)
}

fn parse_call_result(
    result: CallToolResult,
    server: &ConfiguredServer,
    tool: &str,
    secrets: &[String],
) -> Result<McpCallOutput, String> {
    let mut value = serde_json::to_value(result).map_err(|error| error.to_string())?;
    redact_value(&mut value, secrets);
    let result = serde_json::from_value(value).map_err(|error| error.to_string())?;
    Ok(McpCallOutput {
        server: server.name.clone(),
        tool: tool.into(),
        result,
    })
}

fn validate_output_schema(schema: Option<&Value>) -> Result<(), String> {
    if let Some(schema) = schema {
        if !schema.is_object()
            || serde_json::to_vec(schema)
                .map_err(|_| "invalid MCP output schema")?
                .len()
                > 256 * 1024
        {
            return Err("MCP output schema is not a bounded object".into());
        }
        crate::schema::validator(schema).map_err(|_| "MCP output schema is invalid")?;
    }
    Ok(())
}

pub(super) fn validate_call_output(
    result: &CallToolResult,
    operation: &McpOperation,
) -> Result<(), String> {
    if result.is_error == Some(true) {
        return Ok(());
    }
    if let McpOperation::CallTool {
        output_schema: Some(schema),
        ..
    } = operation
    {
        let structured = result.structured_content.as_ref().ok_or_else(|| {
            "MCP tool omitted structuredContent required by outputSchema".to_owned()
        })?;
        let validator =
            crate::schema::validator(schema).map_err(|_| "MCP output schema is invalid")?;
        if !validator.is_valid(structured) {
            return Err("MCP structuredContent does not match the authorized outputSchema".into());
        }
    }
    Ok(())
}

pub(super) enum RemoteOperationResult {
    Tools(ListToolsResult),
    Call(CallToolResult),
    Task(crate::remote_tasks::TaskStart),
}

fn confirmed_protocol_error_result(error: ErrorData) -> CallToolResult {
    const MAX_ERROR_MESSAGE_CHARS: usize = 32 * 1024;

    let message_chars = error.message.chars().count();
    let message = bounded_string(&error.message, MAX_ERROR_MESSAGE_CHARS);
    CallToolResult::error(vec![ContentBlock::text(
        json!({
            "error": {
                "type": "mcp_json_rpc_error",
                "code": error.code.0,
                "message": message,
                "message_truncated": message_chars > MAX_ERROR_MESSAGE_CHARS,
            }
        })
        .to_string(),
    )])
}

pub(super) fn remote_call_failure(
    error: ServiceError,
    operation: &McpOperation,
) -> Result<RemoteOperationResult, ExecutionError> {
    match error {
        // A complete JSON-RPC error frame confirms that the server answered this
        // request. Normalize it into the MCP tool-error channel so the released,
        // redacted result can guide a later turn. Transport loss and timeouts still
        // have unknown outcomes and must terminate the run.
        ServiceError::McpError(error) => Ok(RemoteOperationResult::Call(
            confirmed_protocol_error_result(error),
        )),
        _ => Err(operation_error(
            operation,
            "MCP Streamable HTTP operation failed",
        )),
    }
}

pub(super) fn redact_value(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(text) => {
            for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
                if text.contains(secret) {
                    *text = text.replace(secret, "<redacted>");
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                redact_value(value, secrets);
            }
        }
        Value::Object(values) => {
            for value in values.values_mut() {
                redact_value(value, secrets);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn value_contains_secret(value: &Value, secrets: &[String]) -> bool {
    match value {
        Value::String(text) => secrets
            .iter()
            .any(|secret| !secret.is_empty() && text.contains(secret)),
        Value::Array(values) => values
            .iter()
            .any(|value| value_contains_secret(value, secrets)),
        Value::Object(values) => values
            .values()
            .any(|value| value_contains_secret(value, secrets)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

pub(super) fn tools_page_contains_secret(page: &McpToolsPage, secrets: &[String]) -> bool {
    serde_json::to_value(page).is_ok_and(|value| value_contains_secret(&value, secrets))
}

fn redact_text(mut text: String, secrets: &[String]) -> String {
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        text = text.replace(secret, "<redacted>");
    }
    text
}

fn bounded_string(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn hex_sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn failed(error: impl std::fmt::Display) -> ExecutionError {
    ExecutionError::Failed(error.to_string())
}

fn operation_error(operation: &McpOperation, error: impl std::fmt::Display) -> ExecutionError {
    if operation.is_call() {
        ExecutionError::OutcomeUnknown(format!("MCP tool outcome cannot be confirmed: {error}"))
    } else {
        failed(error)
    }
}

pub(super) fn remote_timeout_error(
    operation: &McpOperation,
    call_dispatched: bool,
) -> ExecutionError {
    if operation.is_call() && call_dispatched {
        operation_error(operation, "MCP HTTP operation timed out")
    } else if operation.is_call() {
        failed("MCP HTTP operation timed out before tool dispatch")
    } else {
        failed("MCP HTTP operation timed out")
    }
}

pub(super) fn bounded_result(
    value: &impl Serialize,
    max_output_bytes: u64,
) -> Result<QuarantinedEffectResult, ExecutionError> {
    let bytes = serde_json::to_vec(value).map_err(failed)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_output_bytes {
        return Err(failed("MCP adapter result exceeds its policy output bound"));
    }
    Ok(QuarantinedEffectResult {
        media_type: "application/json".into(),
        bytes,
        effect_succeeded: true,
    })
}

pub(super) fn bounded_call_result(
    output: &McpCallOutput,
    max_output_bytes: u64,
) -> Result<QuarantinedEffectResult, ExecutionError> {
    let bytes = serde_json::to_vec(output).map_err(failed)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) <= max_output_bytes {
        return Ok(QuarantinedEffectResult {
            media_type: "application/json".into(),
            bytes,
            effect_succeeded: true,
        });
    }
    if output.result.is_error != Some(true) {
        return Err(failed("MCP adapter result exceeds its policy output bound"));
    }

    // A complete MCP error is a confirmed outcome, even when its released result is
    // larger than a server-specific output cap. Preserve that certainty in a compact,
    // valid CallToolResult rather than reclassifying the call as outcome-unknown.
    let original_bytes = bytes.len();
    let original_sha256 = hex_sha256(&bytes);
    let original = String::from_utf8(bytes).map_err(failed)?;
    let original_error_type = if original.contains("mcp_json_rpc_error") {
        "mcp_json_rpc_error"
    } else {
        "mcp_tool_error"
    };
    let original_chars = original.chars().count();
    let mut preview_chars = original_chars.min(32 * 1024);
    loop {
        let compact = McpCallOutput {
            server: output.server.clone(),
            tool: output.tool.clone(),
            result: CallToolResult::error(vec![ContentBlock::text(
                json!({
                    "error": {
                        "type": "mcp_confirmed_error",
                        "original_error_type": original_error_type,
                        "preview": bounded_string(&original, preview_chars),
                        "preview_truncated": preview_chars < original_chars,
                        "original_bytes": original_bytes,
                        "original_sha256": original_sha256,
                    }
                })
                .to_string(),
            )]),
        };
        let compact_bytes = serde_json::to_vec(&compact).map_err(failed)?;
        let compact_len = u64::try_from(compact_bytes.len()).unwrap_or(u64::MAX);
        if compact_len <= max_output_bytes {
            return Ok(QuarantinedEffectResult {
                media_type: "application/json".into(),
                bytes: compact_bytes,
                effect_succeeded: true,
            });
        }
        if preview_chars == 0 {
            return Err(failed(
                "MCP confirmed-error envelope exceeds its policy output bound",
            ));
        }
        let excess = compact_len.saturating_sub(max_output_bytes);
        preview_chars =
            preview_chars.saturating_sub(usize::try_from(excess).unwrap_or(usize::MAX).max(1));
    }
}

#[async_trait]
impl EffectExecutor for McpExecutor {
    fn supports_interruption(&self, request: &EffectRequest) -> bool {
        // Detached Tasks need their existing cancellation handshake. Stdio
        // commands retain ownership through their sandbox process supervisor.
        serde_json::from_value::<McpEffectInput>(request.content.clone()).is_ok_and(|input| {
            input.transport == McpTransportKind::StreamableHttp
                && input.oauth.is_none()
                && input.task_step.is_none()
                && self
                    .configured(&input, request)
                    .is_ok_and(|server| !server.enable_tasks)
        })
    }

    async fn execute(
        &self,
        request: &EffectRequest,
        permit: ExecutionPermit,
    ) -> Result<QuarantinedEffectResult, ExecutionError> {
        let call_started = tokio::time::Instant::now();
        if !matches!(
            request.action.as_str(),
            "mcp.tools" | "mcp.call" | "mcp.tasks.get" | "mcp.tasks.cancel"
        ) && !request.action.starts_with("plugin.mcp.")
        {
            return Err(failed("MCP executor received another action"));
        }
        let input: McpEffectInput = serde_json::from_value(request.content.clone())
            .map_err(|error| failed(format!("invalid MCP effect input: {error}")))?;
        let mut server = self.configured(&input, request)?.clone();
        if let Some(step) = &input.task_step {
            crate::tasks::verify_step(request, step)?;
        }
        let max_output_bytes = server
            .max_output_bytes
            .unwrap_or(permit.obligations().max_output_bytes)
            .min(permit.obligations().max_output_bytes);
        let timeout_ms = server
            .timeout_ms
            .unwrap_or(permit.obligations().timeout_ms)
            .min(permit.obligations().timeout_ms);
        server.max_output_bytes = Some(max_output_bytes);
        server.timeout_ms = Some(timeout_ms);
        if server.transport == McpTransportKind::StreamableHttp {
            let diagnostics = McpDiagnosticCapture::current();
            if let Some(
                step @ (crate::tasks::TaskStep::Get { .. } | crate::tasks::TaskStep::Cancel { .. }),
            ) = &input.task_step
            {
                return self
                    .execute_task_observation(request, &permit, &input.operation, step, &server)
                    .await;
            }
            let endpoint = server
                .url
                .as_deref()
                .ok_or_else(|| failed("MCP Streamable HTTP server has no endpoint"))?;
            let http = HardenedStreamableHttpClient::new(
                endpoint,
                &permit,
                &self.tls_roots,
                &input.operation,
                timeout_ms,
                max_output_bytes,
            )
            .await?;
            diagnostics.stage(McpDiagnosticStage::Credentials);
            let (headers, mut secrets) =
                resolve_http_headers(&server, &permit, self.credentials.as_ref())?;
            let timeout = Duration::from_millis(timeout_ms);
            let deadline = call_started
                .checked_add(timeout)
                .ok_or_else(|| failed("MCP effect deadline is invalid"))?;
            let call_dispatched = AtomicBool::new(false);
            let result = if server.oauth.is_some() {
                let _oauth_guard = self
                    .lock_oauth(&server.name, timeout_ms)
                    .await
                    .map_err(mcp_oauth_execution_error)?;
                let manager = self
                    .oauth_manager(
                        &server,
                        permit.obligations().resource_authority,
                        &permit.obligations().network_destinations,
                        &permit.obligations().allowed_environment,
                        timeout_ms,
                        max_output_bytes,
                    )
                    .await
                    .map_err(mcp_oauth_execution_error)?;
                let http = AuthClient::new(http, manager);
                let access_token = http
                    .get_access_token()
                    .await
                    .map_err(auth_execution_error)?;
                secrets.push(access_token);
                tokio::time::timeout(
                    timeout,
                    execute_with_tasks(
                        http,
                        &server,
                        &input.operation,
                        headers.clone(),
                        &call_dispatched,
                        None,
                        false,
                    ),
                )
                .await
            } else {
                tokio::time::timeout(
                    timeout,
                    execute_with_tasks(
                        http.clone(),
                        &server,
                        &input.operation,
                        headers.clone(),
                        &call_dispatched,
                        (input.task_step.is_some()
                            || server.enable_tasks && !input.operation.is_call())
                        .then_some(&http),
                        server.enable_tasks && crate::tasks::eligible(request),
                    ),
                )
                .await
            }
            .map_err(|_| {
                diagnostics.fail(McpDiagnosticCode::Timeout, None);
                remote_timeout_error(&input.operation, call_dispatched.load(Ordering::Acquire))
            })??;
            diagnostics.stage(McpDiagnosticStage::ValidateResponse);
            return match (&input.operation, result) {
                (McpOperation::ListTools { .. }, RemoteOperationResult::Tools(result)) => {
                    let page = parse_tools_result(result, &server)
                        .map_err(|error| failed(redact_text(error, &secrets)))?;
                    if tools_page_contains_secret(&page, &secrets) {
                        return Err(failed(
                            "MCP discovery contained a configured credential and was rejected",
                        ));
                    }
                    bounded_result(&page, max_output_bytes)
                }
                (McpOperation::CallTool { tool, .. }, RemoteOperationResult::Call(result)) => {
                    if input.task_step.is_some() {
                        task_transport::reject_task_secret_keys(&result, &secrets)?;
                    }
                    validate_call_output(&result, &input.operation)
                        .map_err(|error| operation_error(&input.operation, error))?;
                    let output = parse_call_result(result, &server, tool, &secrets)
                        .map_err(|error| operation_error(&input.operation, error))?;
                    bounded_call_result(&output, max_output_bytes)
                        .map_err(|error| operation_error(&input.operation, error))
                }
                (McpOperation::CallTool { .. }, RemoteOperationResult::Task(started)) => {
                    crate::tasks::adopt(
                        request,
                        &permit,
                        &headers,
                        started,
                        max_output_bytes,
                        call_started,
                        deadline,
                    )
                }
                _ => Err(operation_error(
                    &input.operation,
                    "MCP HTTP response did not match the requested operation",
                )),
            };
        }
        let diagnostics = McpDiagnosticCapture::current();
        diagnostics.stage(McpDiagnosticStage::Credentials);
        let (mut environment, secrets) =
            resolve_environment(&server.environment, self.credentials.as_ref())?;
        for (name, value) in &server.literal_environment {
            if environment.insert(name.clone(), value.clone()).is_some() {
                return Err(failed(
                    "plugin literal environment conflicts with a credential overlay",
                ));
            }
        }
        let protocol = protocol_input(&input.operation)?;
        let process = ProcessSpec {
            shell_command: false,
            lifetime: None,
            cwd: server
                .cwd
                .clone()
                .ok_or_else(|| failed("stdio MCP server has no working directory"))?,
            args: server.args.clone(),
            environment,
            stdin_base64: Some(BASE64.encode(protocol)),
            stdin_completion: Some(ProcessStdinCompletion::McpExchange {
                request: operation_message(&input.operation)?,
            }),
            timeout_ms: server.timeout_ms,
            max_output_bytes: server.max_output_bytes,
        };
        let mut process_request = request.clone();
        process_request.content = serde_json::to_value(process).map_err(failed)?;
        diagnostics.stage(McpDiagnosticStage::Process);
        let process_result = match self
            .process
            .execute(&process_request, permit)
            .await
            .inspect_err(|error| {
                diagnostics.fail(crate::diagnostics::process_failure(error), None);
            }) {
            Ok(result) => result,
            Err(ExecutionError::OutcomeUnknown(error)) => {
                return Err(ExecutionError::OutcomeUnknown(error));
            }
            Err(error) if input.operation.is_call() => {
                return Err(operation_error(&input.operation, error));
            }
            Err(error) => return Err(error),
        };
        let stdout = process_stdout(&process_result.bytes, &input.operation)?;
        match &input.operation {
            McpOperation::ListTools { .. } => {
                let page = parse_tools(&stdout, &server)
                    .map_err(|error| failed(redact_text(error, &secrets)))?;
                if tools_page_contains_secret(&page, &secrets) {
                    return Err(failed(
                        "MCP discovery contained a configured credential and was rejected",
                    ));
                }
                bounded_result(&page, max_output_bytes)
            }
            McpOperation::CallTool { tool, .. } => {
                let result = call_response_result(&stdout, MCP_REQUEST_ID).map_err(|error| {
                    operation_error(&input.operation, redact_text(error, &secrets))
                })?;
                validate_call_output(&result, &input.operation)
                    .map_err(|error| operation_error(&input.operation, error))?;
                let output = parse_call(&stdout, &server, tool, &secrets).map_err(|error| {
                    operation_error(&input.operation, redact_text(error, &secrets))
                })?;
                bounded_call_result(&output, max_output_bytes)
                    .map_err(|error| operation_error(&input.operation, error))
            }
        }
    }
}

#[cfg(test)]
mod credential_tests {
    use super::*;
    use colossus_ports::CredentialResolutionError;

    struct HostCredentials;

    impl CredentialResolver for HostCredentials {
        fn resolve(&self, reference: &str) -> Result<String, CredentialResolutionError> {
            (reference == "host:mcp-secret")
                .then(|| "native-secret".to_owned())
                .ok_or(CredentialResolutionError::Unavailable)
        }
    }

    #[test]
    fn stdio_environment_resolves_injected_host_credentials_late() {
        let references = BTreeMap::from([("MCP_TOKEN".into(), "host:mcp-secret".into())]);

        let (environment, secrets) =
            resolve_environment(&references, &HostCredentials).expect("host credential");

        assert_eq!(environment["MCP_TOKEN"], "native-secret");
        assert_eq!(secrets, ["native-secret"]);
    }

    #[test]
    fn oauth_client_secret_resolves_injected_host_credentials_late() {
        let secret = resolve_oauth_client_secret(
            "host:mcp-secret",
            ResourceAuthority::Declared,
            &[],
            &HostCredentials,
        )
        .expect("host OAuth client secret");

        assert_eq!(secret, "native-secret");
    }
}
