use super::*;
use crate::global_settings::network::ConnectionAvailabilities;
use colossus_cloud::CloudNode;
use colossus_cloud_postgres::ChatLease;
use colossus_cloud_protocol::{ResourceOperation, ResourceReply};
use colossus_sdk::{CreateRunRequest, RunMode, ToolInterface, ToolInterfaceProfile};
use std::{result::Result, sync::atomic::Ordering, time::Duration};

const RESEARCH_EXECUTION_ROLE: &str = "research_worker";

enum Placement {
    OnDemand,
    Local(Arc<LiveRuntime>),
    Remote(ChatLease),
    Unverified,
}

pub(super) fn advertises_code(profiles: &[ToolInterfaceProfile]) -> bool {
    profiles.iter().any(|profile| {
        profile
            .allowed_interfaces
            .iter()
            .any(|interface| *interface != ToolInterface::Direct)
    })
}

pub(super) fn tool_interface_role(request: &CreateRunRequest) -> &str {
    if request.mode == RunMode::Research {
        RESEARCH_EXECUTION_ROLE
    } else {
        super::admission::requested_role(request)
    }
}

fn remote_supports(
    profiles: &[ToolInterfaceProfile],
    role: &str,
    interface: ToolInterface,
    uses_default: bool,
) -> bool {
    profiles.iter().any(|profile| {
        profile.role == role
            && profile.allowed_interfaces.contains(&interface)
            && (!uses_default || profile.default_interface == interface)
    })
}

impl HostedExecution {
    async fn placement(&self, caller: &CloudCaller) -> Result<Placement, CloudError> {
        if self.closing.load(Ordering::SeqCst) {
            return Ok(Placement::Unverified);
        }
        let identity = ChatRuntime::identity_for(caller.project_id(), caller.subject())
            .map_err(|_| CloudError::InvalidArgument)?;
        let live = self.live.lock().await.get(&identity).cloned();
        if live.as_ref().is_some_and(|live| *live.shutdown.borrow()) {
            return Ok(Placement::Unverified);
        }
        let Some(shared) = &self.shared else {
            return Ok(live.map_or(Placement::OnDemand, Placement::Local));
        };
        let sql = shared.sql.clone();
        let lease = tokio::task::spawn_blocking(move || sql.read_lease(&identity))
            .await
            .map_err(|_| CloudError::Storage)?;
        match (live, lease) {
            (None, Err(CloudError::NotFound)) => Ok(Placement::OnDemand),
            (Some(live), Ok(lease))
                if live.lease.as_ref().is_some_and(|owned| {
                    owned.owner_id == lease.owner_id && owned.generation == lease.generation
                }) =>
            {
                Ok(Placement::Local(live))
            }
            (_, Ok(lease))
                if lease.project_id == caller.project_id() && lease.user_id == caller.subject() =>
            {
                Ok(Placement::Remote(lease))
            }
            (Some(_), Err(CloudError::NotFound)) | (_, Ok(_)) => Ok(Placement::Unverified),
            (_, Err(error)) => Err(error),
        }
    }

    async fn evaluator_ready_for(&self, placement: &Placement) -> bool {
        match placement {
            Placement::Local(live) => live.code_mode_ready().await.unwrap_or(false),
            Placement::OnDemand => {
                if let Some(evaluator) = &self.evaluator {
                    evaluator.ready().await
                } else {
                    false
                }
            }
            Placement::Remote(_) | Placement::Unverified => false,
        }
    }

    /// A different replica must answer through its current worker connection.
    /// A previous release has no profile proof and never receives an override.
    async fn remote_profiles(
        &self,
        caller: &CloudCaller,
        lease: &ChatLease,
    ) -> Option<Vec<ToolInterfaceProfile>> {
        let store = self.repo.storage();
        let sql = self.shared.as_ref()?.sql.clone();
        let owner = lease.clone();
        let node = format!("chat-{}", lease.namespace);
        tokio::time::timeout(Duration::from_secs(3), async {
            let connection = store
                .read_lease(caller.project_id(), &node, now())
                .await
                .ok()?;
            let id = store
                .resource_submit(caller, &connection, ResourceOperation::Context, now())
                .await
                .ok()?;
            let reply = loop {
                if let Some(reply) = store.resource_read(caller, &id).await.ok()? {
                    break reply;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            };
            let ResourceReply::Result { mut value } = reply else {
                return None;
            };
            store.verify_lease(&connection, now()).await.ok()?;
            tokio::task::spawn_blocking(move || sql.verify_lease(&owner))
                .await
                .ok()?
                .ok()?;
            serde_json::from_value(value.get_mut("tool_interface_profiles")?.take()).ok()
        })
        .await
        .ok()
        .flatten()
    }

    pub(super) async fn visible_tool_interfaces(
        &self,
        caller: &CloudCaller,
        configuration: &ChatProjectConfig,
        availability: &ConnectionAvailabilities,
    ) -> Vec<ToolInterfaceProfile> {
        let placement = self
            .placement(caller)
            .await
            .unwrap_or(Placement::Unverified);
        let local_ready = caller.require(CloudPermission::Execute).is_ok()
            && self.evaluator_ready_for(&placement).await;
        let mut profiles = tool_interfaces(
            configuration
                .runtime
                .models
                .roles
                .keys()
                .filter(|role| {
                    availability
                        .roles
                        .get(*role)
                        .is_some_and(|entry| entry.enabled)
                })
                .map(String::as_str),
            &configuration.runtime.agent.allowed_tool_interfaces,
            |role| configuration.runtime.agent.tool_interface_for(role, None),
            local_ready || matches!(&placement, Placement::Remote(_)),
        );
        if let Placement::Remote(lease) = placement {
            let reported = self
                .remote_profiles(caller, &lease)
                .await
                .unwrap_or_default();
            for profile in &mut profiles {
                let peer = reported.iter().find(|peer| peer.role == profile.role);
                profile.allowed_interfaces.retain(|interface| {
                    peer.is_some_and(|peer| peer.allowed_interfaces.contains(interface))
                        && (caller.require(CloudPermission::Execute).is_ok()
                            || *interface == ToolInterface::Direct)
                });
                profile.unavailable_reason = unavailable_reason(&profile.allowed_interfaces);
            }
        } else if matches!(placement, Placement::Unverified) {
            for profile in &mut profiles {
                profile.allowed_interfaces.clear();
                profile.unavailable_reason = unavailable_reason(&profile.allowed_interfaces);
            }
        }
        profiles
    }

    pub(super) async fn require_tool_interface(
        &self,
        caller: &CloudCaller,
        configuration: &ChatProjectConfig,
        request: &CreateRunRequest,
    ) -> Result<(), CloudError> {
        let role = tool_interface_role(request);
        let interface = configuration
            .runtime
            .agent
            .tool_interface_for(role, request.tool_interface);
        if !configuration
            .runtime
            .agent
            .allowed_tool_interfaces
            .contains(&interface)
        {
            return Err(CloudError::PermissionDenied);
        }
        if request.tool_interface.is_none() && interface == ToolInterface::Direct {
            return Ok(());
        }
        let placement = self.placement(caller).await?;
        let supported = if let Placement::Remote(lease) = &placement {
            self.remote_profiles(caller, lease)
                .await
                .is_some_and(|profiles| {
                    remote_supports(&profiles, role, interface, request.tool_interface.is_none())
                })
        } else {
            !matches!(placement, Placement::Unverified)
                && (interface == ToolInterface::Direct
                    || self.evaluator_ready_for(&placement).await)
        };
        if !supported {
            return Err(CloudError::Conflict);
        }
        Ok(())
    }
}

impl LiveRuntime {
    pub(super) async fn verify_tool_placement(&self) -> Result<(), CloudError> {
        if let Some(fence) = self.execution_fence.clone() {
            tokio::time::timeout(
                Duration::from_secs(3),
                tokio::task::spawn_blocking(move || fence.verify()),
            )
            .await
            .map_err(|_| CloudError::Storage)?
            .map_err(|_| CloudError::Storage)?
            .map_err(|_| CloudError::Conflict)?;
        }
        Ok(())
    }

    pub(super) async fn code_mode_ready(&self) -> Result<bool, CloudError> {
        if !self.runtime.runtime().code_mode_available() {
            return Ok(false);
        }
        let Some(evaluator) = &self.evaluator else {
            return Ok(false);
        };
        evaluator.ready().await.map_err(|_| CloudError::Conflict)
    }

    pub(super) fn tool_interface_profiles(
        &self,
        node: &CloudNode,
        code_ready: bool,
    ) -> Vec<ToolInterfaceProfile> {
        let runtime = self.runtime.runtime();
        // Research can resolve the internal worker through Primary even when it
        // is absent from the public node roles. An explicitly blocked role fails
        // this route check and cannot acquire a proof through Primary.
        let research_fallback = !node
            .roles
            .iter()
            .any(|role| role == RESEARCH_EXECUTION_ROLE)
            && runtime
                .model_route_with_options(RESEARCH_EXECUTION_ROLE, &Default::default())
                .is_ok();
        tool_interfaces(
            node.roles
                .iter()
                .map(String::as_str)
                .chain(research_fallback.then_some(RESEARCH_EXECUTION_ROLE)),
            runtime.allowed_tool_interfaces(),
            |role| runtime.resolve_tool_interface(role, None),
            code_ready,
        )
    }

    pub(super) fn requests_code(&self, request: &CreateRunRequest) -> bool {
        self.runtime
            .runtime()
            .resolve_tool_interface(tool_interface_role(request), request.tool_interface)
            != ToolInterface::Direct
    }
}

fn tool_interfaces<'a>(
    roles: impl Iterator<Item = &'a str>,
    allowed: &[ToolInterface],
    default: impl Fn(&str) -> ToolInterface,
    code_ready: bool,
) -> Vec<ToolInterfaceProfile> {
    let allowed_interfaces: Vec<_> = allowed
        .iter()
        .copied()
        .filter(|interface| code_ready || *interface == ToolInterface::Direct)
        .collect();
    roles
        .map(|role| ToolInterfaceProfile {
            role: role.into(),
            default_interface: default(role),
            unavailable_reason: unavailable_reason(&allowed_interfaces),
            allowed_interfaces: allowed_interfaces.clone(),
        })
        .collect()
}

fn unavailable_reason(allowed: &[ToolInterface]) -> Option<String> {
    (!allowed
        .iter()
        .any(|interface| *interface != ToolInterface::Direct))
    .then(|| "Code evaluation is unavailable for this Hosted role or placement.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_research_proof_is_for_the_exact_role_and_effective_default() {
        let primary = ToolInterfaceProfile {
            role: "primary".into(),
            default_interface: ToolInterface::Direct,
            allowed_interfaces: ToolInterface::ALL.to_vec(),
            unavailable_reason: None,
        };
        let mut reported = vec![primary.clone()];
        assert!(!remote_supports(
            &reported,
            RESEARCH_EXECUTION_ROLE,
            ToolInterface::CodeOnly,
            true
        ));
        reported.push(ToolInterfaceProfile {
            role: RESEARCH_EXECUTION_ROLE.into(),
            ..primary
        });
        assert!(!remote_supports(
            &reported,
            RESEARCH_EXECUTION_ROLE,
            ToolInterface::CodeOnly,
            true
        ));
        assert!(remote_supports(
            &reported,
            RESEARCH_EXECUTION_ROLE,
            ToolInterface::CodeOnly,
            false
        ));
        reported[1].default_interface = ToolInterface::CodeOnly;
        assert!(remote_supports(
            &reported,
            RESEARCH_EXECUTION_ROLE,
            ToolInterface::CodeOnly,
            true
        ));
        reported[1].allowed_interfaces = vec![ToolInterface::Direct];
        assert!(!remote_supports(
            &reported,
            RESEARCH_EXECUTION_ROLE,
            ToolInterface::CodeOnly,
            true
        ));
    }
}
