use super::*;
#[path = "tests/codex_shared.rs"]
mod codex_shared;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use colossus_contracts::{
    DecisionOutcome, EffectPhase, PolicyDecision, ProviderEvent, SandboxBoundaryMode,
};
use colossus_policy::{
    BuiltInPolicy, DenyApproval, EffectGateway, ExecutionError, GatewayError,
    ReleasedEffectObserver, ReleasedEffectResult, SafetyKernel, SandboxBoundaryGate,
    effect_request, system_actor,
};
use colossus_ports::{CredentialResolutionError, EventJournal, PolicyDecisionPoint};
use colossus_testkit::InMemoryEventJournal;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, ExtendedKeyUsagePurpose, IsCa, KeyPair,
};
use rustls::{
    ServerConfig,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
};
#[cfg(not(windows))]
use std::fs;
#[cfg(windows)]
use std::path::PathBuf;
use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;

#[path = "anthropic/gateway_tests.rs"]
mod anthropic_gateway_tests;
#[path = "codex_catalog_tests.rs"]
mod codex_catalog_tests;
#[path = "error/gateway_tests.rs"]
mod failure_tests;
#[path = "image_view_tests.rs"]
mod image_view_tests;
#[path = "logging_gateway_tests.rs"]
mod logging_gateway_tests;
#[path = "retry_tests.rs"]
mod retry_tests;
#[path = "stream_diagnostics_tests.rs"]
mod stream_diagnostics_tests;

struct CountingCredentialResolver {
    calls: AtomicUsize,
}

struct CountingHostCredentialResolver {
    calls: AtomicUsize,
    resolver: HostCredentialResolver,
}

#[test]
fn ambient_provider_profiles_allow_non_loopback_http_only_explicitly() {
    assert!(
        ProviderProfile::new(
            "private",
            ProviderKind::OpenAiCompatible,
            Some("http://10.0.0.8:8080/v1".into()),
            None,
            1_000,
        )
        .is_err()
    );
    ProviderProfile::new_with_resource_authority(
        "private",
        ProviderKind::OpenAiCompatible,
        Some("http://10.0.0.8:8080/v1".into()),
        None,
        1_000,
        ResourceAuthority::Ambient,
    )
    .expect("ambient private HTTP provider");
}

struct ProviderPostDenyPolicy(BuiltInPolicy);

fn model_request_with_tools(names: &[&str]) -> ModelRequest {
    ModelRequest {
        instructions: "test".into(),
        messages: vec![ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::User,
            content: "use a tool".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }],
        tools: names
            .iter()
            .map(|name| ModelToolDefinition {
                name: (*name).into(),
                description: "Test tool.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
            })
            .collect(),
        max_output_tokens: None,
    }
}

fn image_reference() -> ModelImageReference {
    ModelImageReference {
        artifact_id: format!("artifact-{}", "a".repeat(64)),
        file_name: "diagram.png".into(),
        media_type: "image/png".into(),
        size_bytes: 3,
        sha256: "b".repeat(64),
        width_pixels: 640,
        height_pixels: 480,
        detail: colossus_contracts::ModelImageDetail::Auto,
    }
}

fn multipart_model_request() -> (ModelRequest, ModelImageReference, ProviderResolvedImages) {
    let image = image_reference();
    let request = ModelRequest {
        instructions: "inspect the supplied image".into(),
        messages: vec![ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::User,
            content: ModelContent::Parts(vec![
                ModelContentPart::Text {
                    text: "before".into(),
                },
                ModelContentPart::Image {
                    image: image.clone(),
                },
                ModelContentPart::Text {
                    text: "after".into(),
                },
            ]),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }],
        tools: Vec::new(),
        max_output_tokens: None,
    };
    let mut images = ProviderResolvedImages::default();
    images
        .insert(&image, "data:image/png;base64,cG5n".into())
        .expect("resolved image");
    (request, image, images)
}

#[async_trait]
impl PolicyDecisionPoint for ProviderPostDenyPolicy {
    async fn decide(
        &self,
        request: &EffectRequest,
    ) -> Result<PolicyDecision, colossus_ports::PolicyError> {
        let mut decision = self.0.decide(request).await?;
        if request.phase == EffectPhase::PostEffect {
            decision.outcome = DecisionOutcome::Deny;
            decision.reason = "provider content denied by post-effect policy".into();
        }
        Ok(decision)
    }

    async fn doctor(&self) -> Result<Value, colossus_ports::PolicyError> {
        self.0.doctor().await
    }
}

impl CountingCredentialResolver {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

impl CredentialResolver for CountingCredentialResolver {
    fn resolve(&self, reference: &str) -> Result<String, CredentialResolutionError> {
        assert_eq!(reference, "env:UNIT_PROVIDER_KEY");
        self.calls.fetch_add(1, Ordering::AcqRel);
        Ok("unit-secret".into())
    }
}

impl CountingHostCredentialResolver {
    fn new(secret: &str) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            resolver: HostCredentialResolver::new([("provider-main".into(), secret.to_owned())])
                .expect("host credentials"),
        }
    }
}

impl CredentialResolver for CountingHostCredentialResolver {
    fn resolve(&self, reference: &str) -> Result<String, CredentialResolutionError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.resolver.resolve(reference)
    }
}

#[test]
fn host_credentials_are_strict_bounded_and_debug_redacted() {
    let resolver =
        HostCredentialResolver::new([("provider-main".into(), "must-not-appear".into())])
            .expect("host credentials");
    assert_eq!(
        resolver.resolve("host:provider-main").expect("resolved"),
        "must-not-appear"
    );
    assert!(!format!("{resolver:?}").contains("must-not-appear"));

    let missing = resolver
        .resolve("host:provider-other")
        .expect_err("unknown credential");
    assert!(!missing.to_string().contains("must-not-appear"));
    assert!(HostCredentialResolver::new([("bad/id".into(), "secret".into())]).is_err());
    assert!(
        HostCredentialResolver::new([
            ("duplicate".into(), "first".into()),
            ("duplicate".into(), "second".into()),
        ])
        .is_err()
    );
    assert!(HostCredentialResolver::new([("empty".into(), String::new())]).is_err());
    assert!(
        HostCredentialResolver::new(
            (0..=64).map(|index| (format!("provider-{index}"), "secret".into()))
        )
        .is_err()
    );
}

#[test]
fn provider_profiles_accept_only_valid_credential_references() {
    for reference in ["env:OPENAI_API_KEY", "host:provider-main"] {
        ProviderProfile::new(
            "remote",
            ProviderKind::OpenAiResponses,
            Some("https://api.example.com/v1".into()),
            Some(reference.into()),
            1_000,
        )
        .expect("valid credential reference");
    }
    let codex = ProviderProfile::new(
        "codex",
        ProviderKind::OpenAiCodex,
        None,
        Some("codex:default".into()),
        1_000,
    )
    .expect("valid Codex profile");
    assert_eq!(codex.base_url.as_deref(), Some(CODEX_API_BASE_URL));
    assert_eq!(
        codex.chat_completions_output_token_parameter,
        ChatCompletionsOutputTokenParameter::MaxTokens
    );
    assert_eq!(
        codex.generation_endpoint().expect("Codex endpoint"),
        "https://chatgpt.com/backend-api/codex/responses"
    );
    assert_eq!(
        codex
            .models_endpoint()
            .expect("Codex models endpoint")
            .expect("Codex has models endpoint"),
        format!(
            "https://chatgpt.com/backend-api/codex/models?client_version={CODEX_PROTOCOL_VERSION}"
        )
    );
    assert!(
        ProviderProfile::new(
            "codex",
            ProviderKind::OpenAiCodex,
            Some("https://example.com".into()),
            Some("codex:default".into()),
            1_000,
        )
        .is_err()
    );
    assert!(
        ProviderProfile::new(
            "codex",
            ProviderKind::OpenAiCodex,
            None,
            Some("env:OPENAI_API_KEY".into()),
            1_000,
        )
        .is_err()
    );
    for reference in [
        "host:",
        "host:provider/main",
        "host:provider:main",
        "value",
        CODEX_CREDENTIAL_REFERENCE,
    ] {
        for kind in [
            ProviderKind::OpenAiResponses,
            ProviderKind::OpenAiCompatible,
        ] {
            assert!(
                ProviderProfile::new(
                    "remote",
                    kind,
                    Some("https://api.example.com/v1".into()),
                    Some(reference.into()),
                    1_000,
                )
                .is_err(),
                "invalid reference was accepted: {reference} ({})",
                kind.as_str()
            );
        }
    }

    let compatible = ProviderProfile::new(
        "compatible",
        ProviderKind::OpenAiCompatible,
        Some("https://api.example.com/v1".into()),
        None,
        1_000,
    )
    .expect("compatible profile");
    assert_eq!(
        compatible.chat_completions_output_token_parameter,
        ChatCompletionsOutputTokenParameter::MaxTokens
    );
    assert_eq!(
        compatible
            .with_chat_completions_output_token_parameter(
                ChatCompletionsOutputTokenParameter::MaxCompletionTokens,
            )
            .expect("modern Chat Completions profile")
            .chat_completions_output_token_parameter,
        ChatCompletionsOutputTokenParameter::MaxCompletionTokens
    );
    assert!(
        codex
            .with_chat_completions_output_token_parameter(
                ChatCompletionsOutputTokenParameter::Omit,
            )
            .is_err(),
        "Responses profile accepted a Chat Completions-only setting"
    );
}

fn test_jwt(claims: Value) -> String {
    format!(
        "header.{}.signature",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).expect("claims serialize"))
    )
}

fn write_test_codex_auth(path: &Path, expires_at: i64) {
    let auth = json!({
        "auth_mode": "chatgpt",
        "tokens": {
            "id_token": test_jwt(json!({"https://api.openai.com/auth": {
                "chatgpt_account_id": "account-secret"
            }})),
            "access_token": test_jwt(json!({"exp": expires_at})),
            "refresh_token": "refresh-secret"
        }
    });
    #[cfg(windows)]
    {
        let bytes = serde_json::to_vec(&auth).expect("auth serializes");
        let parent = path.parent().expect("auth parent");
        colossus_windows_native::create_private_directory(parent)
            .expect("private Codex auth fixture directory");
        colossus_windows_native::create_private_file(path, &bytes)
            .expect("private Codex auth fixture file");
    }

    #[cfg(not(windows))]
    {
        fs::create_dir_all(path.parent().expect("auth parent")).expect("auth parent");
        fs::write(path, serde_json::to_vec(&auth).expect("auth serializes")).expect("auth writes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .expect("permissions update");
        }
    }
}

fn codex_auth_tempdir() -> tempfile::TempDir {
    #[cfg(windows)]
    {
        let directory = tempfile::Builder::new()
            .prefix("colossus-provider-codex-auth-")
            .tempdir_in(current_user_profile())
            .expect("temporary Codex auth parent");
        make_windows_private_test_home(directory.path());
        directory
    }

    #[cfg(not(windows))]
    {
        tempfile::tempdir().expect("tempdir")
    }
}

#[cfg(windows)]
fn current_user_profile() -> PathBuf {
    if let Some(parent) = std::env::var_os("COLOSSUS_NATIVE_TEST_ROOT") {
        let parent = std::path::PathBuf::from(parent);
        assert!(parent.is_absolute(), "native test root must be absolute");
        assert!(parent.is_dir(), "native test root must already exist");
        return parent;
    }
    let account = current_windows_user().0;
    let user_name = account
        .rsplit('\\')
        .next()
        .filter(|value| !value.is_empty())
        .expect("current Windows account name");
    let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let users_root = PathBuf::from(format!("{system_drive}\\Users"));
    for entry in std::fs::read_dir(&users_root).expect("Windows users directory") {
        let entry = entry.expect("Windows user profile entry");
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(user_name)
        {
            return entry.path();
        }
    }
    panic!("Windows user profile not found for {account}");
}

#[cfg(windows)]
fn make_windows_private_test_home(path: &Path) {
    let current_user_sid = current_windows_user().1;
    let output = std::process::Command::new("icacls.exe")
        .arg(path_for_icacls(path))
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("*{current_user_sid}:(OI)(CI)F"))
        .arg("*S-1-5-18:(OI)(CI)F")
        .arg("*S-1-5-32-544:(OI)(CI)F")
        .output()
        .expect("make isolated Windows Codex auth fixture private");
    assert!(
        output.status.success(),
        "failed to make isolated Windows Codex auth fixture private\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let binding =
        colossus_windows_native::BoundPath::open_directory(Path::new(&path_for_icacls(path)))
            .expect("bind private Codex auth fixture");
    binding
        .validate_namespace_authority()
        .and_then(|()| binding.validate_private_owner_dacl())
        .and_then(|()| binding.revalidate())
        .expect("private Codex auth fixture");
}

#[cfg(windows)]
fn current_windows_user() -> (String, String) {
    let output = std::process::Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .expect("query current Windows user SID");
    assert!(
        output.status.success(),
        "failed to query current Windows user SID\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("Windows user SID output is UTF-8");
    let mut columns = stdout.split(',');
    let account = columns
        .next()
        .map(|value| value.trim().trim_matches('"').to_owned())
        .filter(|value| !value.is_empty())
        .expect("Windows account in whoami output");
    let sid_tail = columns
        .next()
        .and_then(|value| value.trim().trim_matches('"').strip_prefix("S-"))
        .expect("Windows user SID in whoami output");
    assert!(
        sid_tail
            .chars()
            .all(|character| character.is_ascii_digit() || character == '-'),
        "unexpected Windows user SID: S-{sid_tail}"
    );
    (account, format!("S-{sid_tail}"))
}

#[cfg(windows)]
fn path_for_icacls(path: &Path) -> String {
    let path = path.to_string_lossy();
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.into_owned()
    }
}

#[test]
fn model_profiles_derive_effective_input_budget_and_reject_exhausted_windows() {
    let profile = ModelProfile::new(
        "primary",
        "provider",
        "model",
        10_001,
        2_000,
        ModelCapabilities {
            tool_calls: false,
            streaming: false,
            image_inputs: false,
        },
        Some(ReasoningEffort::XHigh),
    )
    .expect("model profile");
    assert_eq!(profile.limits.safety_margin_tokens, 1_001);
    assert_eq!(profile.limits.input_budget_tokens, 7_000);
    assert!(!profile.capabilities.tool_calls);
    assert!(!profile.capabilities.streaming);
    assert_eq!(profile.reasoning_effort, Some(ReasoningEffort::XHigh));

    assert!(
        ModelProfile::new(
            "exhausted",
            "provider",
            "model",
            4_096,
            3_584,
            ModelCapabilities {
                tool_calls: true,
                streaming: true,
                image_inputs: false,
            },
            None,
        )
        .is_err()
    );
}

#[test]
fn service_unavailable_is_recoverable_without_reclassifying_bad_requests() {
    assert!(matches!(
        crate::executor::provider_execution_error(ProviderError::Status {
            status: 503,
            retry_after_ms: Some(7_000),
        }),
        ExecutionError::Recoverable {
            ref code,
            ref message,
            http_status: Some(503),
            retry_after_ms: Some(7_000),
        }
            if code == "provider.temporarily_unavailable"
                && message.contains("retry after the endpoint reports ready")
    ));
    assert!(matches!(
        crate::executor::provider_execution_error(ProviderError::Status {
            status: 400,
            retry_after_ms: None,
        }),
        ExecutionError::HttpStatus {
            status: 400,
            ref message,
        }
            if message == "provider endpoint returned HTTP 400"
    ));
}

fn model_request() -> ModelRequest {
    ModelRequest {
        instructions: "Be exact.".into(),
        messages: vec![ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::User,
            content: "hello".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }],
        tools: Vec::new(),
        max_output_tokens: None,
    }
}

#[test]
fn provider_accepts_the_final_round_after_a_tool_call_per_turn() {
    let mut request = model_request_with_tools(&["echo"]);
    for turn in 1..colossus_contracts::MAX_MODEL_TURNS_PER_RUN {
        let call_id = format!("call-{turn}");
        request.messages.extend([
            ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::Assistant,
                content: String::new().into(),
                tool_call_id: None,
                tool_calls: vec![ModelToolCall {
                    call_id: call_id.clone(),
                    name: "echo".into(),
                    arguments: json!({}),
                }],
            },
            ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::Tool,
                content: "result".into(),
                tool_call_id: Some(call_id),
                tool_calls: Vec::new(),
            },
        ]);
    }
    validate_model_request(&request, 4_096).expect("last model round");
    let names = ProviderToolNames::from_request(&request).expect("provider tool names");
    let chat = chat_payload(
        &request,
        "unit-model",
        4_096,
        ChatCompletionsOutputTokenParameter::MaxTokens,
        None,
        true,
        &names,
    )
    .expect("chat payload");
    let messages = chat["messages"].as_array().expect("chat messages");
    assert_eq!(messages.len(), request.messages.len() + 1);
    assert_eq!(messages.last().unwrap()["tool_call_id"], "call-499");
}

#[test]
fn provider_request_message_count_remains_bounded() {
    let mut request = model_request();
    let user = request.messages[0].clone();
    request
        .messages
        .resize(MAX_PROVIDER_REQUEST_MESSAGES, user.clone());
    validate_model_request(&request, 4_096).expect("at the message limit");
    request.messages.push(user);
    assert!(matches!(
        validate_model_request(&request, 4_096),
        Err(ProviderError::Configuration(message)) if message.contains("messages")
    ));
}

#[test]
fn request_output_ceiling_must_match_the_resolved_model_limit() {
    let mut request = model_request();
    assert!(validate_model_request(&request, 4_096).is_ok());

    request.max_output_tokens = Some(4_096);
    assert!(validate_model_request(&request, 4_096).is_ok());
    assert!(validate_model_request(&request, 2_048).is_err());

    request.max_output_tokens = Some(0);
    assert!(validate_model_request(&request, 4_096).is_err());
    request.max_output_tokens = None;
    assert!(validate_model_request(&request, 0).is_err());
}

#[test]
fn provider_tool_schemas_require_an_explicit_object_root() {
    let mut request = model_request_with_tools(&["workspace.inspect"]);
    assert!(validate_model_request(&request, 4_096).is_ok());

    for schema in [
        json!(null),
        json!([]),
        json!({}),
        json!({"type": "array", "items": {"type": "string"}}),
        json!({"type": ["object"]}),
    ] {
        request.tools[0].input_schema = schema;
        assert!(matches!(
            validate_model_request(&request, 4_096),
            Err(ProviderError::Configuration(message))
                if message.contains("schema root must declare type object")
        ));
    }
}

fn provider_request(profile: &ProviderProfile) -> EffectRequest {
    let mut request = effect_request(
        system_actor("provider-test"),
        profile.kind.generation_action(),
        profile.generation_endpoint().expect("generation endpoint"),
        serde_json::to_value(ProviderEffectInput {
            stream_response: None,
            server_compaction_threshold: None,
            continuation: None,
            provider_profile: profile.name.clone(),
            model_profile: Some("unit-profile".into()),
            model: Some("unit-model".into()),
            max_output_tokens: Some(4_096),
            reasoning_effort: None,
            request: Some(model_request()),
            include_response_diagnostics: false,
        })
        .expect("effect input"),
    );
    request.capabilities = vec!["provider.call".into()];
    request.credential_references = profile
        .credential_reference
        .as_ref()
        .map(|reference| CredentialReference {
            reference: reference.clone(),
            value_hash: None,
        })
        .into_iter()
        .collect();
    request
}

async fn one_response_server(body: Value) -> (String, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    one_response_server_on(listener, body).await
}

async fn one_response_server_on(
    listener: TcpListener,
    body: Value,
) -> (String, tokio::task::JoinHandle<String>) {
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut scratch = [0_u8; 4096];
        loop {
            let read = stream.read(&mut scratch).await.expect("read request");
            assert_ne!(read, 0, "client closed before completing request");
            request.extend_from_slice(&scratch[..read]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().expect("content length"))
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        let request_text = String::from_utf8_lossy(&request).into_owned();
        let response_body = serde_json::to_vec(&body).expect("response JSON");
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            response_body.len()
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write headers");
        stream.write_all(&response_body).await.expect("write body");
        request_text
    });
    (format!("http://{address}/v1"), task)
}

#[test]
fn provider_endpoints_accept_ipv6_loopback_without_remote_http_authority() {
    for endpoint in [
        "http://localhost:8080/v1",
        "http://127.1.2.3:8080/v1",
        "http://[::1]:8080/v1",
        "https://models.example/v1",
    ] {
        assert!(
            normalize_base_url(endpoint, ResourceAuthority::Declared).is_ok(),
            "{endpoint}"
        );
    }
    for endpoint in [
        "http://models.example/v1",
        "http://10.0.0.1/v1",
        "http://[fd00::1]/v1",
        "http://[::ffff:127.0.0.1]/v1",
    ] {
        assert!(
            normalize_base_url(endpoint, ResourceAuthority::Declared).is_err(),
            "{endpoint}"
        );
    }
}

#[tokio::test]
async fn ipv6_loopback_provider_calls_require_exact_origin_and_release_real_response() {
    let listener = match TcpListener::bind("[::1]:0").await {
        Ok(listener) => listener,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported
            ) =>
        {
            eprintln!("IPv6 loopback unavailable: {error}");
            return;
        }
        Err(error) => panic!("bind IPv6 provider fixture: {error}"),
    };
    let (base_url, server) = one_response_server_on(
        listener,
        json!({"choices":[{"message":{"role":"assistant","content":"ipv6-provider-result"}}]}),
    )
    .await;
    let profile = ProviderProfile::new(
        "ipv6",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        Some("env:UNIT_PROVIDER_KEY".into()),
        5000,
    )
    .unwrap();
    let origin = profile.network_origin().unwrap().unwrap();
    let credentials = Arc::new(CountingCredentialResolver::new());
    let executor = ProviderExecutor::with_credentials(profile.clone(), credentials.clone());
    let gateway = |destination: &str| {
        EffectGateway::new(
            Arc::new(InMemoryEventJournal::default()),
            Arc::new(
                BuiltInPolicy::offline_default()
                    .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
                    .with_network_destination(destination)
                    .with_post_effect(true),
            ),
            Arc::new(DenyApproval),
            SafetyKernel::new(["provider.call".into()]),
            [81; 32],
        )
    };
    assert!(
        gateway("*")
            .execute(provider_request(&profile), &executor)
            .await
            .is_err()
    );
    assert_eq!(
        credentials.calls.load(Ordering::Acquire),
        0,
        "a generic destination does not authorize IPv6 loopback credential disclosure"
    );
    let released = gateway(&origin)
        .execute(provider_request(&profile), &executor)
        .await
        .unwrap();
    let turn: ProviderTurn = serde_json::from_slice(&released.bytes).unwrap();
    assert!(
        matches!(turn.events.last(),Some(ProviderEvent::FinalOutput{text}) if text=="ipv6-provider-result")
    );
    let request = server.await.unwrap();
    assert!(request.contains("POST /v1/chat/completions HTTP/1.1"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer unit-secret")
    );
    assert_eq!(credentials.calls.load(Ordering::Acquire), 1);
}

async fn one_status_server(
    status: u16,
    reason: &'static str,
    retry_after: Option<&'static str>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut scratch = [0_u8; 4096];
        loop {
            let read = stream.read(&mut scratch).await.expect("read request");
            assert_ne!(read, 0, "client closed before completing request");
            request.extend_from_slice(&scratch[..read]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().expect("content length"))
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        let retry_after_header = retry_after
            .map(|value| format!("retry-after: {value}\r\n"))
            .unwrap_or_default();
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\n{retry_after_header}content-length: 0\r\nconnection: close\r\n\r\n"
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write response");
    });
    (format!("http://{address}/v1"), task)
}

async fn one_status_body_server(
    status: u16,
    reason: &'static str,
    body: &'static str,
) -> (String, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut scratch = [0_u8; 4096];
        loop {
            let read = stream.read(&mut scratch).await.expect("read request");
            assert_ne!(read, 0, "client closed before completing request");
            request.extend_from_slice(&scratch[..read]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().expect("content length"))
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        String::from_utf8_lossy(&request).into_owned()
    });
    (format!("http://{address}/v1"), task)
}

async fn one_tls_response_server(
    body: Value,
) -> (
    String,
    AdditionalRootCertificates,
    tokio::task::JoinHandle<String>,
) {
    let mut ca_params = CertificateParams::new(vec!["Colossus Test CA".into()]).expect("CA params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().expect("CA key"))
        .expect("CA certificate");
    let mut server_params =
        CertificateParams::new(vec!["127.0.0.1".into()]).expect("server params");
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let server_key = KeyPair::generate().expect("server key");
    let server_certificate = server_params
        .signed_by(&server_key, &ca)
        .expect("server certificate");
    let roots =
        AdditionalRootCertificates::from_pem_bundle(ca.pem().as_bytes()).expect("test CA bundle");
    let server_config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("TLS protocol versions")
            .with_no_client_auth()
            .with_single_cert(
                vec![server_certificate.der().clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server_key.serialize_der())),
            )
            .expect("TLS server config");
    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut stream = acceptor.accept(stream).await.expect("TLS handshake");
        let mut request = Vec::new();
        let mut scratch = [0_u8; 4096];
        loop {
            let read = stream.read(&mut scratch).await.expect("read request");
            assert_ne!(read, 0, "client closed before completing request");
            request.extend_from_slice(&scratch[..read]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().expect("content length"))
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        let request_text = String::from_utf8_lossy(&request).into_owned();
        let response_body = serde_json::to_vec(&body).expect("response JSON");
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            response_body.len()
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write headers");
        stream.write_all(&response_body).await.expect("write body");
        request_text
    });
    (format!("https://{address}/v1"), roots, task)
}

async fn one_sse_server(body: String) -> (String, tokio::task::JoinHandle<String>) {
    one_sse_server_with_options(body, Some("text/event-stream"), 17).await
}

async fn one_sse_server_with_content_type(
    body: String,
    content_type: Option<&'static str>,
) -> (String, tokio::task::JoinHandle<String>) {
    one_sse_server_with_options(body, content_type, 17).await
}

async fn one_sse_server_with_chunk_size(
    body: String,
    chunk_size: usize,
) -> (String, tokio::task::JoinHandle<String>) {
    one_sse_server_with_options(body, Some("text/event-stream"), chunk_size).await
}

async fn one_sse_server_with_options(
    body: String,
    content_type: Option<&'static str>,
    chunk_size: usize,
) -> (String, tokio::task::JoinHandle<String>) {
    assert!(chunk_size > 0, "SSE server chunk size must be positive");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut scratch = [0_u8; 4096];
        loop {
            let read = stream.read(&mut scratch).await.expect("read request");
            assert_ne!(read, 0, "client closed before completing request");
            request.extend_from_slice(&scratch[..read]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().expect("content length"))
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        let request_text = String::from_utf8_lossy(&request).into_owned();
        let content_type_header = content_type
            .map(|value| format!("content-type: {value}\r\n"))
            .unwrap_or_default();
        let response = format!(
            "HTTP/1.1 200 OK\r\n{content_type_header}content-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write headers");
        for chunk in body.as_bytes().chunks(chunk_size) {
            stream.write_all(chunk).await.expect("write SSE chunk");
            tokio::task::yield_now().await;
        }
        request_text
    });
    (format!("http://{address}/v1"), task)
}

async fn one_paced_sse_server(
    chunks: Vec<&'static str>,
    delay: Duration,
) -> (String, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut scratch = [0_u8; 4096];
        loop {
            let read = stream.read(&mut scratch).await.expect("read request");
            assert_ne!(read, 0, "client closed before completing request");
            request.extend_from_slice(&scratch[..read]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().expect("content length"))
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        let content_length = chunks.iter().map(|chunk| chunk.len()).sum::<usize>();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {content_length}\r\nconnection: close\r\n\r\n"
        );
        stream
            .write_all(response.as_bytes())
            .await
            .expect("write headers");
        for (index, chunk) in chunks.into_iter().enumerate() {
            if index > 0 {
                tokio::time::sleep(delay).await;
            }
            if stream.write_all(chunk.as_bytes()).await.is_err() {
                break;
            }
        }
        String::from_utf8_lossy(&request).into_owned()
    });
    (format!("http://{address}/v1"), task)
}

fn padded_compatible_sse_body_above_legacy_default() -> String {
    const LEGACY_DEFAULT: usize = 1024 * 1024;
    const CURRENT_DEFAULT: usize = 4 * 1024 * 1024;

    let comment = format!(":{}\n", "x".repeat(4 * 1024));
    let mut body = String::with_capacity(LEGACY_DEFAULT + comment.len() + 512);
    while body.len() <= LEGACY_DEFAULT {
        body.push_str(&comment);
    }
    body.push_str(
        r#"data: {"id":"chat-large","choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}

data: [DONE]

"#,
    );
    assert!(body.len() > LEGACY_DEFAULT);
    assert!(body.len() < CURRENT_DEFAULT);
    body
}

#[derive(Default)]
struct ReleasedItems(Vec<ProviderStreamItem>);

#[async_trait]
impl ReleasedEffectObserver for ReleasedItems {
    async fn observe(&mut self, result: ReleasedEffectResult) -> Result<(), ExecutionError> {
        let item = serde_json::from_slice(&result.bytes)
            .map_err(|error| ExecutionError::Failed(error.to_string()))?;
        self.0.push(item);
        Ok(())
    }
}

#[test]
fn malformed_tool_arguments_fail_closed() {
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some("http://127.0.0.1:9000/v1".into()),
        None,
        1_000,
    )
    .expect("profile");
    let malformed = json!({
        "id": "response-1",
        "choices": [{"message": {
            "role": "assistant",
            "tool_calls": [{
                "id": "call-1",
                "function": {"name": "lookup", "arguments": "[]"}
            }]
        }}]
    });
    let error = normalize_chat(
        &profile,
        "unit-profile",
        "unit-model",
        &serde_json::to_vec(&malformed).expect("JSON"),
        &ProviderToolNames::default(),
    )
    .expect_err("non-object arguments must fail");
    assert!(matches!(error, ProviderError::InvalidToolArguments(_)));
}

#[test]
fn responses_output_normalizes_visible_text_and_strict_tool_calls() {
    let profile = ProviderProfile::new(
        "openai",
        ProviderKind::OpenAiResponses,
        Some("https://api.openai.com/v1".into()),
        Some("env:UNIT_PROVIDER_KEY".into()),
        1_000,
    )
    .expect("profile");
    let response = json!({
        "id": "response-1",
        "output": [
            {"type": "reasoning", "summary": [
                {"type": "summary_text", "text": "safe plan"}
            ], "content": "hidden reasoning"},
            {"type": "message", "content": [
                {"type": "output_text", "text": "working"}
            ]},
            {"type": "function_call", "call_id": "call-1", "name": "workspace_inspect",
             "arguments": "{\"query\":\"rust\"}"}
        ]
    });
    let request = model_request_with_tools(&["workspace.inspect"]);
    let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");
    let turn = normalize_responses(
        &profile,
        "unit-profile",
        "unit-model",
        &serde_json::to_vec(&response).expect("JSON"),
        &tool_names,
    )
    .expect("normalized response");
    assert!(matches!(
        &turn.events[0],
        ProviderEvent::ReasoningSummary { summary } if summary == "safe plan"
    ));
    assert!(matches!(
        &turn.events[1],
        ProviderEvent::ModelDelta { text } if text == "working"
    ));
    assert!(matches!(
        &turn.events[2],
        ProviderEvent::ToolCallRequested { call_id, name, arguments }
            if call_id == "call-1"
                && name == "workspace.inspect"
                && arguments["query"] == "rust"
    ));
    assert!(
        !serde_json::to_string(&turn)
            .expect("turn JSON")
            .contains("hidden reasoning")
    );
    assert!(
        !turn
            .events
            .iter()
            .any(|event| matches!(event, ProviderEvent::FinalOutput { .. })),
        "a turn requesting a tool must not be marked final"
    );
}

#[test]
fn provider_responses_reject_nonportable_unknown_tool_names_before_release() {
    let profile = ProviderProfile::new(
        "openai",
        ProviderKind::OpenAiResponses,
        Some("https://api.openai.com/v1".into()),
        Some("env:UNIT_PROVIDER_KEY".into()),
        1_000,
    )
    .expect("profile");
    let response = json!({
        "id": "response-invalid-tool-name",
        "output": [{
            "type": "function_call",
            "call_id": "call-1",
            "name": "unknown/tool",
            "arguments": "{}"
        }]
    });

    let error = normalize_responses(
        &profile,
        "unit-profile",
        "unit-model",
        &serde_json::to_vec(&response).expect("JSON"),
        &ProviderToolNames::default(),
    )
    .expect_err("nonportable provider tool names must not reach the agent");

    assert!(matches!(error, ProviderError::Malformed(_)));
}

#[test]
fn model_catalog_normalizes_openai_and_codex_manifest_shapes() {
    let openai = normalize_models(
        &serde_json::to_vec(&json!({
            "data": [{"id": "gpt-openai", "object": "model", "owned_by": "openai"}]
        }))
        .expect("OpenAI models serialize"),
    )
    .expect("OpenAI models normalize");
    assert_eq!(openai[0].id, "gpt-openai");
    assert_eq!(openai[0].object.as_deref(), Some("model"));

    let codex = normalize_models(
        &serde_json::to_vec(&json!({
            "models": [{"slug": "gpt-codex", "display_name": "GPT Codex"}]
        }))
        .expect("Codex models serialize"),
    )
    .expect("Codex models normalize");
    assert_eq!(codex[0].id, "gpt-codex");
    assert_eq!(codex[0].object, None);
}

#[test]
fn responses_stream_normalizes_deltas_completion_and_usage() {
    let mut state = ResponsesStreamState::default();
    assert!(
        state
            .ingest(json!({
                "type": "response.created",
                "response": {"id": "resp-stream"}
            }))
            .expect("created")
            .is_empty()
    );
    let events = state
        .ingest(json!({
            "type": "response.output_text.delta",
            "delta": "hello"
        }))
        .expect("delta");
    assert!(matches!(
        &events[0],
        ProviderEvent::ModelDelta { text } if text == "hello"
    ));
    let events = state
        .ingest(json!({
            "type": "response.completed",
            "response": {
                "id": "resp-stream",
                "status": "completed",
                "output": [],
                "usage": {
                    "input_tokens": 5,
                    "output_tokens": 2,
                    "total_tokens": 7,
                    "input_tokens_details": {"cached_tokens": 1},
                    "output_tokens_details": {"reasoning_tokens": 1}
                }
            }
        }))
        .expect("completed");
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderEvent::FinalOutput { text } if text == "hello"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderEvent::Usage { usage }
            if usage.input_tokens == 5
                && usage.output_tokens == 2
                && usage.total_tokens == 7
                && usage.cached_input_tokens == Some(1)
                && usage.reasoning_tokens == Some(1)
    )));
    assert!(state.finish().expect("finished").is_empty());
}

#[test]
fn provider_tool_names_alias_dots_and_reject_ambiguous_or_nonportable_names() {
    let request = model_request_with_tools(&["workspace.inspect"]);
    let names = ProviderToolNames::from_request(&request).expect("portable alias");
    assert_eq!(
        names
            .provider_name("workspace.inspect")
            .expect("provider name"),
        "workspace_inspect"
    );
    assert_eq!(
        names
            .canonical_name("workspace_inspect")
            .expect("canonical name"),
        "workspace.inspect"
    );
    assert_eq!(
        names
            .canonical_name("unoffered_but_portable")
            .expect("portable unknown name"),
        "unoffered_but_portable"
    );
    assert!(matches!(
        names.canonical_name("unoffered/nonportable"),
        Err(ProviderError::Malformed(_))
    ));

    let collision = model_request_with_tools(&["workspace.inspect", "workspace_inspect"]);
    assert!(matches!(
        ProviderToolNames::from_request(&collision),
        Err(ProviderError::Configuration(_))
    ));

    let nonportable = model_request_with_tools(&["workspace/inspect"]);
    assert!(matches!(
        ProviderToolNames::from_request(&nonportable),
        Err(ProviderError::Configuration(_))
    ));

    let mut mode_transition = model_request_with_tools(&["filesystem.write"]);
    mode_transition.messages = vec![
        ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Assistant,
            content: String::new().into(),
            tool_call_id: None,
            tool_calls: vec![ModelToolCall {
                call_id: "restricted-call".into(),
                name: "filesystem_write".into(),
                arguments: json!({}),
            }],
        },
        ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Tool,
            content: "not available in the previous run mode".into(),
            tool_call_id: Some("restricted-call".into()),
            tool_calls: Vec::new(),
        },
    ];
    let names = ProviderToolNames::from_request(&mode_transition)
        .expect("settled history may share an alias with a newly offered tool");
    assert_eq!(
        names
            .provider_name("filesystem_write")
            .expect("historical provider name"),
        "filesystem_write"
    );
    assert_eq!(
        names
            .canonical_name("filesystem_write")
            .expect("newly offered canonical name"),
        "filesystem.write"
    );

    let mut ambiguous_history = model_request_with_tools(&[]);
    ambiguous_history.messages = vec![ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::Assistant,
        content: String::new().into(),
        tool_call_id: None,
        tool_calls: vec![
            ModelToolCall {
                call_id: "dotted-call".into(),
                name: "filesystem.write".into(),
                arguments: json!({}),
            },
            ModelToolCall {
                call_id: "underscored-call".into(),
                name: "filesystem_write".into(),
                arguments: json!({}),
            },
        ],
    }];
    assert!(matches!(
        ProviderToolNames::from_request(&ambiguous_history),
        Err(ProviderError::Configuration(_))
    ));
}

#[test]
fn streamed_chat_tool_aliases_are_restored_to_canonical_names() {
    let request = model_request_with_tools(&["filesystem.write"]);
    let names = ProviderToolNames::from_request(&request).expect("provider tool names");
    let mut state = ProviderStreamState::new(ProviderKind::OpenAiCompatible, names);
    assert!(
        state
            .ingest(json!({
                "id": "chat-tool-alias",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": "call-1",
                            "type": "function",
                            "function": {
                                "name": "filesystem_write",
                                "arguments": "{\"path\":\"README.md\"}"
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            }))
            .expect("stream chunk")
            .is_empty()
    );
    let events = state.finish().expect("stream completion");
    assert!(matches!(
        &events[0],
        ProviderEvent::ToolCallRequested { call_id, name, arguments }
            if call_id == "call-1"
                && name == "filesystem.write"
                && arguments["path"] == "README.md"
    ));
}

#[test]
fn incomplete_sse_and_unterminated_chat_streams_fail_closed() {
    let mut decoder = SseDecoder::default();
    assert!(
        decoder
            .feed(br#"data: {"id":"chat-1"}"#)
            .expect("buffered partial frame")
            .is_empty()
    );
    assert!(matches!(decoder.finish(), Err(ProviderError::Transport(_))));

    let mut state = ChatStreamState::default();
    let events = state
        .ingest(json!({
            "id": "chat-1",
            "choices": [{
                "index": 0,
                "delta": {"content": "partial"},
                "finish_reason": null
            }]
        }))
        .expect("partial chat chunk");
    assert!(matches!(
        &events[0],
        ProviderEvent::ModelDelta { text } if text == "partial"
    ));
    assert!(matches!(state.finish(), Err(ProviderError::Transport(_))));
}

#[test]
fn continuation_payloads_preserve_assistant_call_and_tool_result_ids() {
    let request = ModelRequest {
        instructions: "test".into(),
        messages: vec![
            ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::Assistant,
                content: String::new().into(),
                tool_call_id: None,
                tool_calls: vec![ModelToolCall {
                    call_id: "call-1".into(),
                    name: "workspace.inspect".into(),
                    arguments: json!({"query": "rust"}),
                }],
            },
            ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::Tool,
                content: "result".into(),
                tool_call_id: Some("call-1".into()),
                tool_calls: Vec::new(),
            },
        ],
        tools: Vec::new(),
        max_output_tokens: None,
    };
    let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");
    let responses = responses_payload(
        &request,
        ProviderKind::OpenAiResponses,
        "unit-model",
        4_096,
        None,
        false,
        &tool_names,
    )
    .expect("Responses payload");
    assert_eq!(responses["model"], "unit-model");
    assert_eq!(responses["max_output_tokens"], 4_096);
    assert_eq!(responses["input"][0]["type"], "function_call");
    assert_eq!(responses["input"][0]["call_id"], "call-1");
    assert_eq!(responses["input"][0]["name"], "workspace_inspect");
    assert_eq!(responses["input"][1]["type"], "function_call_output");
    assert_eq!(responses["input"][1]["call_id"], "call-1");

    let chat = chat_payload(
        &request,
        "unit-model",
        4_096,
        ChatCompletionsOutputTokenParameter::MaxTokens,
        None,
        false,
        &tool_names,
    )
    .expect("chat payload");
    assert_eq!(chat["model"], "unit-model");
    assert_eq!(chat["max_tokens"], 4_096);
    assert_eq!(chat["messages"][1]["tool_calls"][0]["id"], "call-1");
    assert_eq!(
        chat["messages"][1]["tool_calls"][0]["function"]["name"],
        "workspace_inspect"
    );
    assert_eq!(chat["messages"][2]["tool_call_id"], "call-1");
}

#[test]
fn chat_output_token_parameter_modes_normalize_streaming_and_non_streaming_requests() {
    let request = model_request_with_tools(&[]);
    let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");

    for streaming in [false, true] {
        for (parameter, expected_field) in [
            (
                ChatCompletionsOutputTokenParameter::MaxTokens,
                Some("max_tokens"),
            ),
            (
                ChatCompletionsOutputTokenParameter::MaxCompletionTokens,
                Some("max_completion_tokens"),
            ),
            (ChatCompletionsOutputTokenParameter::Omit, None),
        ] {
            let payload = chat_payload(
                &request,
                "unit-model",
                4_096,
                parameter,
                None,
                streaming,
                &tool_names,
            )
            .expect("Chat Completions payload");

            assert_eq!(payload["stream"], streaming);
            for field in ["max_tokens", "max_completion_tokens"] {
                if expected_field == Some(field) {
                    assert_eq!(payload[field], 4_096);
                } else {
                    assert!(
                        payload.get(field).is_none(),
                        "unexpected {field} for {parameter:?} with streaming={streaming}"
                    );
                }
            }
            assert_eq!(
                payload.get("stream_options").is_some(),
                streaming,
                "stream options did not match streaming={streaming}"
            );
        }
    }
}

#[test]
fn provider_payloads_reject_dangling_tool_calls_before_dispatch() {
    let request = ModelRequest {
        instructions: "test".into(),
        messages: vec![ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Assistant,
            content: String::new().into(),
            tool_call_id: None,
            tool_calls: vec![ModelToolCall {
                call_id: "dangling".into(),
                name: "workspace.inspect".into(),
                arguments: json!({}),
            }],
        }],
        tools: Vec::new(),
        max_output_tokens: None,
    };
    let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");

    for error in [
        responses_payload(
            &request,
            ProviderKind::OpenAiResponses,
            "unit-model",
            4_096,
            None,
            false,
            &tool_names,
        )
        .expect_err("Responses must reject dangling calls"),
        chat_payload(
            &request,
            "unit-model",
            4_096,
            ChatCompletionsOutputTokenParameter::MaxTokens,
            None,
            false,
            &tool_names,
        )
        .expect_err("Chat Completions must reject dangling calls"),
    ] {
        assert!(matches!(
            error,
            ProviderError::Configuration(message)
                if message.contains("model transcript integrity failed")
                    && message.contains("dangling")
        ));
    }
}

#[test]
fn codex_responses_payload_omits_unsupported_output_token_parameter() {
    let request = model_request_with_tools(&[]);
    let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");
    let payload = responses_payload(
        &request,
        ProviderKind::OpenAiCodex,
        "unit-model",
        4_096,
        None,
        true,
        &tool_names,
    )
    .expect("Codex Responses payload");

    assert!(payload.get("max_output_tokens").is_none());
    assert_eq!(payload["stream"], true);
}

#[test]
fn multipart_images_use_exact_responses_chat_and_codex_wire_shapes() {
    let (request, _image, images) = multipart_model_request();
    let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");

    let responses = responses_payload_with_images(
        &request,
        ProviderKind::OpenAiResponses,
        "unit-model",
        4_096,
        None,
        false,
        ProviderProjection::new(&tool_names, &images),
    )
    .expect("Responses multipart payload");
    assert_eq!(
        responses["input"][0]["content"][0],
        json!({
            "type": "input_text",
            "text": "before",
        })
    );
    assert_eq!(
        responses["input"][0]["content"][1],
        json!({
            "type": "input_image",
            "image_url": "data:image/png;base64,cG5n",
            "detail": "auto",
        })
    );
    assert_eq!(
        responses["input"][0]["content"][2],
        json!({
            "type": "input_text",
            "text": "after",
        })
    );

    let codex = responses_payload_with_images(
        &request,
        ProviderKind::OpenAiCodex,
        "unit-model",
        4_096,
        None,
        true,
        ProviderProjection::new(&tool_names, &images),
    )
    .expect("Codex Responses multipart payload");
    assert_eq!(codex["input"], responses["input"]);
    assert!(codex.get("max_output_tokens").is_none());

    let chat = chat_payload_with_images(
        &request,
        "unit-model",
        4_096,
        ChatCompletionsOutputTokenParameter::MaxTokens,
        None,
        false,
        ProviderProjection::new(&tool_names, &images),
    )
    .expect("Chat Completions multipart payload");
    assert_eq!(
        chat["messages"][1]["content"][0],
        json!({
            "type": "text",
            "text": "before",
        })
    );
    assert_eq!(
        chat["messages"][1]["content"][1],
        json!({
            "type": "image_url",
            "image_url": {
                "url": "data:image/png;base64,cG5n",
                "detail": "auto",
            },
        })
    );
    assert_eq!(
        chat["messages"][1]["content"][2],
        json!({
            "type": "text",
            "text": "after",
        })
    );
}

#[test]
fn released_tool_images_follow_settled_calls_on_both_provider_wires() {
    let (mut request, _image, images) = multipart_model_request();
    let mut observation = request.messages.remove(0);
    observation.role = ModelMessageRole::ToolObservation;
    observation.tool_call_id = Some("capture-1".into());
    request.messages = vec![
        ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Assistant,
            content: String::new().into(),
            tool_call_id: None,
            tool_calls: vec![ModelToolCall {
                call_id: "capture-1".into(),
                name: "browser.screenshot".into(),
                arguments: json!({}),
            }],
        },
        ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Tool,
            content: "Screenshot released".into(),
            tool_call_id: Some("capture-1".into()),
            tool_calls: Vec::new(),
        },
        observation,
    ];
    let names = ProviderToolNames::from_request(&request).unwrap();
    let responses = responses_payload_with_images(
        &request,
        ProviderKind::OpenAiResponses,
        "unit-model",
        4096,
        None,
        false,
        ProviderProjection::new(&names, &images),
    )
    .unwrap();
    assert_eq!(responses["input"][1]["type"], "function_call_output");
    assert_eq!(responses["input"][1]["call_id"], "capture-1");
    assert_eq!(responses["input"][2]["role"], "user");
    assert_eq!(responses["input"][2]["content"][1]["type"], "input_image");
    assert_eq!(
        responses["input"][2]["content"][1]["image_url"],
        "data:image/png;base64,cG5n"
    );
    let chat = chat_payload_with_images(
        &request,
        "unit-model",
        4096,
        ChatCompletionsOutputTokenParameter::MaxTokens,
        None,
        false,
        ProviderProjection::new(&names, &images),
    )
    .unwrap();
    assert_eq!(chat["messages"][2]["role"], "tool");
    assert_eq!(chat["messages"][2]["tool_call_id"], "capture-1");
    assert_eq!(chat["messages"][3]["role"], "user");
    assert_eq!(chat["messages"][3]["content"][1]["type"], "image_url");
    request.messages.remove(1);
    assert!(
        responses_payload_with_images(
            &request,
            ProviderKind::OpenAiResponses,
            "unit-model",
            4096,
            None,
            false,
            ProviderProjection::new(&names, &images)
        )
        .is_err()
    );
}

#[test]
fn provider_diagnostics_redact_nested_image_data_urls() {
    let payload = json!({
        "input": [{
            "content": [{
                "type": "input_image",
                "image_url": "data:image/png;base64,c2VjcmV0LWJ5dGVz",
            }],
        }],
    });
    let redacted = super::executor::redacted_image_payload(&payload);
    let serialized = serde_json::to_string(&redacted).expect("redacted diagnostic JSON");
    assert!(serialized.contains("[REDACTED_IMAGE_DATA_URL]"));
    assert!(!serialized.contains("c2VjcmV0LWJ5dGVz"));
    assert!(!serialized.contains("data:image/"));
}

#[test]
fn image_request_body_uses_the_image_ceiling_without_relaxing_text_bytes() {
    let image_payload = json!({
        "input": [{
            "content": [{
                "type": "input_image",
                "image_url": format!("data:image/png;base64,{}", "A".repeat(2 * 1_048_576)),
            }],
        }],
    });
    let image_body = serde_json::to_vec(&image_payload).expect("image request");
    super::executor::validate_serialized_provider_request(&image_payload, image_body.len())
        .expect("bounded image request");

    let text_payload = json!({"input": "x".repeat(2 * 1_048_576)});
    let text_body = serde_json::to_vec(&text_payload).expect("text request");
    assert!(
        super::executor::validate_serialized_provider_request(&text_payload, text_body.len())
            .is_err()
    );

    assert!(
        super::executor::validate_serialized_provider_request(
            &image_payload,
            MAX_PROVIDER_REQUEST_WITH_IMAGES_BYTES + 1,
        )
        .is_err()
    );
}

#[test]
fn reasoning_effort_uses_each_provider_protocol_shape_and_is_optional() {
    let request = model_request_with_tools(&[]);
    let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");
    let responses = responses_payload(
        &request,
        ProviderKind::OpenAiResponses,
        "unit-model",
        4_096,
        Some(ReasoningEffort::XHigh),
        false,
        &tool_names,
    )
    .expect("Responses payload");
    assert_eq!(responses["reasoning"]["effort"], "xhigh");

    let chat = chat_payload(
        &request,
        "unit-model",
        4_096,
        ChatCompletionsOutputTokenParameter::MaxTokens,
        Some(ReasoningEffort::Ultra),
        false,
        &tool_names,
    )
    .expect("Chat Completions payload");
    assert_eq!(chat["reasoning_effort"], "ultra");

    let provider_default = responses_payload(
        &request,
        ProviderKind::OpenAiCodex,
        "unit-model",
        4_096,
        None,
        false,
        &tool_names,
    )
    .expect("Codex payload using provider default");
    assert!(provider_default.get("reasoning").is_none());
}

#[test]
fn openai_tool_projection_is_compatible_without_mutating_the_canonical_schema() {
    let tool = ModelToolDefinition {
        name: "workspace.inspect".into(),
        description: "Inspect bounded workspace paths.".into(),
        input_schema: json!({
            "type": "object",
            "oneOf": [{"required": ["paths"]}, {"required": ["environment"]}],
            "anyOf": [{"required": ["paths"]}],
            "allOf": [{"properties": {"mode": {"type": "string"}}}],
            "enum": [{}],
            "const": {},
            "properties": {
                "paths": {
                    "type": "array",
                    "maxItems": 128,
                    "items": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 4096
                    }
                },
                "selector": {
                    "oneOf": [{"type": "string"}, {"type": "integer"}]
                },
                "mode": {"type": "string", "const": "safe"},
                "environment": {
                    "type": "object",
                    "additionalProperties": {
                        "type": "string",
                        "maxLength": 65536
                    }
                }
            },
            "required": ["paths"],
            "additionalProperties": false
        }),
    };
    let canonical_schema = tool.input_schema.clone();
    let request = ModelRequest {
        instructions: "test".into(),
        messages: vec![ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::User,
            content: "inspect".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }],
        tools: vec![tool.clone()],
        max_output_tokens: Some(4_096),
    };

    let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");
    let chat = chat_payload(
        &request,
        "unit-model",
        4_096,
        ChatCompletionsOutputTokenParameter::MaxTokens,
        None,
        false,
        &tool_names,
    )
    .expect("chat payload");
    assert_eq!(chat["tools"][0]["function"]["name"], "workspace_inspect");
    let projected = &chat["tools"][0]["function"]["parameters"];
    for keyword in ["oneOf", "anyOf", "allOf", "enum", "const"] {
        assert!(projected.get(keyword).is_none(), "root {keyword} remained");
    }
    assert!(
        !serde_json::to_string(projected)
            .expect("projected schema")
            .contains("\"maxLength\"")
    );
    assert_eq!(projected["properties"]["paths"]["items"]["minLength"], 1);
    assert_eq!(projected["properties"]["paths"]["maxItems"], 128);
    assert_eq!(
        projected["properties"]["environment"]["additionalProperties"]["type"],
        "string"
    );
    assert_eq!(
        projected["properties"]["selector"]["oneOf"][0]["type"],
        "string"
    );
    assert_eq!(projected["properties"]["mode"]["const"], "safe");
    assert!(chat["tools"][0]["function"].get("strict").is_none());

    let responses = responses_payload(
        &request,
        ProviderKind::OpenAiResponses,
        "unit-model",
        4_096,
        None,
        false,
        &tool_names,
    )
    .expect("Responses payload");
    assert_eq!(responses["tools"][0]["name"], "workspace_inspect");
    assert_eq!(responses["tools"][0]["strict"], false);
    let response_schema = &responses["tools"][0]["parameters"];
    for keyword in ["oneOf", "anyOf", "allOf", "enum", "const"] {
        assert!(
            response_schema.get(keyword).is_none(),
            "root {keyword} remained"
        );
    }
    assert_eq!(
        response_schema["properties"]["paths"]["items"]["maxLength"],
        4096
    );
    assert_eq!(
        response_schema["properties"]["selector"]["oneOf"][1]["type"],
        "integer"
    );
    assert_eq!(response_schema["properties"]["mode"]["const"], "safe");
    assert_eq!(tool.input_schema, canonical_schema);
}

#[test]
fn representative_builtin_schemas_project_to_openai_compatible_roots() {
    let specs = colossus_tools::builtin_specs();
    for (name, canonical_root_keyword, description_fragment) in [
        ("shell.run", "oneOf", "exactly one of command or argv"),
        ("user.ask", "allOf", "allow_free_form is false"),
    ] {
        let spec = specs
            .iter()
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("missing {name} spec"));
        assert_eq!(spec.input_schema["type"], "object");
        assert!(spec.input_schema.get(canonical_root_keyword).is_some());
        assert!(spec.description.contains(description_fragment));
        let canonical_schema = spec.input_schema.clone();
        let request = ModelRequest {
            instructions: "test".into(),
            messages: vec![ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::User,
                content: "use the tool".into(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            }],
            tools: vec![ModelToolDefinition {
                name: spec.name.clone(),
                description: spec.description.clone(),
                input_schema: spec.input_schema.clone(),
            }],
            max_output_tokens: Some(4_096),
        };
        validate_model_request(&request, 4_096).expect("valid canonical tool root");
        let tool_names = ProviderToolNames::from_request(&request).expect("provider tool names");
        let responses = responses_payload(
            &request,
            ProviderKind::OpenAiResponses,
            "unit-model",
            4_096,
            None,
            false,
            &tool_names,
        )
        .expect("Responses payload");
        let chat = chat_payload(
            &request,
            "unit-model",
            4_096,
            ChatCompletionsOutputTokenParameter::MaxTokens,
            None,
            false,
            &tool_names,
        )
        .expect("Chat Completions payload");

        for projected in [
            &responses["tools"][0]["parameters"],
            &chat["tools"][0]["function"]["parameters"],
        ] {
            assert_eq!(projected["type"], "object");
            for keyword in ["oneOf", "anyOf", "allOf", "enum", "const"] {
                assert!(
                    projected.get(keyword).is_none(),
                    "{name} retained root {keyword}"
                );
            }
        }
        assert_eq!(responses["tools"][0]["strict"], false);
        assert!(chat["tools"][0]["function"].get("strict").is_none());
        assert_eq!(request.tools[0].input_schema, canonical_schema);
    }
}

#[test]
fn hidden_reasoning_is_not_released_but_safe_summary_is() {
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some("http://127.0.0.1:9000/v1".into()),
        None,
        1_000,
    )
    .expect("profile");
    let response = json!({
        "id": "response-1",
        "choices": [{"message": {
            "role": "assistant",
            "content": "visible",
            "reasoning": "private chain of thought",
            "reasoning_details": [
                {"type": "reasoning.encrypted", "text": "ciphertext"},
                {"type": "reasoning.summary", "summary": "safe summary"}
            ]
        }}]
    });
    let turn = normalize_chat(
        &profile,
        "unit-profile",
        "unit-model",
        &serde_json::to_vec(&response).expect("JSON"),
        &ProviderToolNames::default(),
    )
    .expect("normalized turn");
    assert!(turn.events.iter().any(|event| matches!(
        event,
        ProviderEvent::ReasoningSummary { summary } if summary == "safe summary"
    )));
    let released = serde_json::to_string(&turn).expect("turn JSON");
    assert!(!released.contains("private chain of thought"));
    assert!(!released.contains("ciphertext"));
}

#[tokio::test]
async fn denial_happens_before_credential_resolution() {
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some("http://127.0.0.1:9/v1".into()),
        Some("host:provider-main".into()),
        1_000,
    )
    .expect("profile");
    let credentials = Arc::new(CountingHostCredentialResolver::new("unit-secret"));
    let executor = ProviderExecutor::with_credentials(
        profile.clone(),
        Arc::clone(&credentials) as Arc<dyn CredentialResolver>,
    );
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let gateway = EffectGateway::new(
        journal,
        Arc::new(BuiltInPolicy::offline_default()),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [7_u8; 32],
    );
    let error = gateway
        .execute(provider_request(&profile), &executor)
        .await
        .expect_err("policy must deny provider call");
    assert!(matches!(error, GatewayError::Denied(_)));
    assert_eq!(credentials.calls.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn remote_plaintext_provider_requires_ambient_authority_in_the_permit() {
    let profile = ProviderProfile::new_with_resource_authority(
        "remote-http",
        ProviderKind::OpenAiCompatible,
        Some("http://192.0.2.1:9/v1".into()),
        Some("env:UNIT_PROVIDER_KEY".into()),
        25,
        ResourceAuthority::Ambient,
    )
    .expect("potential ambient profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let credentials = Arc::new(CountingCredentialResolver::new());
    let executor = ProviderExecutor::with_credentials(
        profile.clone(),
        Arc::clone(&credentials) as Arc<dyn CredentialResolver>,
    );

    let declared = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(
            BuiltInPolicy::offline_default()
                .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
                .with_network_destination(&origin)
                .with_post_effect(true),
        ),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [61_u8; 32],
    );
    let error = declared
        .execute(provider_request(&profile), &executor)
        .await
        .expect_err("declared exact origin must not authorize remote plaintext HTTP");
    assert!(
        error
            .to_string()
            .contains("requires ambient resource authority")
    );
    assert_eq!(credentials.calls.load(Ordering::Acquire), 0);

    let ambient = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(
            BuiltInPolicy::offline_default()
                .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
                .with_sandbox("danger_full_access", "test", false)
                .with_resource_authority(ResourceAuthority::Ambient)
                .with_limits(25, 1024 * 1024, 1, 64 * 1024 * 1024, 1)
                .with_post_effect(true),
        ),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]).with_sandbox_boundary_gate(Arc::new(
            SandboxBoundaryGate::new(Some(SandboxBoundaryMode::DangerFullAccess), true),
        )),
        [62_u8; 32],
    );
    let result = ambient.execute(provider_request(&profile), &executor).await;
    assert!(result.as_ref().err().is_none_or(|error| {
        !error
            .to_string()
            .contains("requires ambient resource authority")
    }));
    assert_eq!(credentials.calls.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn allowed_provider_call_is_permit_bound_and_post_released() {
    let (base_url, server) = one_response_server(json!({
        "id": "response-1",
        "choices": [{"message": {"role": "assistant", "content": "hello back"}}]
    }))
    .await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        Some("env:UNIT_PROVIDER_KEY".into()),
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network provider origin");
    let credentials = Arc::new(CountingCredentialResolver::new());
    let executor = ProviderExecutor::with_credentials(
        profile.clone(),
        Arc::clone(&credentials) as Arc<dyn CredentialResolver>,
    );
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [8_u8; 32],
    );
    let released = gateway
        .execute(provider_request(&profile), &executor)
        .await
        .expect("allowed provider call");
    let turn: ProviderTurn = serde_json::from_slice(&released.bytes).expect("provider turn");
    assert!(matches!(
        turn.events.last(),
        Some(ProviderEvent::FinalOutput { text }) if text == "hello back"
    ));
    assert_eq!(credentials.calls.load(Ordering::Acquire), 1);
    let raw_request = server.await.expect("server task");
    assert!(raw_request.contains("POST /v1/chat/completions HTTP/1.1"));
    assert!(
        raw_request
            .to_ascii_lowercase()
            .contains("authorization: bearer unit-secret")
    );
    let event_types = journal
        .read_global(1, 50)
        .expect("journal events")
        .into_iter()
        .map(|event| event.event_type)
        .collect::<Vec<_>>();
    assert!(event_types.contains(&"effect.release_requested.v1".into()));
    assert!(event_types.contains(&"effect.completed.v1".into()));
}

#[tokio::test]
async fn codex_provider_uses_chatgpt_account_headers_and_responses_shape() {
    let body = [
        r#"data: {"type":"response.created","response":{"id":"response-codex"}}

"#,
        r#"data: {"type":"response.output_text.delta","delta":"subscription response"}

"#,
        r#"data: {"type":"response.completed","response":{"id":"response-codex","status":"completed","output":[]}}

"#,
    ]
    .concat();
    let (base_url, server) = one_sse_server_with_content_type(body, None).await;
    let mut profile = ProviderProfile::new(
        "codex",
        ProviderKind::OpenAiCodex,
        None,
        Some(CODEX_CREDENTIAL_REFERENCE.into()),
        5_000,
    )
    .expect("Codex profile");
    profile.base_url = Some(base_url);
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network provider origin");
    let directory = codex_auth_tempdir();
    let auth_path = directory.path().join("private").join("auth.json");
    let expires_at = 4_102_444_800;
    write_test_codex_auth(&auth_path, expires_at);
    let expected_access_token = test_jwt(json!({"exp": expires_at}));
    let executor = ProviderExecutor::new(profile.clone())
        .with_codex_auth_store(CodexAuthStore::at_path(auth_path));
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [18_u8; 32],
    );
    let mut released = ReleasedItems::default();
    let mut effect = provider_request(&profile);
    effect.content["reasoning_effort"] = json!("xhigh");
    gateway
        .execute_stream(effect, &executor, &mut released)
        .await
        .expect("Codex request succeeds");
    assert!(released.0.iter().any(|item| matches!(
        item,
        ProviderStreamItem::Event {
            event: ProviderEvent::FinalOutput { text }
        } if text == "subscription response"
    )));
    let request = server.await.expect("server task");
    let request_lower = request.to_ascii_lowercase();
    assert!(request.contains("POST /v1/responses HTTP/1.1"));
    assert!(request_lower.contains(&format!(
        "authorization: bearer {}",
        expected_access_token.to_ascii_lowercase()
    )));
    assert!(request_lower.contains("chatgpt-account-id: account-secret"));
    assert!(request_lower.contains("originator: codex colossus"));
    assert!(request_lower.contains(&format!("version: {CODEX_PROTOCOL_VERSION}")));
    assert!(request_lower.contains("accept: text/event-stream"));
    assert!(request_lower.contains(concat!("user-agent: colossus/", env!("CARGO_PKG_VERSION"))));
    assert!(
        !request.contains("\"max_output_tokens\""),
        "Codex subscription requests must match the official Codex wire shape"
    );
    assert!(request.contains("\"reasoning\":{\"effort\":\"xhigh\"}"));
}

#[tokio::test]
async fn codex_non_stream_effect_uses_sse_transport_and_collects_one_turn() {
    let body = [
        r#"data: {"type":"response.created","response":{"id":"response-collected"}}

"#,
        r#"data: {"type":"response.output_text.delta","delta":"ok"}

"#,
        r#"data: {"type":"response.completed","response":{"id":"response-collected","status":"completed","output":[]}}

"#,
    ]
    .concat();
    let (base_url, server) = one_sse_server_with_content_type(body, None).await;
    let mut profile = ProviderProfile::new(
        "codex",
        ProviderKind::OpenAiCodex,
        None,
        Some(CODEX_CREDENTIAL_REFERENCE.into()),
        5_000,
    )
    .expect("Codex profile");
    profile.base_url = Some(base_url);
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network provider origin");
    let directory = codex_auth_tempdir();
    let auth_path = directory.path().join("private").join("auth.json");
    write_test_codex_auth(&auth_path, 4_102_444_800);
    let executor = ProviderExecutor::new(profile.clone())
        .with_codex_auth_store(CodexAuthStore::at_path(auth_path));
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [27_u8; 32],
    );

    let released = gateway
        .execute(provider_request(&profile), &executor)
        .await
        .expect("non-stream logical Codex call");
    let turn: ProviderTurn = serde_json::from_slice(&released.bytes).expect("provider turn");
    assert_eq!(turn.response_id.as_deref(), Some("response-collected"));
    assert!(matches!(
        turn.events.last(),
        Some(ProviderEvent::FinalOutput { text }) if text == "ok"
    ));
    let request = server.await.expect("server task");
    assert!(request.contains("\"stream\":true"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("accept: text/event-stream")
    );
}

#[tokio::test]
async fn codex_refresh_requires_the_openai_auth_origin_in_the_permit() {
    let mut profile = ProviderProfile::new(
        "codex",
        ProviderKind::OpenAiCodex,
        None,
        Some(CODEX_CREDENTIAL_REFERENCE.into()),
        5_000,
    )
    .expect("Codex profile");
    profile.base_url = Some("http://127.0.0.1:9/v1".into());
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network provider origin");
    let directory = codex_auth_tempdir();
    let auth_path = directory.path().join("private").join("auth.json");
    write_test_codex_auth(&auth_path, 1);
    let executor = ProviderExecutor::new(profile.clone())
        .with_codex_auth_store(CodexAuthStore::at_path(auth_path));
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [19_u8; 32],
    );
    let error = gateway
        .execute(provider_request(&profile), &executor)
        .await
        .expect_err("refresh must not use an unauthorized origin");
    assert!(
        format!("{error:?}").contains("provider origin is absent from permit obligations"),
        "unexpected error: {error:?}"
    );
}

#[test]
fn codex_request_secrets_redact_access_token_and_account_identifier() {
    let mut secrets = RequestSecrets::default();
    secrets.retain("access-secret");
    secrets.retain("account-secret");
    let mut bytes = b"access-secret account-secret safe".to_vec();
    secrets.redact_bytes(&mut bytes);
    assert_eq!(
        String::from_utf8(bytes).expect("UTF-8"),
        "[REDACTED] [REDACTED] safe"
    );
}

#[tokio::test]
async fn provider_retry_after_header_is_preserved_as_safe_recoverable_metadata() {
    let (base_url, server) = one_status_server(503, "Service Unavailable", Some("7")).await;
    let profile = ProviderProfile::new(
        "temporarily-unavailable",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network provider origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [14_u8; 32],
    );
    let error = gateway
        .execute(provider_request(&profile), &executor)
        .await
        .expect_err("503 must remain a recoverable provider failure");
    assert!(matches!(
        error,
        GatewayError::RecoverableExecution {
            ref code,
            http_status: Some(503),
            retry_after_ms: Some(7_000),
            ..
        } if code == "provider.temporarily_unavailable"
    ));
    server.await.expect("server task");
}

#[tokio::test]
async fn provider_https_accepts_the_runtime_ca_bundle() {
    let (base_url, tls_roots, server) = one_tls_response_server(json!({
        "id": "response-private-ca",
        "choices": [{"message": {"role": "assistant", "content": "trusted"}}]
    }))
    .await;
    let profile = ProviderProfile::new(
        "private-ca",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network provider origin");
    let executor = ProviderExecutor::new(profile.clone()).with_tls_roots(tls_roots);
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [13_u8; 32],
    );
    let released = gateway
        .execute(provider_request(&profile), &executor)
        .await
        .expect("provider call through private CA");
    let turn: ProviderTurn = serde_json::from_slice(&released.bytes).expect("provider turn");
    assert!(matches!(
        turn.events.last(),
        Some(ProviderEvent::FinalOutput { text }) if text == "trusted"
    ));
    let request = server.await.expect("server task");
    assert!(request.contains("POST /v1/chat/completions HTTP/1.1"));
}

#[tokio::test]
async fn actual_provider_content_denied_post_effect_never_reaches_the_caller() {
    let secret = "provider-private-content";
    let (base_url, server) = one_response_server(json!({
        "id": "response-private",
        "choices": [{"message": {"role": "assistant", "content": secret}}]
    }))
    .await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network provider origin");
    let executor = ProviderExecutor::new(profile.clone());
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(ProviderPostDenyPolicy(policy)),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [12_u8; 32],
    );
    let error = gateway
        .execute(provider_request(&profile), &executor)
        .await
        .expect_err("post-effect provider denial");
    assert!(matches!(error, GatewayError::Denied(_)));
    assert!(!error.to_string().contains(secret));
    let request = server.await.expect("server task");
    assert!(request.contains("POST /v1/chat/completions HTTP/1.1"));

    let events = journal.read_global(1, 50).expect("journal events");
    let event_types = events
        .iter()
        .map(|event| event.event_type.as_str())
        .collect::<Vec<_>>();
    assert!(event_types.contains(&"effect.started.v1"));
    assert!(event_types.contains(&"effect.release_requested.v1"));
    assert!(event_types.contains(&"effect.release_denied.v1"));
    assert!(!event_types.contains(&"effect.completed.v1"));
    assert!(
        !serde_json::to_string(&events)
            .expect("event evidence")
            .contains(secret)
    );
}

#[tokio::test]
async fn compatible_sse_stream_releases_ordered_deltas_usage_and_completion() {
    let body = [
            r#"data: {"id":"chat-1","choices":[{"index":0,"delta":{"content":"con"},"finish_reason":null}]}

"#,
            r#"data: {"id":"chat-1","choices":[{"index":0,"delta":{"content":"nected"},"finish_reason":"stop"}]}

"#,
            r#"data: {"id":"chat-1","choices":[],"usage":{"prompt_tokens":7,"completion_tokens":2,"total_tokens":9,"prompt_tokens_details":{"cached_tokens":3},"completion_tokens_details":{"reasoning_tokens":1}}}

"#,
            "data: [DONE]\n\n",
        ]
        .concat();
    let (base_url, server) = one_sse_server(body).await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [4_u8; 32],
    );
    let mut released = ReleasedItems::default();
    let terminal = gateway
        .execute_stream(provider_request(&profile), &executor, &mut released)
        .await
        .expect("streamed provider call");
    let terminal: ProviderStreamItem =
        serde_json::from_slice(&terminal.bytes).expect("terminal item");
    assert!(matches!(
        terminal,
        ProviderStreamItem::Completed {
            ref response_id, ..
        }
            if response_id.as_deref() == Some("chat-1")
    ));
    let deltas = released
        .0
        .iter()
        .filter_map(|item| match item {
            ProviderStreamItem::Event {
                event: ProviderEvent::ModelDelta { text },
            } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(deltas, ["connected"]);
    assert!(released.0.iter().any(|item| matches!(
        item,
        ProviderStreamItem::Event { event: ProviderEvent::Usage { usage } }
            if usage.input_tokens == 7
                && usage.output_tokens == 2
                && usage.total_tokens == 9
                && usage.cached_input_tokens == Some(3)
                && usage.reasoning_tokens == Some(1)
    )));
    assert!(released.0.iter().any(|item| matches!(
        item,
        ProviderStreamItem::Event { event: ProviderEvent::FinalOutput { text } }
            if text == "connected"
    )));
    assert_eq!(released.0.last(), Some(&terminal));
    let raw_request = server.await.expect("server task");
    assert!(raw_request.contains("\"stream\":true"));
    assert!(raw_request.contains("\"include_usage\":true"));
    assert!(
        journal
            .read_global(1, 50)
            .expect("events")
            .iter()
            .any(|event| event.event_type == "effect.chunk_released.v1")
    );
}

#[tokio::test]
async fn paced_stream_resets_inactivity_timeout_but_retains_hard_deadline() {
    let mut chunks = vec![
        r#"data: {"id":"chat-paced","choices":[{"index":0,"delta":{"content":"pro"},"finish_reason":null}]}

"#,
        r#"data: {"id":"chat-paced","choices":[{"index":0,"delta":{"content":"gress"},"finish_reason":null}]}

"#,
        r#"data: {"id":"chat-paced","choices":[{"index":0,"delta":{"content":"-ready"},"finish_reason":"stop"}]}

"#,
    ];
    // Keep the connection active well past the last text delta. The short
    // deadline must expire during keepalives, before the protocol completes.
    chunks.extend(std::iter::repeat_n(": keepalive\n\n", 12));
    chunks.push("data: [DONE]\n\n");
    let interval = Duration::from_millis(100);
    let inactivity_ms = 500;
    let (base_url, server) = one_paced_sse_server(chunks.clone(), interval).await;
    let profile = ProviderProfile::new(
        "paced",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        inactivity_ms,
    )
    .expect("profile")
    .with_generation_timeout_ms(5_000)
    .expect("generation timeout");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [31_u8; 32],
    );
    let mut released = ReleasedItems::default();
    gateway
        .execute_stream(provider_request(&profile), &executor, &mut released)
        .await
        .expect("active stream outlives inactivity interval");
    assert!(released.0.iter().any(|item| matches!(
        item,
        ProviderStreamItem::Event {
            event: ProviderEvent::FinalOutput { text }
        } if text == "progress-ready"
    )));
    server.await.expect("paced server");

    let (base_url, server) = one_paced_sse_server(chunks, interval).await;
    let profile = ProviderProfile::new(
        "paced-hard",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        inactivity_ms,
    )
    .expect("profile")
    .with_generation_timeout_ms(1_000)
    .expect("generation timeout");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [32_u8; 32],
    );
    let mut released = ReleasedItems::default();
    let error = gateway
        .execute_stream(provider_request(&profile), &executor, &mut released)
        .await
        .expect_err("hard generation deadline");
    assert!(matches!(
        error,
        GatewayError::OutcomeUnknown(message) if message.contains("hard deadline")
    ));
    let released_text = released
        .0
        .iter()
        .filter_map(|item| match item {
            ProviderStreamItem::Event {
                event: ProviderEvent::ModelDelta { text },
            } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert_eq!(released_text, "progress-ready");
    assert!(
        !released
            .0
            .iter()
            .any(|item| matches!(item, ProviderStreamItem::Completed { .. }))
    );
    server.await.expect("hard deadline server");
}

#[test]
fn provider_generation_budget_reserves_stream_cleanup_before_effect_timeout() {
    assert_eq!(provider_generation_budget_ms(20_000, 30_000), 20_000);
    assert_eq!(provider_generation_budget_ms(500, 1_500), 500);
    assert_eq!(provider_generation_budget_ms(30_000, 20_000), 19_000);
    assert_eq!(provider_generation_budget_ms(30_000, 500), 1);
}

#[tokio::test]
async fn buffered_model_delta_is_released_before_stream_failure() {
    let body = [
        r#"data: {"id":"chat-partial","choices":[{"index":0,"delta":{"content":"accepted partial text"},"finish_reason":null}]}

"#,
        "data: {\"id\":\n\n",
    ]
    .concat();
    let (base_url, server) = one_sse_server(body).await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [74_u8; 32],
    );
    let mut released = ReleasedItems::default();

    gateway
        .execute_stream(provider_request(&profile), &executor, &mut released)
        .await
        .expect_err("malformed provider stream must fail");

    assert!(released.0.iter().any(|item| matches!(
        item,
        ProviderStreamItem::Event {
            event: ProviderEvent::ModelDelta { text }
        } if text == "accepted partial text"
    )));
    assert!(
        !released
            .0
            .iter()
            .any(|item| matches!(item, ProviderStreamItem::Completed { .. }))
    );
    assert!(
        journal
            .read_global(1, 100)
            .expect("audit events")
            .iter()
            .any(|event| event.event_type == "effect.chunk_released.v1")
    );
    server.await.expect("server task");
}

#[tokio::test]
async fn dense_sse_deltas_are_coalesced_before_policy_release_and_audit() {
    let mut body = String::new();
    let oversized_delta = "🚀".repeat(2_048);
    body.push_str(&format!(
        "data: {}\n\n",
        json!({
            "id": "chat-dense",
            "choices": [{
                "index": 0,
                "delta": {"content": oversized_delta},
                "finish_reason": null
            }]
        })
    ));
    for index in 0..4_096 {
        let finish_reason = if index == 4_095 { "\"stop\"" } else { "null" };
        body.push_str(&format!(
            "data: {{\"id\":\"chat-dense\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"x\"}},\"finish_reason\":{finish_reason}}}]}}\n\n"
        ));
    }
    body.push_str("data: [DONE]\n\n");
    // Deliver the dense event burst without pacing it through thousands of tiny
    // socket writes; the other SSE fixtures cover fragmented transport frames.
    let (base_url, server) = one_sse_server_with_chunk_size(body, 64 * 1024).await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [73_u8; 32],
    );
    let mut released = ReleasedItems::default();

    gateway
        .execute_stream(provider_request(&profile), &executor, &mut released)
        .await
        .expect("dense streamed provider call");

    let deltas = released
        .0
        .iter()
        .filter_map(|item| match item {
            ProviderStreamItem::Event {
                event: ProviderEvent::ModelDelta { text },
            } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        deltas.len() <= 64,
        "released {} delta batches",
        deltas.len()
    );
    assert!(
        deltas.iter().all(|delta| delta.len() <= 4 * 1024),
        "a released delta exceeded the byte ceiling"
    );
    assert_eq!(
        deltas.concat(),
        format!("{}{}", "🚀".repeat(2_048), "x".repeat(4_096))
    );
    let released_chunks = journal
        .read_global(1, 1_000)
        .expect("audit events")
        .into_iter()
        .filter(|event| event.event_type == "effect.chunk_released.v1")
        .count();
    assert_eq!(released_chunks, released.0.len());
    assert!(released_chunks <= 68, "recorded {released_chunks} chunks");
    server.await.expect("server task");
}

#[tokio::test]
async fn compatible_sse_stream_accepts_raw_body_above_legacy_default() {
    let body = padded_compatible_sse_body_above_legacy_default();
    let (base_url, server) = one_sse_server_with_chunk_size(body, 64 * 1024).await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [63_u8; 32],
    );
    let mut released = ReleasedItems::default();

    gateway
        .execute_stream(provider_request(&profile), &executor, &mut released)
        .await
        .expect("raw provider stream within the revised default");
    assert!(released.0.iter().any(|item| matches!(
        item,
        ProviderStreamItem::Event {
            event: ProviderEvent::FinalOutput { text }
        } if text == "ok"
    )));
    server.await.expect("server task");
}

#[tokio::test]
async fn compatible_sse_stream_rejects_raw_body_above_effective_policy_ceiling() {
    let body = padded_compatible_sse_body_above_legacy_default();
    let (base_url, server) = one_sse_server_with_chunk_size(body, 64 * 1024).await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_limits(30_000, 1024 * 1024, 1, 64 * 1024 * 1024, 1)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [64_u8; 32],
    );
    let mut released = ReleasedItems::default();

    let error = gateway
        .execute_stream(provider_request(&profile), &executor, &mut released)
        .await
        .expect_err("raw provider stream above the effective ceiling must fail");
    assert!(
        error
            .to_string()
            .contains("raw provider event stream exceeds the permitted output bound"),
        "unexpected error: {error}"
    );
    server.await.expect("server task");
}

#[tokio::test]
async fn streamed_bad_request_releases_explicit_request_and_response_diagnostics() {
    let response_body = r#"{"error":{"message":"invalid dotted tool name"}}"#;
    let (base_url, server) = one_status_body_server(400, "Bad Request", response_body).await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [15_u8; 32],
    );
    let mut request = provider_request(&profile);
    request.content["include_response_diagnostics"] = Value::Bool(true);
    request.content["request"]["tools"] = json!([{
        "name": "tool.with.dots",
        "description": "A dotted test tool.",
        "input_schema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    }]);
    let mut released = ReleasedItems::default();
    let terminal = gateway
        .execute_stream(request, &executor, &mut released)
        .await
        .expect("explicit diagnostic must pass the release boundary");
    let terminal: ProviderStreamItem =
        serde_json::from_slice(&terminal.bytes).expect("provider diagnostic item");
    assert_eq!(released.0.last(), Some(&terminal));
    let ProviderStreamItem::Diagnostic { diagnostic } = terminal else {
        panic!("expected terminal provider diagnostic");
    };
    assert_eq!(diagnostic.status, 400);
    assert_eq!(diagnostic.body, response_body);
    assert_eq!(
        diagnostic.request_body.as_ref().and_then(|body| {
            body.pointer("/tools/0/function/name")
                .and_then(Value::as_str)
        }),
        Some("tool_with_dots")
    );
    let raw_request = server.await.expect("server task");
    assert!(raw_request.contains("\"name\":\"tool_with_dots\""));
    assert!(!raw_request.contains("\"name\":\"tool.with.dots\""));
    assert!(raw_request.contains("\"stream\":true"));
    let events = journal.read_global(1, 50).expect("events");
    assert!(
        !serde_json::to_string(&events)
            .expect("event evidence")
            .contains(response_body)
    );
}

#[tokio::test]
async fn streamed_non_sse_success_releases_explicit_response_diagnostics() {
    let response_body = json!({"detail": "stream negotiation failed"});
    let expected_body = serde_json::to_string(&response_body).expect("response JSON");
    let (base_url, server) = one_response_server(response_body).await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [25_u8; 32],
    );
    let mut request = provider_request(&profile);
    request.content["include_response_diagnostics"] = Value::Bool(true);
    let mut released = ReleasedItems::default();
    let terminal = gateway
        .execute_stream(request, &executor, &mut released)
        .await
        .expect("explicit diagnostic must pass the release boundary");
    let terminal: ProviderStreamItem =
        serde_json::from_slice(&terminal.bytes).expect("provider diagnostic item");
    let ProviderStreamItem::Diagnostic { diagnostic } = terminal else {
        panic!("expected terminal provider diagnostic");
    };
    assert_eq!(diagnostic.status, 200);
    assert_eq!(diagnostic.content_type.as_deref(), Some("application/json"));
    assert_eq!(diagnostic.body, expected_body);
    let raw_request = server.await.expect("server task");
    assert!(
        raw_request
            .to_ascii_lowercase()
            .contains("accept: text/event-stream")
    );
    assert!(raw_request.contains("\"stream\":true"));
}

#[tokio::test]
async fn streamed_credential_echo_is_redacted_before_release() {
    let body = [
            r#"data: {"id":"chat-secret","choices":[{"index":0,"delta":{"content":"unit-secret"},"finish_reason":"stop"}]}

"#,
            "data: [DONE]\n\n",
        ]
        .concat();
    let (base_url, server) = one_sse_server(body).await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        Some("host:provider-main".into()),
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let credentials = Arc::new(CountingHostCredentialResolver::new("unit-secret"));
    let executor = ProviderExecutor::with_credentials(
        profile.clone(),
        Arc::clone(&credentials) as Arc<dyn CredentialResolver>,
    );
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin)
        .with_post_effect(true);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [5_u8; 32],
    );
    let mut released = ReleasedItems::default();
    gateway
        .execute_stream(provider_request(&profile), &executor, &mut released)
        .await
        .expect("streamed provider call");
    let serialized = serde_json::to_string(&released.0).expect("released JSON");
    assert!(!serialized.contains("unit-secret"));
    assert!(serialized.contains("[REDACTED]"));
    assert_eq!(credentials.calls.load(Ordering::Acquire), 1);
    server.await.expect("server task");
}

#[tokio::test]
async fn malformed_tool_arguments_cross_gateway_as_recoverable_failure() {
    let (base_url, server) = one_response_server(json!({
        "id": "response-1",
        "choices": [{"message": {
            "role": "assistant",
            "tool_calls": [{
                "id": "call-1",
                "function": {"name": "lookup", "arguments": "not-json"}
            }]
        }}]
    }))
    .await;
    let profile = ProviderProfile::new(
        "local",
        ProviderKind::OpenAiCompatible,
        Some(base_url),
        None,
        5_000,
    )
    .expect("profile");
    let origin = profile
        .network_origin()
        .expect("origin")
        .expect("network origin");
    let executor = ProviderExecutor::new(profile.clone());
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_action(profile.kind.generation_action(), DecisionOutcome::Allow)
        .with_network_destination(origin);
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["provider.call".into()]),
        [3_u8; 32],
    );
    let error = gateway
        .execute(provider_request(&profile), &executor)
        .await
        .expect_err("malformed arguments must not be released");
    assert!(matches!(
        error,
        GatewayError::RecoverableExecution { ref code, .. }
            if code == "provider.invalid_tool_arguments"
    ));
    server.await.expect("server task");
    assert!(
        journal
            .read_global(1, 20)
            .expect("events")
            .iter()
            .any(|event| event.event_type == "effect.failed.v1")
    );
}
