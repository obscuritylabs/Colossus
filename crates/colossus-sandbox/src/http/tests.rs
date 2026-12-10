use super::*;
use colossus_contracts::{DecisionOutcome, EffectPhase, PolicyDecision};
use colossus_policy::{
    BuiltInPolicy, DenyApproval, EffectGateway, SafetyKernel, effect_request, system_actor,
};
use colossus_ports::{EventJournal, PolicyDecisionPoint, PolicyError};
use colossus_testkit::InMemoryEventJournal;
use reqwest::header::{HeaderMap, HeaderValue, LOCATION};

mod tls;

async fn read_headers(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> String {
    let mut bytes = Vec::new();
    while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
        let mut buffer = [0_u8; 1024];
        let count = stream.read(&mut buffer).await.expect("read request");
        assert_ne!(count, 0, "incomplete headers");
        bytes.extend_from_slice(&buffer[..count]);
        assert!(bytes.len() <= 65536, "bounded request");
    }
    String::from_utf8(bytes).expect("request text")
}

struct Fixture {
    origin: String,
    task: tokio::task::JoinHandle<Vec<String>>,
}

async fn fixture(responses: impl FnOnce(&str) -> Vec<String>) -> Fixture {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let responses = responses(&origin);
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for response in responses {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("accept deadline")
                .expect("accept");
            requests.push(read_headers(&mut stream).await);
            stream
                .write_all(response.as_bytes())
                .await
                .expect("response");
        }
        requests
    });
    Fixture { origin, task }
}

fn redirect(status: u16, location: &str) -> String {
    format!(
        "HTTP/1.1 {status} Redirect\r\nLocation: {location}\r\nSet-Cookie: saml=private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn policy(origins: &[&str]) -> BuiltInPolicy {
    origins.iter().fold(
        BuiltInPolicy::offline_default().with_action("network.http", DecisionOutcome::Allow),
        |policy, origin| policy.with_network_destination(*origin),
    )
}

fn gateway(
    policy: impl PolicyDecisionPoint + 'static,
) -> (EffectGateway, Arc<InMemoryEventJournal>) {
    let journal = Arc::new(InMemoryEventJournal::default());
    let gateway = EffectGateway::new(
        journal.clone(),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["network.http".into()]),
        [73_u8; 32],
    );
    (gateway, journal)
}

fn get(url: &str) -> EffectRequest {
    let mut request = effect_request(
        system_actor("redirect-test"),
        "network.http",
        url,
        json!({"method": "GET", "headers": {"accept": "*/*"}}),
    );
    request.capabilities = vec!["network.http".into()];
    request
}

#[tokio::test]
async fn supported_redirects_preserve_saml_queries_and_do_not_carry_cookies() {
    let server = fixture(|origin| {
        vec![
            redirect(301, "../idp?SAMLRequest=a%2Bb&RelayState=x%2Fy"),
            redirect(302, "?SAMLResponse=c%2Bd"),
            redirect(303, "/callback"),
            redirect(307, &format!("{origin}/continue")),
            redirect(
                308,
                &format!("{}/finish#section", origin.trim_start_matches("http:")),
            ),
            ok("landing page"),
        ]
    })
    .await;
    let (gateway, journal) = gateway(policy(&[&server.origin]));
    let result = gateway
        .execute(
            get(&format!("{}/app/start", server.origin)),
            &HttpExecutor::new(),
        )
        .await
        .expect("redirect chain");
    assert_eq!(result.bytes, b"landing page");
    assert_eq!(result.media_type, "text/plain");
    let requests = server.task.await.expect("server");
    let paths = [
        "/app/start",
        "/idp?SAMLRequest=a%2Bb&RelayState=x%2Fy",
        "/idp?SAMLResponse=c%2Bd",
        "/callback",
        "/continue",
        "/finish",
    ];
    for (request, path) in requests.iter().zip(paths) {
        assert!(
            request.starts_with(&format!("GET {path} HTTP/1.1\r\n")),
            "{request}"
        );
        let lower = request.to_ascii_lowercase();
        assert!(!lower.contains("\r\ncookie:"));
        assert!(!lower.contains("\r\nauthorization:"));
    }
    let events = journal.read_global(1, 100).expect("events");
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "effect.release_requested.v1")
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "effect.started.v1")
            .count(),
        1
    );
}

#[tokio::test]
async fn cross_origin_redirect_requires_the_target_grant() {
    let target = fixture(|_| vec![ok("identity provider")]).await;
    let source = fixture(|_| vec![redirect(302, &format!("{}/saml", target.origin))]).await;
    let (gateway, _) = gateway(policy(&[&source.origin, &target.origin]));
    let result = gateway
        .execute(get(&source.origin), &HttpExecutor::new())
        .await
        .expect("permitted target");
    assert_eq!(result.bytes, b"identity provider");
    source.task.await.expect("source");
    target.task.await.expect("target");
}

#[tokio::test]
async fn forbidden_redirect_targets_are_rejected_before_connecting() {
    let target = TcpListener::bind(("127.0.0.1", 0)).await.expect("target");
    let address = target.local_addr().expect("target address");
    for location in [
        format!("http://{address}/capture?SAMLResponse=private"),
        format!("http://localhost:{}/capture", address.port()),
        format!("http://user:private@{address}/capture"),
        "http://169.254.169.254/latest/meta-data".into(),
        "http://[::1]/capture".into(),
        "file:///private".into(),
    ] {
        let source = fixture(|_| vec![redirect(302, &location)]).await;
        let (gateway, journal) = gateway(policy(&[&source.origin, "*"]));
        let error = gateway
            .execute(get(&source.origin), &HttpExecutor::new())
            .await
            .expect_err("denied target");
        assert!(!error.to_string().contains("private"));
        assert!(
            tokio::time::timeout(Duration::from_millis(25), target.accept())
                .await
                .is_err()
        );
        assert!(
            !journal
                .read_global(1, 100)
                .expect("events")
                .iter()
                .any(|event| event.event_type == "effect.release_requested.v1")
        );
        source.task.await.expect("source");
    }
}

#[tokio::test]
async fn redirect_limit_counts_hops_and_zero_disables_following() {
    for limit in [0, 1] {
        let server = fixture(|_| {
            (0..=limit)
                .map(|index| redirect(302, &format!("/{}", index + 1)))
                .collect()
        })
        .await;
        let (gateway, _) = gateway(policy(&[&server.origin]));
        let executor = HttpExecutor::new()
            .with_max_redirects(limit)
            .expect("limit");
        let error = gateway
            .execute(get(&format!("{}/0", server.origin)), &executor)
            .await
            .expect_err("limit");
        assert!(
            error
                .to_string()
                .contains(&format!("maxRedirects: {limit}"))
        );
        assert_eq!(server.task.await.expect("server").len(), limit + 1);
    }
}

#[tokio::test]
async fn redirect_cycles_ignore_fragments() {
    let server = fixture(|_| vec![redirect(302, "/login"), redirect(302, "/start#section")]).await;
    let (gateway, _) = gateway(policy(&[&server.origin]));
    let error = gateway
        .execute(
            get(&format!("{}/start", server.origin)),
            &HttpExecutor::new(),
        )
        .await
        .expect_err("loop");
    assert!(error.to_string().contains("redirect loop"));
    assert_eq!(server.task.await.expect("server").len(), 2);
}

#[tokio::test]
async fn writes_and_body_bearing_gets_never_follow_redirects() {
    let target = TcpListener::bind(("127.0.0.1", 0)).await.expect("target");
    let target_origin = format!("http://{}", target.local_addr().expect("address"));
    for (method, body) in [
        ("POST", None),
        ("PUT", None),
        ("DELETE", None),
        ("GET", Some("private")),
    ] {
        let source = fixture(|_| vec![redirect(303, &target_origin)]).await;
        let (gateway, _) = gateway(policy(&[&source.origin, &target_origin]));
        let mut request = get(&source.origin);
        request.content["method"] = json!(method);
        if let Some(body) = body {
            request.content["body_base64"] = json!(BASE64.encode(body));
        }
        let error = gateway
            .execute(request, &HttpExecutor::new())
            .await
            .expect_err("no replay");
        assert!(error.to_string().contains("303"));
        assert!(
            tokio::time::timeout(Duration::from_millis(25), target.accept())
                .await
                .is_err()
        );
        assert_eq!(source.task.await.expect("source").len(), 1);
    }
}

#[test]
fn invalid_locations_and_https_downgrades_fail_without_exposing_urls() {
    let current = Url::parse("https://example.test/start").expect("URL");
    let oversized = format!("/{}", "x".repeat(8192));
    for location in [
        None,
        Some(""),
        Some("https://["),
        Some(oversized.as_str()),
        Some("http://example.test/?SAMLResponse=private"),
    ] {
        let mut headers = HeaderMap::new();
        if let Some(location) = location {
            headers.insert(LOCATION, HeaderValue::from_str(location).expect("header"));
        }
        let error = redirects::RedirectChain::new(&current, 10)
            .next(&current, &headers)
            .expect_err("invalid location");
        assert!(!error.to_string().contains("private"));
    }
    let mut headers = HeaderMap::new();
    headers.append(LOCATION, HeaderValue::from_static("/first"));
    headers.append(LOCATION, HeaderValue::from_static("/second"));
    assert!(
        redirects::RedirectChain::new(&current, 10)
            .next(&current, &headers)
            .is_err()
    );
    headers.clear();
    headers.insert(
        LOCATION,
        HeaderValue::from_bytes(&[255]).expect("opaque header"),
    );
    assert!(
        redirects::RedirectChain::new(&current, 10)
            .next(&current, &headers)
            .is_err()
    );
}

#[test]
fn adapter_rejects_a_redirect_limit_above_the_hard_ceiling() {
    assert!(
        HttpExecutor::new()
            .with_max_redirects(MAX_HTTP_REDIRECTS)
            .is_ok()
    );
    assert!(
        HttpExecutor::new()
            .with_max_redirects(MAX_HTTP_REDIRECTS + 1)
            .is_err()
    );
}

#[tokio::test]
async fn head_redirects_preserve_the_method() {
    let server = fixture(|_| vec![redirect(303, "/final"), ok("not downloaded")]).await;
    let (gateway, _) =
        gateway(policy(&[&server.origin]).with_limits(5000, 4, 1, 64 * 1024 * 1024, 1));
    let mut request = get(&server.origin);
    request.content["method"] = json!("HEAD");
    let result = gateway
        .execute(request, &HttpExecutor::new())
        .await
        .expect("HEAD chain");
    assert!(result.bytes.is_empty());
    let requests = server.task.await.expect("server");
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request.starts_with("HEAD ")));
}

#[tokio::test]
async fn oversized_initial_urls_fail_before_connecting() {
    let target = TcpListener::bind(("127.0.0.1", 0)).await.expect("target");
    let origin = format!("http://{}", target.local_addr().expect("address"));
    let (gateway, _) = gateway(policy(&[&origin]));
    for path in ["x".repeat(8192), "é".repeat(1400)] {
        let request = get(&format!("{origin}/{path}"));
        let error = gateway
            .execute(request, &HttpExecutor::new())
            .await
            .expect_err("bounded URL");
        assert!(error.to_string().contains("URL exceeds 8192 bytes"));
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(25), target.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn malformed_request_fields_are_rejected_before_connecting() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let (gateway, _) = gateway(policy(&[&origin]));
    for (field, value, expected) in [
        ("method", json!(1), "HTTP method"),
        ("headers", json!([]), "HTTP headers"),
        ("body_base64", Value::Null, "HTTP request body"),
    ] {
        let mut request = get(&origin);
        request.content[field] = value;
        let error = gateway
            .execute(request, &HttpExecutor::new())
            .await
            .expect_err("invalid field");
        assert!(error.to_string().contains(expected), "{error}");
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(25), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn disconnected_write_is_journaled_as_an_unknown_outcome() {
    for method in ["PUT", "GET"] {
        let server = fixture(|_| vec![String::new()]).await;
        let (gateway, journal) = gateway(policy(&[&server.origin]));
        let mut request = get(&server.origin);
        request.content["method"] = json!(method);
        if method == "GET" {
            request.content["body_base64"] = json!(BASE64.encode("fixture"));
        }
        let error = gateway
            .execute(request, &HttpExecutor::new())
            .await
            .expect_err("disconnected request");
        assert!(matches!(
            error,
            colossus_policy::GatewayError::OutcomeUnknown(_)
        ));
        let requests = server.task.await.expect("server");
        assert!(requests[0].starts_with(&format!("{method} ")));
        let events = journal.read_global(1, 100).expect("events");
        assert_eq!(
            events.last().expect("terminal event").event_type,
            "effect.outcome_unknown.v1"
        );
    }
}

#[tokio::test]
async fn known_oversized_body_is_rejected_before_waiting_for_bytes() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        read_headers(&mut stream).await;
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n")
            .await
            .expect("response headers");
        // Keep the connection open until the client closes it.
        let mut byte = [0];
        let _ = stream.read(&mut byte).await;
    });
    let (gateway, _) = gateway(policy(&[&origin]).with_limits(1000, 4, 1, 64 * 1024 * 1024, 1));
    let error = gateway
        .execute(get(&origin), &HttpExecutor::new())
        .await
        .expect_err("oversized body");
    assert!(
        error
            .to_string()
            .contains("HTTP response exceeds the permitted bound"),
        "{error}"
    );
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("client closed the response")
        .expect("server");
}

#[tokio::test]
async fn exact_ipv6_loopback_grants_use_the_shared_host_parser() {
    let listener = TcpListener::bind(("::1", 0))
        .await
        .expect("IPv6 loopback listener");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("accept deadline")
            .expect("accept");
        let _ = read_headers(&mut stream).await;
        stream
            .write_all(ok("IPv6 response").as_bytes())
            .await
            .expect("response");
    });
    let (gateway, _) = gateway(policy(&[&origin]));
    let result = gateway
        .execute(get(&origin), &HttpExecutor::new())
        .await
        .expect("IPv6 request");
    assert_eq!(result.bytes, b"IPv6 response");
    server.await.expect("server");
}

#[tokio::test]
async fn the_gateway_deadline_bounds_the_whole_redirect_chain() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move {
        for index in 0..3 {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let _ = read_headers(&mut stream).await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            if stream
                .write_all(redirect(302, &format!("/{}", index + 1)).as_bytes())
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let (gateway, journal) =
        gateway(policy(&[&origin]).with_limits(250, 1024, 1, 64 * 1024 * 1024, 1));
    let result = gateway
        .execute(get(&format!("{origin}/0")), &HttpExecutor::new())
        .await;
    server.abort();
    assert!(
        result.is_err(),
        "an unfinished chain must not escape the deadline"
    );
    let events = journal.read_global(1, 100).expect("events");
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "effect.outcome_unknown.v1")
    );
    assert!(
        !events
            .iter()
            .any(|event| event.event_type == "effect.release_requested.v1")
    );
}

const PRIVATE_RESPONSE: &str = "private landing page";

enum ReleasePolicy {
    Deny,
    Narrow,
    Redact,
    Unavailable,
}

struct PostPolicy(BuiltInPolicy, ReleasePolicy);

struct DestinationReleasePolicy {
    policy: BuiltInPolicy,
    final_url: String,
}

#[async_trait]
impl PolicyDecisionPoint for DestinationReleasePolicy {
    async fn decide(&self, request: &EffectRequest) -> Result<PolicyDecision, PolicyError> {
        let mut decision = self.policy.decide(request).await?;
        if request.phase == EffectPhase::PostEffect && request.resource != self.final_url {
            decision.outcome = DecisionOutcome::Deny;
        }
        Ok(decision)
    }

    async fn doctor(&self) -> Result<Value, PolicyError> {
        self.policy.doctor().await
    }
}

#[async_trait]
impl PolicyDecisionPoint for PostPolicy {
    async fn decide(&self, request: &EffectRequest) -> Result<PolicyDecision, PolicyError> {
        let mut decision = self.0.decide(request).await?;
        if request.phase == EffectPhase::PostEffect {
            decision.reason = PRIVATE_RESPONSE.into();
            decision.decision_id = PRIVATE_RESPONSE.into();
            decision.policy_revision = PRIVATE_RESPONSE.into();
            decision
                .obligations
                .audit_labels
                .insert("fixture".into(), PRIVATE_RESPONSE.into());
            match self.1 {
                ReleasePolicy::Deny => decision.outcome = DecisionOutcome::Deny,
                ReleasePolicy::Narrow => decision.obligations.max_output_bytes = 4,
                ReleasePolicy::Redact => {
                    decision.obligations.required_redactions = vec!["/content_base64".into()]
                }
                ReleasePolicy::Unavailable => {
                    return Err(PolicyError::Unavailable(PRIVATE_RESPONSE.into()));
                }
            }
        }
        Ok(decision)
    }

    async fn doctor(&self) -> Result<Value, PolicyError> {
        self.0.doctor().await
    }
}

#[tokio::test]
async fn redirected_body_keeps_output_bounds_and_post_effect_policy() {
    for post_deny in [false, true] {
        let server = fixture(|_| {
            let final_response = if post_deny {
                ok(PRIVATE_RESPONSE)
            } else {
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n".into()
            };
            vec![redirect(302, "/final"), final_response]
        })
        .await;
        let policy = policy(&[&server.origin]);
        let (gateway, journal) = if post_deny {
            gateway(PostPolicy(policy, ReleasePolicy::Deny))
        } else {
            gateway(policy.with_limits(5000, 4, 1, 64 * 1024 * 1024, 1))
        };
        let error = gateway
            .execute(get(&server.origin), &HttpExecutor::new())
            .await
            .expect_err("no release");
        assert!(!error.to_string().contains("private landing page"));
        assert!(error.to_string().contains(if post_deny {
            "HTTP response was denied by policy"
        } else {
            "permitted bound"
        }));
        let events = journal.read_global(1, 100).expect("events");
        assert!(
            !serde_json::to_string(&events)
                .expect("events JSON")
                .contains("private landing page")
        );
        server.task.await.expect("server");
    }
}

#[tokio::test]
async fn final_body_requires_valid_release_obligations() {
    for (obligation, expected) in [
        (ReleasePolicy::Deny, "HTTP response was denied by policy"),
        (
            ReleasePolicy::Narrow,
            "HTTP response exceeded the release policy limit",
        ),
        (ReleasePolicy::Redact, "HTTP response requires redaction"),
        (
            ReleasePolicy::Unavailable,
            "HTTP response release policy unavailable",
        ),
    ] {
        let server = fixture(|_| vec![ok(PRIVATE_RESPONSE)]).await;
        let (gateway, journal) = gateway(PostPolicy(policy(&[&server.origin]), obligation));
        let error = gateway
            .execute(get(&server.origin), &HttpExecutor::new())
            .await
            .expect_err("release blocked");
        assert!(error.to_string().contains(expected), "{error}");
        assert!(!error.to_string().contains(PRIVATE_RESPONSE));
        let events = journal.read_global(1, 100).expect("events");
        assert!(
            !events
                .iter()
                .any(|event| event.event_type == "effect.completed.v1")
        );
        for event in events {
            let payload = journal.decrypt_payload(&event).expect("event payload");
            assert!(!payload.to_string().contains(PRIVATE_RESPONSE));
        }
        server.task.await.expect("server");
    }
}

#[tokio::test]
async fn release_policy_and_audit_bind_the_final_cross_origin_url() {
    let destination = fixture(|_| vec![ok("landing page")]).await;
    let final_path = format!("{}/finish", destination.origin);
    let final_url = format!("{final_path}?state=private-redirect-value");
    let source = fixture(|_| vec![redirect(302, &format!("{final_url}#ignored"))]).await;
    let initial_path = format!("{}/start", source.origin);
    let initial_url = format!("{initial_path}?view=full#top");
    let (gateway, journal) = gateway(DestinationReleasePolicy {
        policy: policy(&[&source.origin, &destination.origin]),
        final_url: final_url.clone(),
    });
    let response = gateway
        .execute(get(&initial_url), &HttpExecutor::new())
        .await
        .expect("release requires the actual final URL");
    assert_eq!(response.bytes, b"landing page");
    let events = journal.read_global(1, 100).expect("events");
    let release = events
        .iter()
        .find(|event| event.event_type == "effect.release_requested.v1")
        .expect("release request");
    let audit = journal.decrypt_payload(release).expect("release audit");
    assert_eq!(audit["requested_url"], initial_path);
    assert_eq!(audit["final_url"], final_path);
    assert_eq!(audit["resource"], final_path);
    assert_eq!(
        audit["requested_url_sha256"],
        sha256_hex(initial_url.as_bytes())
    );
    assert_eq!(audit["final_url_sha256"], sha256_hex(final_url.as_bytes()));
    for event in events {
        let payload = journal.decrypt_payload(&event).expect("event payload");
        assert!(!payload.to_string().contains("private-redirect-value"));
    }
    assert!(source.task.await.expect("source response")[0].starts_with("GET /start?view=full "));
    assert!(
        destination.task.await.expect("destination response")[0]
            .starts_with("GET /finish?state=private-redirect-value ")
    );
}

#[tokio::test]
async fn every_redirect_hop_needs_a_grant_under_the_original_permit() {
    let destination = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("destination");
    let destination_url = format!("http://{}", destination.local_addr().expect("address"));
    let middle = fixture(|_| vec![redirect(307, &destination_url)]).await;
    let source = fixture(|_| vec![redirect(302, &middle.origin)]).await;
    let (gateway, journal) = gateway(policy(&[&source.origin, &middle.origin]));
    let error = gateway
        .execute(get(&source.origin), &HttpExecutor::new())
        .await
        .expect_err("final origin is outside the permit");
    assert!(error.to_string().contains("HTTP origin is not permitted"));
    assert_eq!(
        source.task.await.expect("authorized initial request").len(),
        1
    );
    assert_eq!(
        middle.task.await.expect("authorized middle request").len(),
        1
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(25), destination.accept())
            .await
            .is_err()
    );
    let events = journal.read_global(1, 100).expect("events");
    assert!(
        !events
            .iter()
            .any(|event| event.event_type == "effect.release_requested.v1")
    );
}

#[tokio::test]
async fn a_final_origin_grant_does_not_authorize_an_unlisted_middle_hop() {
    let destination = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("destination");
    let destination_url = format!("http://{}", destination.local_addr().expect("address"));
    let middle = TcpListener::bind(("127.0.0.1", 0)).await.expect("middle");
    let middle_url = format!("http://{}", middle.local_addr().expect("address"));
    let source = fixture(|_| vec![redirect(302, &middle_url)]).await;
    let (gateway, _) = gateway(policy(&[&source.origin, &destination_url]));
    let error = gateway
        .execute(get(&source.origin), &HttpExecutor::new())
        .await
        .expect_err("middle origin is outside the permit");
    assert!(error.to_string().contains("HTTP origin is not permitted"));
    assert_eq!(
        source.task.await.expect("authorized initial request").len(),
        1
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(25), middle.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn redirect_transport_errors_do_not_journal_saml_query_secrets() {
    let target = TcpListener::bind(("127.0.0.1", 0)).await.expect("target");
    let target_origin = format!("http://{}", target.local_addr().expect("address"));
    drop(target);
    let source = fixture(|_| {
        vec![redirect(
            302,
            &format!("{target_origin}/?SAMLResponse=private-assertion"),
        )]
    })
    .await;
    let (gateway, journal) = gateway(policy(&[&source.origin, &target_origin]));
    let error = gateway
        .execute(get(&source.origin), &HttpExecutor::new())
        .await
        .expect_err("transport failure");
    assert!(!error.to_string().contains("private-assertion"));
    assert!(
        !serde_json::to_string(&journal.read_global(1, 100).expect("events"))
            .expect("events JSON")
            .contains("private-assertion")
    );
    source.task.await.expect("source");
}
