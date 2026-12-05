use super::*;
use crate::storage::ConnectionLease;
use colossus_cloud_protocol::{
    CODE_MODE_CAPABILITY, RESOURCE_CAPABILITY, ResourceOperation, ResourceReply,
};

fn now() -> u64 {
    time::OffsetDateTime::now_utc().unix_timestamp() as u64
}
fn capabilities() -> Vec<String> {
    vec![CODE_MODE_CAPABILITY.into(), RESOURCE_CAPABILITY.into()]
}
fn profile(role: &str) -> ToolInterfaceProfile {
    ToolInterfaceProfile {
        role: role.into(),
        default_interface: ToolInterface::Direct,
        allowed_interfaces: vec![ToolInterface::Direct, ToolInterface::CodeOnly],
        unavailable_reason: None,
    }
}

async fn connect(
    repo: &CloudRepository,
    node: &CloudNode,
    owner: &str,
    capabilities: Vec<String>,
) -> ConnectionLease {
    let store = repo.storage();
    let mut lease = store
        .claim_lease(&node.project_id, &node.node_id, owner, now(), 30)
        .await
        .unwrap();
    store
        .publish_lease_capabilities(&lease, capabilities.clone(), now())
        .await
        .unwrap();
    lease.capabilities = capabilities;
    store.resource_connect(&lease, true).await.unwrap();
    lease
}

async fn answer_context(repo: &CloudRepository, lease: &ConnectionLease, role: &str) {
    let store = repo.storage();
    let query = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(query) = store.resource_take(lease, now()).await.unwrap().pop() {
                break query;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(query.operation, ResourceOperation::Context));
    let reply = ResourceReply::Result {
        value: serde_json::json!({
            "capabilities": capabilities(),
            "tool_interface_profiles": [profile(role)],
        }),
    };
    store
        .resource_complete(lease, &query.request_id, reply, now())
        .await
        .unwrap();
}

#[test]
fn direct_snapshots_use_the_released_strict_shape_and_non_direct_round_trips() {
    let mut current = snapshot();
    let legacy = serde_json::to_value(&current).unwrap();
    assert!(legacy["run"].get("tool_interface").is_none());
    assert_eq!(
        serde_json::from_value::<GetRunResponse>(legacy).unwrap(),
        current
    );
    for interface in [ToolInterface::Hybrid, ToolInterface::CodeOnly] {
        current.run.tool_interface = interface;
        let encoded = serde_json::to_value(&current).unwrap();
        assert_eq!(encoded["run"]["tool_interface"], interface.as_str());
        assert_eq!(
            serde_json::from_value::<GetRunResponse>(encoded).unwrap(),
            current
        );
    }
}

#[tokio::test]
async fn an_old_fleet_peer_cannot_admit_an_explicit_direct_or_code_request() {
    let (repo, caller, node) = fixture().await;
    let _lease = connect(&repo, &node, "old-peer", vec![RESOURCE_CAPABILITY.into()]).await;
    for interface in [ToolInterface::Direct, ToolInterface::CodeOnly] {
        let mut proposed = request();
        proposed.tool_interface = Some(interface);
        assert!(matches!(
            repo.create_thread(&caller, &node.node_id, None, proposed)
                .await,
            Err(CloudError::Conflict)
        ));
    }
    assert!(repo.list_tasks(&caller, None, 10).await.unwrap().is_empty());
    assert!(
        repo.create_task(&caller, &node.node_id, request())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn fleet_research_checks_its_execution_role_and_settles_a_queued_downgrade() {
    let (repo, caller, node) = fixture().await;
    let lease = connect(&repo, &node, "current", capabilities()).await;
    let mut proposed = request();
    proposed.mode = RunMode::Research;
    proposed.tool_interface = Some(ToolInterface::CodeOnly);
    let (rejected, ()) = tokio::join!(
        repo.create_task(&caller, &node.node_id, proposed.clone()),
        answer_context(&repo, &lease, "primary")
    );
    assert!(matches!(rejected, Err(CloudError::Conflict)));
    let (admitted, ()) = tokio::join!(
        repo.create_task(&caller, &node.node_id, proposed.clone()),
        answer_context(&repo, &lease, "research_worker")
    );
    let task = admitted.unwrap();
    repo.storage().release_lease(&lease).await.unwrap();
    let replacement = connect(&repo, &node, "older-replacement", vec![]).await;
    let owner = repo.with_lease(replacement);
    let queued = owner
        .commands(&node, None, 10)
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        !owner
            .prepare_fleet_dispatch(&node, &queued, &[])
            .await
            .unwrap()
    );
    let error = repo
        .get_task(&caller, &task.task_id)
        .await
        .unwrap()
        .dispatch_error
        .unwrap();
    assert_eq!(error.code, ApiErrorCode::FailedPrecondition);
    // Idempotent recovery can return a previously accepted identity while this peer is unavailable.
    assert_eq!(
        repo.create_task(&caller, &node.node_id, proposed)
            .await
            .unwrap()
            .task_id,
        task.task_id
    );
}

#[tokio::test]
async fn fleet_lost_receipt_is_unknown_after_an_incompatible_reconnection() {
    let (repo, caller, node) = fixture().await;
    let lease = connect(&repo, &node, "first", capabilities()).await;
    let mut proposed = request();
    proposed.tool_interface = Some(ToolInterface::CodeOnly);
    let (accepted, ()) = tokio::join!(
        repo.create_task(&caller, &node.node_id, proposed),
        answer_context(&repo, &lease, "primary")
    );
    let task = accepted.unwrap();
    let first = repo.with_lease(lease.clone());
    let queued = first
        .commands(&node, None, 10)
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        first
            .prepare_fleet_dispatch(&node, &queued, &[profile("primary")])
            .await
            .unwrap()
    );
    repo.storage().release_lease(&lease).await.unwrap();
    let replacement = connect(&repo, &node, "replacement", capabilities()).await;
    let next = repo.with_lease(replacement);
    let queued = next.commands(&node, None, 10).await.unwrap().pop().unwrap();
    assert!(
        !next
            .prepare_fleet_dispatch(&node, &queued, &[profile("research_worker")])
            .await
            .unwrap()
    );
    let failure = repo
        .get_task(&caller, &task.task_id)
        .await
        .unwrap()
        .dispatch_error
        .unwrap();
    assert_eq!(failure.code, ApiErrorCode::OutcomeUnknown);
    assert!(!failure.retryable);
}
