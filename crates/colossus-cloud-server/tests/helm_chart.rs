//! Static Helm acceptance. No Kubernetes API, installation, or upgrade is used.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use colossus_cloud_server::config::Config;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn helm(arguments: &[&str], overrides: Value) -> std::process::Output {
    let directory = tempfile::tempdir().unwrap();
    let values = directory.path().join("values.json");
    std::fs::write(&values, serde_json::to_vec(&overrides).unwrap()).unwrap();
    Command::new(std::env::var_os("HELM").unwrap_or_else(|| "helm".into()))
        .current_dir(root())
        .args(arguments)
        .args(["-f", values.to_str().unwrap()])
        .output()
        .expect("Helm is required; run cargo xtask check helm with HELM or PATH configured")
}

fn render(overrides: Value) -> Vec<Value> {
    render_release("colossus", overrides)
}

fn render_release(release: &str, overrides: Value) -> Vec<Value> {
    let output = helm(
        &[
            "template",
            release,
            "deploy/control-plane/chart",
            "--namespace",
            "colossus",
            "--kube-version",
            "1.34.0",
        ],
        overrides,
    );
    // Rendered output contains synthetic private keys; do not print it on failure.
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_saphyr::from_multiple::<Value>(&String::from_utf8(output.stdout).unwrap())
        .unwrap()
        .into_iter()
        .filter(|value| !value.is_null())
        .collect()
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn operator_eks_example_matches_chart_routing_and_connector_identity() {
    let guide = include_str!("../../../docs/cloud/deployment/kubernetes.md").replace("\r\n", "\n");
    let (_, eks) = guide
        .split_once("## Use an existing EKS Auto Mode ALB\n")
        .unwrap();
    let examples = eks
        .split("\n```yaml\n")
        .skip(1)
        .map(|block| block.split_once("\n```").unwrap().0)
        .collect::<Vec<_>>();
    let [values, routing] = examples.as_slice() else {
        panic!("expected chart values and routing manifests in the EKS example");
    };
    let chart = render_release(
        "colossus-control-plane",
        serde_saphyr::from_str(values).unwrap(),
    );
    let config = configuration(&chart);
    assert!(!chart.iter().any(|document| document["kind"] == "Ingress"));
    assert!(
        !chart
            .iter()
            .any(|document| document["kind"] == "HorizontalPodAutoscaler")
    );

    let routing = serde_saphyr::from_multiple::<Value>(routing).unwrap();
    let ingress = named(&routing, "Ingress", "colossus-browser");
    let rule = &ingress["spec"]["rules"][0];
    assert_eq!(
        config.public_origin,
        format!("https://{}", rule["host"].as_str().unwrap())
    );
    assert_eq!(
        ingress["metadata"]["annotations"]["alb.ingress.kubernetes.io/healthcheck-path"],
        "/health/live"
    );
    let paths = rule["http"]["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 2);
    for (path, component) in [("/docs", "documentation"), ("/", "server")] {
        let route = paths.iter().find(|route| route["path"] == path).unwrap();
        let backend = &route["backend"]["service"];
        let service = resource(&chart, "Service", component);
        assert_eq!(route["pathType"], "Prefix");
        assert_eq!(backend["name"], service["metadata"]["name"]);
        assert_eq!(
            backend["port"]["number"],
            service["spec"]["ports"][0]["port"]
        );

        let deployment = &resource(&chart, "Deployment", component)["spec"];
        assert_eq!(deployment["replicas"], 2);
        assert_eq!(
            deployment["strategy"]["rollingUpdate"],
            json!({"maxUnavailable": 0, "maxSurge": 1})
        );
        let spread = &deployment["template"]["spec"]["topologySpreadConstraints"][0];
        assert_eq!(spread["minDomains"], 2);
        assert_eq!(spread["matchLabelKeys"], json!(["pod-template-hash"]));
        assert_eq!(
            spread["labelSelector"]["matchLabels"],
            deployment["selector"]["matchLabels"]
        );
    }

    let connector = named(&routing, "Service", "colossus-connector");
    let deployment = resource(&chart, "Deployment", "server");
    let port = &connector["spec"]["ports"][0];
    let endpoint = url::Url::parse(&config.grpc_endpoint).unwrap();
    let connector_host = format!(
        "{}.{}.svc.cluster.local",
        connector["metadata"]["name"].as_str().unwrap(),
        connector["metadata"]["namespace"].as_str().unwrap(),
    );
    assert_eq!(endpoint.host_str(), Some(connector_host.as_str()));
    assert_eq!(
        endpoint.port_or_known_default().map(u64::from),
        port["port"].as_u64()
    );
    assert_eq!(connector["spec"]["type"], "ClusterIP");
    assert_eq!(
        connector["spec"]["selector"],
        deployment["spec"]["selector"]["matchLabels"]
    );
    assert_eq!(port["targetPort"], "tls-connector");
    assert!(
        deployment["spec"]["template"]["spec"]["containers"][0]["ports"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |container_port| container_port["name"] == port["targetPort"]
                    && container_port["containerPort"] == 8443
            )
    );
}

fn resource<'a>(documents: &'a [Value], kind: &str, component: &str) -> &'a Value {
    documents
        .iter()
        .find(|value| {
            value["kind"] == kind
                && value["metadata"]["labels"]["app.kubernetes.io/component"] == component
        })
        .unwrap_or_else(|| panic!("missing {kind} for {component}"))
}

fn named<'a>(documents: &'a [Value], kind: &str, name: &str) -> &'a Value {
    documents
        .iter()
        .find(|value| value["kind"] == kind && value["metadata"]["name"] == name)
        .unwrap_or_else(|| panic!("missing {kind} {name}"))
}

fn configuration(documents: &[Value]) -> Config {
    let config = documents
        .iter()
        .find(|v| v["kind"] == "ConfigMap" && v["data"]["control-plane.json"].is_string())
        .unwrap();
    let config: Config =
        serde_json::from_str(config["data"]["control-plane.json"].as_str().unwrap()).unwrap();
    validate_configuration(&config).unwrap();
    config
}

fn validate_configuration(config: &Config) -> Result<(), &'static str> {
    if let Some(chat) = &config.chat {
        assert_eq!(
            chat.home.to_str(),
            Some("/var/lib/colossus-chat/private"),
            "Helm must render the Linux container home unchanged"
        );
    }
    // The chart targets Linux containers. On Windows, validate the remaining
    // server contract with a native absolute home without opening any state.
    #[cfg(windows)]
    {
        let mut native = config.clone();
        if let Some(chat) = &mut native.chat {
            chat.home = std::env::temp_dir().join("colossus-helm-validation");
        }
        native.validate()
    }
    #[cfg(not(windows))]
    config.validate()
}

fn assert_private_cache_mount_graph(pod: &Value, home: &Path) {
    let server = &pod["containers"][0];
    let mounts = server["volumeMounts"].as_array().unwrap();
    let cache_mounts = mounts
        .iter()
        .filter(|mount| mount["name"] == "chat-cache")
        .collect::<Vec<_>>();
    assert_eq!(
        cache_mounts.len(),
        1,
        "server must expose only the private cache leaf"
    );
    let cache = cache_mounts[0];
    assert_eq!(Path::new(cache["mountPath"].as_str().unwrap()), home);
    assert!(
        mounts.iter().all(|mount| {
            let path = Path::new(mount["mountPath"].as_str().unwrap());
            path == home || !home.starts_with(path)
        }),
        "a mounted writable ancestor would invalidate the private home"
    );

    let init = &pod["initContainers"][0];
    let parent = init["volumeMounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|mount| mount["name"] == cache["name"])
        .unwrap();
    assert!(parent["subPath"].is_null());
    let initialized =
        Path::new(parent["mountPath"].as_str().unwrap()).join(cache["subPath"].as_str().unwrap());
    assert_eq!(initialized, home);
    let initialization = init["args"][0].as_str().unwrap();
    assert!(initialization.contains(&format!("mkdir -p {}", home.display())));
    assert!(initialization.contains(&format!("chmod 0700 {}", home.display())));
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn renders_secure_defaults_and_real_server_configuration() {
    let documents = render(json!({}));
    let config = configuration(&documents);
    assert_eq!(config.public_origin, "https://colossus.example.com");
    assert_eq!(
        config.grpc_endpoint,
        "https://runtimes.colossus.example.com"
    );
    assert!(!config.local_development);
    assert!(config.local_auth.is_some());
    assert!(config.oidc.is_none());
    assert!(config.chat.is_none());
    assert!(matches!(
        config.database.tls,
        colossus_cloud_postgres::CloudDatabaseTls::InCluster { .. }
    ));
    let deployment = resource(&documents, "Deployment", "server");
    let pod = &deployment["spec"]["template"]["spec"];
    assert_eq!(pod["automountServiceAccountToken"], false);
    assert_eq!(
        pod["containers"][0]["securityContext"]["readOnlyRootFilesystem"],
        true
    );
    assert_eq!(pod["topologySpreadConstraints"][0]["minDomains"], 3);
    assert_eq!(
        pod["topologySpreadConstraints"][0]["whenUnsatisfiable"],
        "DoNotSchedule"
    );
    let hpa = documents
        .iter()
        .find(|v| v["kind"] == "HorizontalPodAutoscaler")
        .unwrap();
    assert_eq!(hpa["spec"]["minReplicas"], 3);
    assert_eq!(hpa["spec"]["maxReplicas"], 6);
    let documentation = resource(&documents, "Deployment", "documentation");
    assert_eq!(documentation["spec"]["replicas"], 3);
    let version = env!("CARGO_PKG_VERSION");
    assert!(
        pod["containers"][0]["image"]
            .as_str()
            .unwrap()
            .ends_with(&format!(":v{version}"))
    );
    assert!(
        documentation["spec"]["template"]["spec"]["containers"][0]["image"]
            .as_str()
            .unwrap()
            .ends_with(&format!(":v{version}"))
    );
    let postgres = documents
        .iter()
        .find(|v| v["kind"] == "StatefulSet")
        .unwrap();
    assert_eq!(postgres["spec"]["replicas"], 1);
    assert!(
        !postgres["spec"]["volumeClaimTemplates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let db_secret = named(&documents, "Secret", "colossus-database");
    let uri = STANDARD
        .decode(db_secret["data"]["uri"].as_str().unwrap())
        .unwrap();
    let uri = url::Url::parse(std::str::from_utf8(&uri).unwrap()).unwrap();
    assert_eq!(uri.username(), "colossus");
    assert_eq!(uri.host_str().unwrap(), "colossus-postgres.colossus.svc");
    assert!(documents.iter().any(|v| v["kind"] == "NetworkPolicy"));
    let tls = documents
        .iter()
        .find(|v| v["kind"] == "Secret" && v["data"]["ca.pem"].is_string())
        .unwrap();
    let cert = String::from_utf8(
        STANDARD
            .decode(tls["data"]["ca.pem"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    let key = String::from_utf8(
        STANDARD
            .decode(tls["data"]["ca-key.pem"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    rcgen::Issuer::from_ca_cert_pem(&cert, rcgen::KeyPair::from_pem(&key).unwrap()).unwrap();
    let state = documents
        .iter()
        .find(|v| v["kind"] == "Secret" && v["data"]["auth-key"].is_string())
        .unwrap();
    let auth_key = STANDARD
        .decode(state["data"]["auth-key"].as_str().unwrap())
        .unwrap();
    assert_eq!(hex::decode(auth_key).unwrap().len(), 32);
    assert!(
        STANDARD
            .decode(state["data"]["bootstrap-password"].as_str().unwrap())
            .unwrap()
            .len()
            >= 15
    );
    let ingress = documents
        .iter()
        .find(|v| {
            v["kind"] == "Ingress"
                && v["metadata"]["annotations"]["nginx.ingress.kubernetes.io/ssl-passthrough"]
                    == "true"
        })
        .unwrap();
    assert_eq!(
        ingress["spec"]["rules"][0]["http"]["paths"][0]["backend"]["service"]["port"]["name"],
        "tls-connector"
    );
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn advertises_the_external_tls_port_without_changing_service_ports() {
    let documents = render(json!({"routing": {"mode": "gateway-api", "publicPort": 8443}}));
    let config = configuration(&documents);
    assert_eq!(config.public_origin, "https://colossus.example.com:8443");
    assert_eq!(
        config.grpc_endpoint,
        "https://runtimes.colossus.example.com:8443"
    );
    let ports = resource(&documents, "Service", "server")["spec"]["ports"]
        .as_array()
        .unwrap();
    assert!(
        ports
            .iter()
            .any(|port| port["name"] == "http" && port["port"] == 8080)
    );
    assert!(
        ports
            .iter()
            .any(|port| port["name"] == "tls-connector" && port["port"] == 8443)
    );
    for invalid in [json!(0), json!(65536), json!(443.5), json!("8443")] {
        let output = helm(
            &["template", "colossus", "deploy/control-plane/chart"],
            json!({"routing": {"publicPort": invalid}}),
        );
        assert!(!output.status.success(), "invalid public TLS port accepted");
    }
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn install_notes_advertise_the_public_tls_port() {
    let source = root().join("deploy/control-plane/chart");
    let fixture = tempfile::tempdir().unwrap();
    let chart = fixture.path();
    let templates = chart.join("templates");
    std::fs::create_dir(&templates).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: install-notes-fixture\nversion: 0.1.0\nappVersion: '0.1.0'\n",
    )
    .unwrap();
    std::fs::copy(source.join("values.yaml"), chart.join("values.yaml")).unwrap();
    std::fs::copy(
        source.join("templates/_helpers.tpl"),
        templates.join("_helpers.tpl"),
    )
    .unwrap();
    std::fs::copy(source.join("templates/NOTES.txt"), chart.join("notes.txt")).unwrap();
    // Helm template omits NOTES from its manifest output. Render the production
    // notes in a test-only manifest with the chart's values and helpers.
    std::fs::write(
        templates.join("notes.yaml"),
        r#"apiVersion: v1
kind: ConfigMap
metadata:
  name: install-notes
data:
  notes: {{ tpl (.Files.Get "notes.txt") . | quote }}
"#,
    )
    .unwrap();

    for (overrides, suffix, documentation) in [
        (json!({}), "", true),
        (json!({"routing": {"publicPort": 8443}}), ":8443", true),
        (json!({"documentation": {"enabled": false}}), "", false),
    ] {
        let output = helm(
            &["template", "colossus", chart.to_str().unwrap()],
            overrides,
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let manifest: Value =
            serde_saphyr::from_str(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
        let notes = manifest["data"]["notes"].as_str().unwrap();
        assert_eq!(
            notes.lines().find(|line| line.starts_with("Browser: ")),
            Some(format!("Browser: https://colossus.example.com{suffix}").as_str())
        );
        assert_eq!(
            notes.lines().find(|line| line.starts_with("Connectors: ")),
            Some(
                format!("Connectors: https://runtimes.colossus.example.com{suffix} (end-to-end mutual TLS)")
                    .as_str()
            )
        );
        assert_eq!(
            notes
                .lines()
                .find(|line| line.starts_with("Documentation: ")),
            documentation
                .then(|| format!("Documentation: https://colossus.example.com{suffix}/docs/"))
                .as_deref()
        );
    }
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn renders_shared_hosted_chat_with_private_disposable_caches() {
    for platform in ["kubernetes", "openshift"] {
        let documents = render(json!({
            "platform": platform,
            "postgres": {"enabled": false},
            "database": {"external": {"existingSecret": "database"}},
            "chat": {
                "enabled": true,
                "existingSecret": "chat-state",
                "providerKey": "",
                "maxActiveRuntimes": 4,
                "idleSeconds": 600,
                "anchor": {
                    "endpoint": "https://anchors.example.com/v1/anchors",
                    "existingCaSecret": "anchor-ca"
                }
            }
        }));
        let config = configuration(&documents);
        let mut invalid = config.clone();
        invalid.database.tls = colossus_cloud_postgres::CloudDatabaseTls::InCluster {
            service: "postgres".into(),
            namespace: "colossus".into(),
        };
        assert_eq!(
            validate_configuration(&invalid),
            Err("shared hosted chat requires verified database TLS")
        );
        let chat = config.chat.unwrap();
        assert!(chat.code_evaluator.is_none());
        assert_eq!(
            chat.home.to_str().unwrap(),
            "/var/lib/colossus-chat/private"
        );
        assert_eq!(chat.max_active_runtimes, 4);
        assert_eq!(chat.idle_seconds, 600);
        let shared = serde_json::to_value(chat.shared.unwrap()).unwrap();
        assert_eq!(shared["keys"]["allow_loopback_http"], false);
        assert_eq!(
            shared["keys"]["anchor_ca_pem_path"],
            "/etc/colossus/chat-anchor/ca.pem"
        );
        let pod = &resource(&documents, "Deployment", "server")["spec"]["template"]["spec"];
        assert_private_cache_mount_graph(pod, &chat.home);
        assert_eq!(pod["terminationGracePeriodSeconds"], 120);
        let init = &pod["initContainers"][0];
        assert_eq!(init["image"], pod["containers"][0]["image"]);
        assert_eq!(init["securityContext"]["allowPrivilegeEscalation"], false);
        assert!(init["args"][0].as_str().unwrap().contains("chmod 0700"));
        if platform == "openshift" {
            assert!(pod["securityContext"]["runAsUser"].is_null());
            assert!(pod["securityContext"]["fsGroup"].is_null());
            assert!(init["securityContext"]["runAsUser"].is_null());
        } else {
            assert_eq!(pod["securityContext"]["runAsUser"], 10001);
            assert_eq!(pod["securityContext"]["fsGroup"], 10001);
        }
        let volumes = pod["volumes"].as_array().unwrap();
        assert_eq!(
            volumes.iter().find(|v| v["name"] == "chat-cache").unwrap()["emptyDir"]["sizeLimit"],
            "4Gi"
        );
        assert_eq!(
            volumes
                .iter()
                .find(|v| v["name"] == "chat-anchor-ca")
                .unwrap()["secret"]["secretName"],
            "anchor-ca"
        );
        let env = pod["containers"][0]["env"].as_array().unwrap();
        for (variable, key) in [
            ("JOURNAL_KEY", "journal-key"),
            ("SIGNING_KEY", "signing-key"),
            ("WRAPPING_KEY", "wrapping-key"),
            ("ANCHOR_TOKEN", "anchor-token"),
        ] {
            let value = env
                .iter()
                .find(|v| v["name"] == format!("COLOSSUS_CHAT_{variable}"))
                .unwrap();
            assert_eq!(value["valueFrom"]["secretKeyRef"]["name"], "chat-state");
            assert_eq!(value["valueFrom"]["secretKeyRef"]["key"], key);
        }
        assert!(
            !env.iter()
                .any(|v| v["name"] == "COLOSSUS_CHAT_PROVIDER_KEY")
        );
        assert!(
            !documents
                .iter()
                .any(|v| v["kind"] == "PersistentVolumeClaim")
        );
    }
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn hosted_code_evaluator_uses_only_its_private_pod_ipc_volume() {
    let documents = render(json!({
        "postgres": {"enabled": false},
        "database": {"external": {"existingSecret": "database"}},
        "chat": {
            "enabled": true,
            "codeEvaluator": {"enabled": true},
            "existingSecret": "chat-state",
            "anchor": {"endpoint": "https://anchors.example.com/v1/anchors"}
        }
    }));
    let pod = &resource(&documents, "Deployment", "server")["spec"]["template"]["spec"];
    let evaluator = &pod["containers"][1];
    assert_eq!(evaluator["name"], "code-evaluator");
    assert_eq!(
        evaluator["command"],
        json!(["/usr/local/bin/colossus-code-evaluator"])
    );
    assert_eq!(
        evaluator["args"],
        json!([
            "serve",
            "/run/colossus-code-evaluator/private/evaluator.sock",
            "/run/colossus-code-evaluator/private/key"
        ])
    );
    assert_eq!(
        evaluator["volumeMounts"],
        json!([{"name": "evaluator-ipc", "mountPath": "/run/colossus-code-evaluator"}])
    );
    assert!(evaluator["env"].is_null());
    assert!(evaluator["ports"].is_null());
    assert_eq!(evaluator["securityContext"]["readOnlyRootFilesystem"], true);
    assert_eq!(
        evaluator["securityContext"]["allowPrivilegeEscalation"],
        false
    );
    assert_eq!(
        evaluator["securityContext"]["capabilities"]["drop"],
        json!(["ALL"])
    );
    assert_eq!(
        evaluator["securityContext"]["seccompProfile"]["type"],
        "RuntimeDefault"
    );
    let volume = pod["volumes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|volume| volume["name"] == "evaluator-ipc")
        .unwrap();
    assert_eq!(volume["emptyDir"]["medium"], "Memory");
    let control_plane_mounts = pod["containers"][0]["volumeMounts"].as_array().unwrap();
    assert!(
        control_plane_mounts
            .iter()
            .any(|mount| { mount["name"] == "evaluator-ipc" && mount["readOnly"] == true })
    );
    assert_eq!(pod["initContainers"][1]["name"], "prepare-code-evaluator");
    assert_eq!(
        resource(&documents, "Deployment", "documentation")["spec"]["template"]["spec"]
            ["containers"].as_array().unwrap().len(),
        1
    );
    let config = named(
        &documents,
        "ConfigMap",
        "colossus-colossus-control-plane-config",
    );
    let config: Config =
        serde_json::from_str(config["data"]["control-plane.json"].as_str().unwrap()).unwrap();
    let evaluator_config = config.chat.unwrap().code_evaluator.unwrap();
    assert_eq!(
        evaluator_config.socket,
        Path::new("/run/colossus-code-evaluator/private/evaluator.sock")
    );
    assert_eq!(
        evaluator_config.key_file,
        Path::new("/run/colossus-code-evaluator/private/key")
    );
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn renders_routing_mesh_external_database_oidc_and_offline_options() {
    for mode in ["istio", "gateway-api", "none"] {
        for mesh in ["sidecar", "ambient"] {
            let documents = render(json!({"routing":{"mode":mode},"mesh":{"mode":mesh}}));
            configuration(&documents);
            assert!(!documents.iter().any(|v| v["kind"] == "Ingress"));
            if mode == "istio" {
                let vs = documents
                    .iter()
                    .find(|v| v["kind"] == "VirtualService" && v["spec"]["tls"].is_array())
                    .unwrap();
                assert_eq!(
                    vs["spec"]["tls"][0]["route"][0]["destination"]["port"]["number"],
                    8443
                );
            }
            if mode == "gateway-api" {
                let tls = documents.iter().find(|v| v["kind"] == "TLSRoute").unwrap();
                assert_eq!(tls["spec"]["rules"][0]["backendRefs"][0]["port"], 8443);
                assert!(documents.iter().any(|v| v["kind"] == "HTTPRoute"));
            }
            if mesh == "ambient" {
                assert_eq!(
                    resource(&documents, "Deployment", "server")["spec"]["template"]["metadata"]["labels"]
                        ["istio.io/dataplane-mode"],
                    "ambient"
                );
            }
        }
    }
    for provider in ["GitLab", "Keycloak"] {
        for tls in ["webpki_roots", "custom_ca"] {
            let documents = render(json!({
                "postgres":{"enabled":false},
                "database":{"external":{"existingSecret":"rds", "tls":{"mode":tls,"existingSecret":"database-ca"}}},
                "auth":{"local":{"enabled":false},"oidc":{"enabled":true,"label":provider,"issuer":"https://identity.example.com","clientId":"colossus","existingSecret":"oidc"},"bootstrap":{"oidcSubject":"first-admin"},"state":{"existingSecret":"state"}},
                "tls":{"existingSecret":"connector-tls"}
            }));
            let config = configuration(&documents);
            assert!(config.local_auth.is_none());
            assert_eq!(config.oidc.unwrap().label, provider);
            assert!(
                !documents
                    .iter()
                    .any(|v| v["kind"] == "StatefulSet" || v["kind"] == "Secret")
            );
        }
    }
    let documents = render(json!({
        "platform":"openshift", "postgres":{"targetPlatform":"openshift"},
        "global":{"imageRegistry":"mirror.internal","imagePullSecrets":["registry"]},
        "autoscaling":{"enabled":false},"documentation":{"enabled":false},"replicaCount":3
    }));
    configuration(&documents);
    for document in &documents {
        if !matches!(
            document["kind"].as_str(),
            Some("Deployment" | "StatefulSet")
        ) {
            continue;
        }
        let pod = &document["spec"]["template"]["spec"];
        assert!(pod["securityContext"]["runAsUser"].is_null());
        assert!(pod["securityContext"]["fsGroup"].is_null());
        for container in pod["containers"].as_array().unwrap() {
            assert!(container["securityContext"]["runAsUser"].is_null());
            assert!(
                container["image"]
                    .as_str()
                    .unwrap()
                    .starts_with("mirror.internal/")
            );
        }
    }
    assert_eq!(
        resource(&documents, "Deployment", "server")["spec"]["replicas"],
        3
    );
    assert!(
        !documents
            .iter()
            .any(|v| v["kind"] == "HorizontalPodAutoscaler")
    );
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn rejects_invalid_or_unsafe_chart_configuration() {
    for values in [
        json!({"auth":{"local":{"enabled":false}}}),
        json!({"auth":{"oidc":{"enabled":true}}}),
        json!({"auth":{"bootstrap":{"password":"short"}}}),
        json!({"database":{"external":{"tls":{"mode":"disabled"}}}}),
        json!({"postgres":{"enabled":false}}),
        json!({"postgres":{"service":{"type":"LoadBalancer"}}}),
        json!({"postgres":{"namespaceOverride":"other"}}),
        json!({"postgres":{"replicaCount":3}}),
        json!({"browserHost":"same.example.com","connectorHost":"same.example.com"}),
        json!({"autoscaling":{"minReplicas":6,"maxReplicas":3}}),
        json!({"chat":{"enabled":true}}),
        json!({"chat":{"enabled":true,"existingSecret":"state"}}),
        json!({"chat":{"enabled":true,"existingSecret":"state","anchor":{"endpoint":"http://anchors.example.com/v1/anchors"}}}),
        json!({"chat":{"maxActiveRuntimes":65}}),
        json!({"chat":{"enabled":true,"existingSecret":"state","anchor":{"endpoint":"https://anchors.example.com/v1/anchors"}}}),
    ] {
        let output = helm(
            &[
                "template",
                "colossus",
                "deploy/control-plane/chart",
                "--namespace",
                "colossus",
                "--kube-version",
                "1.34.0",
            ],
            values,
        );
        assert!(!output.status.success());
    }
    let output = helm(
        &[
            "template",
            "colossus",
            "deploy/control-plane/chart",
            "--kube-version",
            "1.33.0",
        ],
        json!({}),
    );
    assert!(!output.status.success());
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn packages_vendored_dependencies_without_network_and_binds_the_application_version() {
    use sha2::{Digest, Sha256};
    let chart = root().join("deploy/control-plane/chart");
    let metadata: Value =
        serde_saphyr::from_str(&std::fs::read_to_string(chart.join("Chart.yaml")).unwrap())
            .unwrap();
    assert_eq!(metadata["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(metadata["appVersion"], env!("CARGO_PKG_VERSION"));
    let expected = std::fs::read_to_string(chart.join("DEPENDENCIES.sha256")).unwrap();
    let dependency = std::fs::read(chart.join("charts/postgres-0.21.2.tgz")).unwrap();
    assert_eq!(
        hex::encode(Sha256::digest(dependency)),
        expected.split_whitespace().next().unwrap()
    );
    let directory = tempfile::tempdir().unwrap();
    let output = Command::new(std::env::var_os("HELM").unwrap_or_else(|| "helm".into()))
        .current_dir(root())
        .args([
            "package",
            "deploy/control-plane/chart",
            "--destination",
            directory.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let archive = directory.path().join(format!(
        "colossus-control-plane-chart-{}.tgz",
        env!("CARGO_PKG_VERSION")
    ));
    let output = helm(
        &[
            "template",
            "offline",
            archive.to_str().unwrap(),
            "--namespace",
            "colossus",
            "--kube-version",
            "1.34.0",
        ],
        json!({}),
    );
    assert!(
        output.status.success(),
        "packaged chart cannot render offline"
    );
}

#[test]
#[ignore = "static Helm tier; cargo xtask check helm"]
fn published_values_examples_render_valid_server_configuration() {
    let examples = root().join("deploy/control-plane/chart/examples");
    for entry in std::fs::read_dir(examples).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("yaml")
            || path.file_name().unwrap() == "gateway-listeners.yaml"
        {
            continue;
        }
        let output = helm(
            &[
                "template",
                "colossus",
                "deploy/control-plane/chart",
                "--namespace",
                "colossus",
                "--kube-version",
                "1.34.0",
                "-f",
                path.to_str().unwrap(),
            ],
            json!({}),
        );
        assert!(
            output.status.success(),
            "values example cannot render: {}",
            path.display()
        );
        let documents =
            serde_saphyr::from_multiple::<Value>(&String::from_utf8(output.stdout).unwrap())
                .unwrap();
        let config = configuration(&documents);
        if let Some(chat) = config.chat {
            let baseline = colossus_runtime::RuntimeConfig::controlled_chat_template("unused.redb");
            for project in chat.projects.values() {
                assert!(
                    project
                        .runtime
                        .access
                        .tools
                        .include
                        .iter()
                        .all(|selector| { baseline.access.tools.include.contains(selector) }),
                    "Hosted example selects a tool outside the controlled runtime catalog"
                );
                assert!(
                    project
                        .runtime
                        .access
                        .actions
                        .require_approval
                        .iter()
                        .all(|action| {
                            baseline.access.actions.require_approval.contains(action)
                        }),
                    "Hosted example requires approval for an unavailable controlled action"
                );
            }
        }
    }
}
