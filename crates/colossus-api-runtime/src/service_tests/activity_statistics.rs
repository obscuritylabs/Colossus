use super::{caller, caller_with_exact_scopes, request, runtime_fixture, service, wait_terminal};
use crate::RunAdmissionConfig;
use colossus_api::{
    ActivityStatisticsRequest, AgentRunApi, ApiErrorReason, ApiScope, ApplicationKind,
    ApplicationPrincipal, CallerContext, RequestId, scopes,
};
use std::sync::Arc;

pub(super) async fn statistics_respect_session_and_workspace_authority() {
    let fixture = runtime_fixture();
    let api = service(Arc::clone(&fixture.runtime), RunAdmissionConfig::default());
    let owner = caller("app:metrics-session", "metrics-owner");
    let source = api
        .create_run(&owner, request("metrics-run", "Measure this run"))
        .await
        .expect("create run")
        .run;
    wait_terminal(&api, &owner, &source.id).await;
    let foreign = caller("app:metrics-foreign", "metrics-foreign");
    let unrelated = api
        .create_run(
            &foreign,
            request("metrics-unrelated", "Measure a separate session"),
        )
        .await
        .expect("create unrelated run")
        .run;
    wait_terminal(&api, &foreign, &unrelated.id).await;

    let session = ActivityStatisticsRequest {
        source_run_id: Some(source.id),
    };
    let stats = api
        .get_activity_statistics(&owner, session.clone())
        .await
        .expect("owned session statistics");
    assert_eq!(stats.session_count, 1);
    assert_eq!(stats.run_count, 1);
    assert_eq!(stats.timed_run_count, 1);
    assert!(stats.run_time_ms.is_some());
    assert!(stats.caught_up);

    assert_eq!(
        api.get_activity_statistics(&foreign, session)
            .await
            .expect_err("hidden session")
            .reason,
        ApiErrorReason::RunNotFound
    );
    let enrolled_with_scope = caller_with_exact_scopes(
        "app:metrics-enrolled",
        "metrics-enrolled",
        &[scopes::RUNS_READ, scopes::WORKSPACE_ACTIVITY_READ],
    );
    let workspace = ActivityStatisticsRequest {
        source_run_id: None,
    };
    assert_eq!(
        api.get_activity_statistics(&enrolled_with_scope, workspace.clone())
            .await
            .expect_err("enrolled application cannot inspect workspace totals")
            .reason,
        ApiErrorReason::ScopeDenied
    );
    let supervisor = CallerContext::authenticated(
        ApplicationPrincipal::authenticated(
            "app:metrics-sidecar",
            "credential-metrics",
            ApplicationKind::Sidecar,
            [scopes::RUNS_READ, scopes::WORKSPACE_ACTIVITY_READ]
                .map(|scope| ApiScope::new(scope).unwrap()),
            ["primary".into()],
            std::iter::empty(),
        )
        .expect("sidecar grant"),
        RequestId::new("metrics-sidecar").expect("request id"),
    );
    let totals = api
        .get_activity_statistics(&supervisor, workspace)
        .await
        .expect("workspace statistics");
    assert_eq!(totals.session_count, 2);
    assert_eq!(totals.run_count, 2);
    assert_eq!(totals.timed_run_count, 2);
    let invalid = ActivityStatisticsRequest {
        source_run_id: Some(String::new()),
    };
    assert_eq!(
        api.get_activity_statistics(&supervisor, invalid)
            .await
            .expect_err("empty IDs do not become workspace scope")
            .reason,
        ApiErrorReason::InvalidArgument
    );
}
