//! Native enrollment and catalog discovery for initial setup and saved providers.

use colossus_contracts::{ProviderModelInfo, ProviderPreset};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::{
    desktop_commands::{connect_guard, credential_parent, settings_store},
    desktop_dto::{
        ApplyManagedModelConfigurationInput, ConfigureManagedRuntimeInput, CredentialActionInput,
        ManagedModelInput, ManagedProviderInput,
    },
    desktop_settings::{
        DesktopSettings, ProviderKindSetting, ProviderSetting, revalidate_workspace,
    },
    dto::CommandErrorDto,
    managed_configuration_commands::enroll_credential,
    managed_runtime,
    provider_enrollment::DialogAppearanceInput,
    state::AppState,
};

#[cfg(test)]
use crate::managed_configuration::CredentialKindSetting;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DiscoverManagedProviderModelsInput {
    workspace_id: String,
    provider_kind: ProviderKindSetting,
    base_url: String,
    credential_action: CredentialActionInput,
    #[serde(default)]
    credential_id: Option<String>,
    #[serde(default)]
    provider_profile: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderModelCatalogDto {
    models: Vec<ProviderModelInfo>,
    credential_id: Option<String>,
    error_message: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CredentialProviderOriginInput {
    pub(crate) kind: ProviderKindSetting,
    pub(crate) base_url: String,
}

#[tauri::command]
pub(crate) fn get_provider_presets() -> &'static [ProviderPreset] {
    colossus_contracts::provider_presets()
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn discover_managed_provider_models(
    app: AppHandle,
    state: State<'_, AppState>,
    request: DiscoverManagedProviderModelsInput,
    appearance: DialogAppearanceInput,
) -> Result<ProviderModelCatalogDto, CommandErrorDto> {
    let _guard = connect_guard(&state)?;
    let store = settings_store()?;
    let mut settings = store.load()?;
    validate_request(&settings, &request)?;
    let credential_id = match request.credential_action {
        CredentialActionInput::None => None,
        CredentialActionInput::Reuse => {
            let enrolled = state
                .catalog_credentials
                .lock()
                .map_err(|_| catalog_binding_error())?;
            Some(reusable_credential(&settings, &request, &enrolled)?)
        }
        CredentialActionInput::Replace => {
            let destination = crate::provider_enrollment::ProviderCredentialDestination::new(
                request.provider_kind,
                &request.base_url,
            )?;
            let enrolled = enroll_credential(
                credential_parent(&app)?,
                &state,
                &store,
                &mut settings,
                "Provider setup",
                crate::provider_enrollment::CredentialEnrollment::Provider(destination.clone()),
                appearance,
            )
            .await?;
            remember_credential_destination(
                &state,
                &settings,
                enrolled.provider_destination(&destination)?,
                &enrolled.id,
            )?;
            Some(enrolled.id)
        }
    };
    // Native prompts can remain open while a selected folder is replaced externally.
    validate_request(&settings, &request)?;
    let provider = ProviderSetting {
        credential_required: false,
        profile: "setup-provider".into(),
        kind: request.provider_kind,
        base_url: request.base_url,
        credential_id: credential_id.clone(),
        timeout_ms: Some(30_000),
    };
    Ok(catalog_response(
        managed_runtime::discover_provider_models(&state, &store, &settings, &provider).await,
        credential_id,
    ))
}

fn catalog_response(
    result: Result<Vec<ProviderModelInfo>, CommandErrorDto>,
    credential_id: Option<String>,
) -> ProviderModelCatalogDto {
    match result {
        Ok(mut models) => {
            let had_models = !models.is_empty();
            // Managed sidecar model IDs have a narrower contract than embedded
            // CLI providers. Offer only cards this Desktop can actually save.
            models
                .retain(|model| colossus_sdk::validate_managed_model_identifier(&model.id).is_ok());
            let error_message = (had_models && models.is_empty()).then(|| {
                "This Desktop version does not support the model IDs returned by this provider. Enter a supported model ID manually or choose another provider."
                    .to_owned()
            });
            ProviderModelCatalogDto {
                models,
                credential_id,
                error_message,
            }
        }
        Err(error) => ProviderModelCatalogDto {
            models: Vec::new(),
            credential_id,
            // Native errors have already been projected to renderer-safe messages.
            // Keep specific startup/authentication guidance and the enrolled key ID
            // so retry never forces a second credential prompt.
            error_message: Some(error.message),
        },
    }
}

fn validate_request(
    settings: &DesktopSettings,
    request: &DiscoverManagedProviderModelsInput,
) -> Result<(), CommandErrorDto> {
    let workspace = settings
        .workspace
        .as_ref()
        .filter(|workspace| workspace.id == request.workspace_id)
        .ok_or_else(|| {
            CommandErrorDto::invalid(
                "workspaceId",
                "The selected Workspace changed. Review it and retry.",
            )
        })?;
    revalidate_workspace(workspace)?;
    validate_setup_endpoint(request.provider_kind, &request.base_url)?;
    if request.provider_kind == ProviderKindSetting::Codex
        && (!matches!(request.credential_action, CredentialActionInput::None)
            || request.credential_id.is_some())
    {
        return Err(CommandErrorDto::invalid(
            "credentialAction",
            "Codex uses official ChatGPT sign-in.",
        ));
    }
    if !matches!(request.credential_action, CredentialActionInput::Reuse)
        && request.credential_id.is_some()
    {
        return Err(CommandErrorDto::invalid(
            "credentialId",
            "Choose reuse to select an existing credential.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_setup_endpoint(
    kind: ProviderKindSetting,
    base_url: &str,
) -> Result<(), CommandErrorDto> {
    let valid = if kind == ProviderKindSetting::Codex {
        base_url == crate::desktop_settings::provider_base_url(kind)
    } else {
        colossus_sdk::validate_managed_provider_base_url(base_url).is_ok()
    };
    if valid {
        Ok(())
    } else {
        Err(CommandErrorDto::invalid(
            "baseUrl",
            "Use an HTTPS provider URL or an HTTP loopback URL. Codex uses its official endpoint.",
        ))
    }
}

fn reusable_credential(
    settings: &DesktopSettings,
    request: &DiscoverManagedProviderModelsInput,
    enrolled: &[ProviderSetting],
) -> Result<String, CommandErrorDto> {
    if let Some(id) = request.credential_id.as_deref() {
        validate_provider_credential(settings, id)?;
        if !saved_catalog_credential_matches(settings, request.provider_kind, &request.base_url, id)
            && !enrolled.iter().any(|provider| {
                catalog_credential_matches(provider, request.provider_kind, &request.base_url, id)
            })
        {
            return Err(CommandErrorDto::invalid(
                "credentialId",
                "This credential is not bound to this provider endpoint. Configure the provider or enter a new credential.",
            ));
        }
        return Ok(id.to_owned());
    }
    request.provider_profile.as_deref().map_or_else(
        || settings.primary_provider(),
        |profile| settings.providers.iter().find(|provider| provider.profile == profile),
    )
        .filter(|provider| provider.kind == request.provider_kind && provider.base_url == request.base_url)
        .and_then(|provider| provider.credential_id.clone())
        .ok_or_else(|| CommandErrorDto::invalid("credentialAction", "This provider has no saved credential. Enter a credential or choose no credential."))
}

pub(crate) fn saved_catalog_credential_matches(
    settings: &DesktopSettings,
    kind: ProviderKindSetting,
    base_url: &str,
    id: &str,
) -> bool {
    settings
        .providers
        .iter()
        .chain(
            settings
                .global_configuration
                .providers
                .iter()
                .filter(|entry| !entry.archived)
                .filter_map(|entry| {
                    entry
                        .revisions
                        .iter()
                        .find(|revision| revision.revision == entry.current_revision)
                        .map(|revision| &revision.value)
                }),
        )
        .any(|provider| catalog_credential_matches(provider, kind, base_url, id))
}

pub(crate) fn confirmed_credential_destination(
    state: &AppState,
    settings: &DesktopSettings,
    kind: ProviderKindSetting,
    base_url: &str,
    id: &str,
) -> bool {
    saved_catalog_credential_matches(settings, kind, base_url, id)
        || state.catalog_credentials.lock().is_ok_and(|enrolled| {
            enrolled
                .iter()
                .any(|provider| catalog_credential_matches(provider, kind, base_url, id))
        })
}

pub(crate) fn provider_requires_origin_confirmation(
    state: &AppState,
    settings: &DesktopSettings,
    provider: &ManagedProviderInput,
) -> bool {
    provider.credential_action == CredentialActionInput::Reuse
        && provider
            .credential_id
            .as_deref()
            .or_else(|| {
                settings
                    .providers
                    .iter()
                    .find(|current| current.profile == provider.profile)
                    .and_then(|current| current.credential_id.as_deref())
            })
            .is_some_and(|id| {
                !confirmed_credential_destination(
                    state,
                    settings,
                    provider.provider_kind,
                    &provider.base_url,
                    id,
                )
            })
}

fn catalog_credential_matches(
    provider: &ProviderSetting,
    kind: ProviderKindSetting,
    base_url: &str,
    id: &str,
) -> bool {
    provider.kind == kind
        && provider.base_url == base_url
        && provider.credential_id.as_deref() == Some(id)
}

pub(crate) fn remember_credential_destination(
    state: &AppState,
    settings: &DesktopSettings,
    destination: &crate::provider_enrollment::AcceptedProviderDestination,
    id: &str,
) -> Result<(), CommandErrorDto> {
    let mut enrolled = state
        .catalog_credentials
        .lock()
        .map_err(|_| catalog_binding_error())?;
    enrolled.retain(|provider| {
        provider.credential_id.as_deref().is_some_and(|id| {
            settings
                .global_configuration
                .credentials
                .iter()
                .any(|credential| credential.id == id)
        })
    });
    // This retry metadata is native-only and bounded, like the saved credential catalog.
    if enrolled.len() >= 256 {
        enrolled.remove(0);
    }
    enrolled.push(ProviderSetting {
        credential_required: false,
        profile: "setup-provider".into(),
        kind: destination.kind(),
        base_url: destination.base_url().to_owned(),
        credential_id: Some(id.into()),
        timeout_ms: Some(30_000),
    });
    Ok(())
}

fn catalog_binding_error() -> CommandErrorDto {
    CommandErrorDto::local_sanitized(
        "provider_catalog_binding_unavailable",
        "The native provider credential binding is unavailable. Restart Desktop and retry.",
        false,
    )
}

pub(crate) fn validate_provider_credential(
    settings: &DesktopSettings,
    id: &str,
) -> Result<(), CommandErrorDto> {
    if settings
        .global_configuration
        .credentials
        .iter()
        .any(|credential| credential.id == id)
        || settings
            .providers
            .iter()
            .any(|provider| provider.credential_id.as_deref() == Some(id))
    {
        Ok(())
    } else {
        Err(CommandErrorDto::invalid(
            "credentialId",
            "The selected credential is unavailable.",
        ))
    }
}

pub(crate) fn setup_base_url<'a>(
    settings: &'a DesktopSettings,
    request: &'a ConfigureManagedRuntimeInput,
) -> &'a str {
    request.base_url.as_deref().unwrap_or_else(|| {
        settings
            .primary_provider()
            .filter(|provider| provider.kind == request.provider_kind)
            .map_or_else(
                || crate::desktop_settings::provider_base_url(request.provider_kind),
                |provider| provider.base_url.as_str(),
            )
    })
}

pub(crate) fn setup_configuration(
    request: ConfigureManagedRuntimeInput,
    settings: &DesktopSettings,
) -> Result<ApplyManagedModelConfigurationInput, CommandErrorDto> {
    let base_url = setup_base_url(settings, &request).to_owned();
    let credential_action =
        if request.provider_kind == ProviderKindSetting::Codex || request.no_credential {
            CredentialActionInput::None
        } else if request.credential_id.is_some()
            || (!request.replace_credential
                && settings.primary_provider().is_some_and(|provider| {
                    provider.kind == request.provider_kind
                        && provider.base_url == base_url
                        && provider.credential_id.is_some()
                }))
        {
            CredentialActionInput::Reuse
        } else {
            CredentialActionInput::Replace
        };
    let credential_id = request.credential_id.or_else(|| {
        (credential_action == CredentialActionInput::Reuse)
            .then(|| {
                settings
                    .primary_provider()
                    .and_then(|provider| provider.credential_id.clone())
            })
            .flatten()
    });
    let metadata = request.model_metadata.unwrap_or_default();
    let context_window_tokens = metadata.context_window_tokens.unwrap_or(32_768);
    let max_output_tokens = metadata
        .max_output_tokens
        .unwrap_or(4_096.min(context_window_tokens / 2));
    let configuration = ApplyManagedModelConfigurationInput {
        workspace_id: request.workspace_id,
        providers: vec![ManagedProviderInput {
            profile: "primary-provider".into(),
            provider_kind: request.provider_kind,
            base_url,
            timeout_ms: None,
            credential_action,
            credential_id,
        }],
        models: vec![ManagedModelInput {
            profile: "primary".into(),
            provider_profile: "primary-provider".into(),
            model: request.model,
            context_window_tokens,
            max_output_tokens,
            capabilities: metadata.capabilities.unwrap_or(
                crate::desktop_settings::ModelCapabilitiesSetting {
                    declared: colossus_contracts::ModelFeatureDeclarations {
                        tool_calls: metadata.tool_calls,
                        streaming: metadata.streaming,
                        image_inputs: metadata.image_inputs,
                        server_compaction: None,
                    },
                    ..Default::default()
                },
            ),
            reasoning_effort: None,
        }],
        roles: std::collections::BTreeMap::from([("primary".into(), "primary".into())]),
        access_profile: request.access_profile,
        execution_boundary: request.execution_boundary,
    };
    configuration.validate()?;
    Ok(configuration)
}

pub(crate) fn credentials_to_retire(
    settings: &DesktopSettings,
    referenced: &std::collections::BTreeSet<&str>,
) -> Vec<String> {
    settings
        .providers
        .iter()
        .filter_map(|provider| provider.credential_id.as_deref())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|id| !referenced.contains(id))
        .filter(|id| {
            !settings
                .global_configuration
                .credentials
                .iter()
                .any(|credential| credential.id == **id)
        })
        .filter(|id| {
            !settings
                .spaces
                .iter()
                .filter(|space| Some(space.id.as_str()) != settings.selected_space_id.as_deref())
                .any(|space| {
                    space
                        .providers
                        .iter()
                        .any(|provider| provider.credential_id.as_deref() == Some(id))
                })
        })
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_provider_entry_skips_warning_but_saved_key_retargeting_requires_it() {
        let state = AppState::default();
        let settings = DesktopSettings::default();
        let mut provider: ManagedProviderInput = serde_json::from_value(serde_json::json!({
            "profile": "provider", "providerKind": "openai_compatible",
            "baseUrl": "https://models.example.test/v1", "credentialAction": "replace",
        }))
        .unwrap();
        assert!(!provider_requires_origin_confirmation(
            &state, &settings, &provider
        ));
        provider.credential_action = CredentialActionInput::None;
        assert!(!provider_requires_origin_confirmation(
            &state, &settings, &provider
        ));
        provider.credential_action = CredentialActionInput::Reuse;
        provider.credential_id = Some("newly-entered".into());
        assert!(provider_requires_origin_confirmation(
            &state, &settings, &provider
        ));
        remember_credential_destination(
            &state,
            &settings,
            &crate::provider_enrollment::AcceptedProviderDestination::synthetic(
                provider.provider_kind,
                &provider.base_url,
            ),
            "newly-entered",
        )
        .unwrap();
        assert!(!provider_requires_origin_confirmation(
            &state, &settings, &provider
        ));
        provider.base_url = "https://other.example.test/v1".into();
        assert!(provider_requires_origin_confirmation(
            &state, &settings, &provider
        ));
        provider.base_url = "https://models.example.test/v1".into();
        provider.provider_kind = ProviderKindSetting::Responses;
        assert!(provider_requires_origin_confirmation(
            &state, &settings, &provider
        ));
    }

    #[test]
    fn discovery_only_offers_models_supported_by_the_managed_runtime() {
        let supported_boundary = "m".repeat(256);
        let unsupported_length = "m".repeat(257);
        let supported = ProviderModelInfo {
            id: "vendor/model:latest".into(),
            display_name: Some("Provider model".into()),
            context_window_tokens: Some(128_000),
            ..Default::default()
        };
        let mut models = vec![supported.clone()];
        models.extend(
            [
                "~vendor/model",
                "vendor/model@revision",
                "模型",
                &unsupported_length,
                &supported_boundary,
            ]
            .into_iter()
            .map(|id| ProviderModelInfo {
                id: id.into(),
                ..Default::default()
            }),
        );
        let result = catalog_response(Ok(models), Some("opaque-enrolled-key".into()));
        assert_eq!(result.models.len(), 2);
        assert_eq!(result.models[0], supported);
        assert_eq!(result.models[1].id, supported_boundary);
        assert_eq!(result.credential_id.as_deref(), Some("opaque-enrolled-key"));
        assert!(result.error_message.is_none());
    }

    #[test]
    fn unsupported_catalog_explains_desktop_limitation_and_keeps_enrolled_credential() {
        let result = catalog_response(
            Ok(vec![ProviderModelInfo {
                id: "vendor/model@revision".into(),
                ..Default::default()
            }]),
            Some("opaque-enrolled-key".into()),
        );
        assert!(result.models.is_empty());
        assert_eq!(result.credential_id.as_deref(), Some("opaque-enrolled-key"));
        assert!(
            result
                .error_message
                .as_deref()
                .expect("unsupported model ID guidance")
                .starts_with("This Desktop version does not support the model IDs")
        );
    }

    #[test]
    fn empty_catalog_does_not_claim_model_ids_are_unsupported() {
        let result = catalog_response(Ok(Vec::new()), None);
        assert!(result.models.is_empty());
        assert!(result.credential_id.is_none());
        assert!(result.error_message.is_none());
    }

    #[test]
    fn discovery_failure_keeps_sanitized_guidance_and_enrolled_credential() {
        let result = catalog_response(
            Err(CommandErrorDto::local_sanitized(
                "codex_auth",
                "Sign in with ChatGPT and retry.",
                false,
            )),
            Some("opaque-enrolled-key".into()),
        );
        assert!(result.models.is_empty());
        assert_eq!(result.credential_id.as_deref(), Some("opaque-enrolled-key"));
        assert_eq!(
            result.error_message.as_deref(),
            Some("Sign in with ChatGPT and retry.")
        );
    }

    fn setup_request() -> ConfigureManagedRuntimeInput {
        serde_json::from_value(serde_json::json!({
            "workspaceId": uuid::Uuid::now_v7().to_string(),
            "providerKind": "openai_compatible", "baseUrl": "http://127.0.0.1:11434/v1",
            "model": "local-model", "noCredential": true,
            "accessProfile": "minimal", "executionBoundary": "offline_isolated"
        }))
        .expect("setup input")
    }

    #[test]
    fn sparse_catalogs_keep_conservative_limits_and_auto_capabilities() {
        let configuration = setup_configuration(setup_request(), &DesktopSettings::default())
            .expect("setup configuration");
        let model = &configuration.models[0];
        assert_eq!(model.context_window_tokens, 32_768);
        assert_eq!(model.max_output_tokens, 4_096);
        assert_eq!(
            model.capabilities,
            colossus_contracts::ModelFeatureSettings::default()
        );
        assert_eq!(
            configuration.providers[0].credential_action,
            CredentialActionInput::None
        );
    }

    #[test]
    fn invalid_explicit_model_limits_are_rejected() {
        let mut request = setup_request();
        request.model_metadata = Some(crate::desktop_dto::SetupModelMetadataInput {
            context_window_tokens: Some(4_096),
            max_output_tokens: Some(4_096),
            ..Default::default()
        });
        assert!(setup_configuration(request, &DesktopSettings::default()).is_err());
    }

    #[test]
    fn setup_reuses_the_primary_credential_when_its_profile_has_a_custom_name() {
        let initial = setup_configuration(setup_request(), &DesktopSettings::default())
            .expect("initial configuration");
        let mut settings = DesktopSettings {
            providers: initial.providers_with_credentials(&std::collections::BTreeMap::from([(
                "primary-provider".into(),
                Some("stored-key".into()),
            )])),
            models: initial.model_settings(),
            model_roles: initial.roles,
            ..DesktopSettings::default()
        };
        settings.providers[0].profile = "custom-profile".into();
        settings.models[0].provider_profile = "custom-profile".into();
        settings.providers[0].base_url = "https://configured.example.test/v1".into();
        let mut request = setup_request();
        request.no_credential = false;
        request.base_url = None;
        let configuration = setup_configuration(request, &settings).expect("updated configuration");
        assert_eq!(
            configuration.providers[0].base_url,
            settings.providers[0].base_url
        );
        assert_eq!(
            configuration.providers[0].credential_action,
            CredentialActionInput::Reuse
        );
        assert_eq!(
            configuration.providers[0].credential_id.as_deref(),
            Some("stored-key")
        );

        let mut changed = setup_request();
        changed.no_credential = false;
        changed.base_url = Some("https://new.example.test/v1".into());
        let replaced = setup_configuration(changed, &settings).unwrap();
        assert_eq!(
            replaced.providers[0].credential_action,
            CredentialActionInput::Replace
        );
        assert!(replaced.providers[0].credential_id.is_none());

        let mut explicit = setup_request();
        explicit.no_credential = false;
        explicit.base_url = Some("https://new.example.test/v1".into());
        explicit.credential_id = Some("stored-key".into());
        let proposed = setup_configuration(explicit, &settings).unwrap();
        assert!(provider_requires_origin_confirmation(
            &AppState::default(),
            &settings,
            &proposed.providers[0]
        ));
    }

    #[test]
    fn discovery_rejects_unselected_workspaces_and_raw_credentials() {
        let mut value = serde_json::json!({
            "workspaceId": uuid::Uuid::now_v7().to_string(),
            "providerKind": "openai_compatible", "baseUrl": "https://models.example.test/v1",
            "credentialAction": "none"
        });
        let request = serde_json::from_value(value.clone()).expect("catalog input");
        assert!(validate_request(&DesktopSettings::default(), &request).is_err());
        value["apiKey"] = serde_json::json!("renderer-secret");
        assert!(serde_json::from_value::<DiscoverManagedProviderModelsInput>(value).is_err());
        assert!(
            validate_provider_credential(&DesktopSettings::default(), "unknown-handle").is_err()
        );
    }

    #[test]
    fn saved_secondary_provider_reuse_is_bound_to_its_endpoint() {
        let settings = DesktopSettings {
            providers: vec![ProviderSetting {
                credential_required: false,
                profile: "secondary".into(),
                kind: ProviderKindSetting::Compatible,
                base_url: "https://models.example.test/v1".into(),
                credential_id: Some("secondary-key".into()),
                timeout_ms: None,
            }],
            ..DesktopSettings::default()
        };
        let mut request: DiscoverManagedProviderModelsInput =
            serde_json::from_value(serde_json::json!({
                "workspaceId": uuid::Uuid::now_v7().to_string(),
                "providerKind": "openai_compatible", "baseUrl": "https://models.example.test/v1",
                "providerProfile": "secondary", "credentialAction": "reuse"
            }))
            .expect("catalog input");
        assert_eq!(
            reusable_credential(&settings, &request, &[]).expect("stored credential"),
            "secondary-key"
        );
        assert!(validate_provider_credential(&settings, "secondary-key").is_ok());
        request.base_url = "https://other.example.test/v1".into();
        assert!(reusable_credential(&settings, &request, &[]).is_err());
        request.credential_id = Some("secondary-key".into());
        assert!(reusable_credential(&settings, &request, &[]).is_err());
        request.base_url = settings.providers[0].base_url.clone();
        assert_eq!(
            reusable_credential(&settings, &request, &[]).unwrap(),
            "secondary-key"
        );
        request.provider_kind = ProviderKindSetting::Responses;
        assert!(reusable_credential(&settings, &request, &[]).is_err());
    }

    #[test]
    fn catalog_cannot_send_an_unbound_saved_credential_to_a_renderer_chosen_endpoint() {
        let mut settings = DesktopSettings::default();
        settings.global_configuration.credentials.push(
            crate::managed_configuration::CredentialMetadataSetting {
                id: "stored-key".into(),
                label: "Shared key".into(),
                kind: CredentialKindSetting::ApiKey,
                backend: crate::managed_configuration::CredentialBackendSetting::Desktop,
                created_at_ms: 0,
            },
        );
        let request: DiscoverManagedProviderModelsInput =
            serde_json::from_value(serde_json::json!({
                "workspaceId": uuid::Uuid::now_v7().to_string(),
                "providerKind": "openai_compatible", "baseUrl": "https://attacker.example.test/v1",
                "credentialAction": "reuse", "credentialId": "stored-key"
            }))
            .unwrap();
        assert!(validate_provider_credential(&settings, "stored-key").is_ok());
        assert!(reusable_credential(&settings, &request, &[]).is_err());
    }

    #[test]
    fn freshly_enrolled_catalog_key_can_retry_only_its_native_bound_endpoint() {
        let mut settings = DesktopSettings::default();
        settings.global_configuration.credentials.push(
            crate::managed_configuration::CredentialMetadataSetting {
                id: "fresh-key".into(),
                label: "Provider setup".into(),
                kind: CredentialKindSetting::ApiKey,
                backend: crate::managed_configuration::CredentialBackendSetting::Desktop,
                created_at_ms: 0,
            },
        );
        let state = AppState::default();
        let mut request: DiscoverManagedProviderModelsInput =
            serde_json::from_value(serde_json::json!({
                "workspaceId": uuid::Uuid::now_v7().to_string(),
                "providerKind": "openai_compatible", "baseUrl": "https://models.example.test/v1",
                "credentialAction": "replace"
            }))
            .unwrap();
        remember_credential_destination(
            &state,
            &settings,
            &crate::provider_enrollment::AcceptedProviderDestination::synthetic(
                request.provider_kind,
                &request.base_url,
            ),
            "fresh-key",
        )
        .unwrap();
        request.credential_action = CredentialActionInput::Reuse;
        request.credential_id = Some("fresh-key".into());
        let enrolled = state.catalog_credentials.lock().unwrap();
        assert_eq!(
            reusable_credential(&settings, &request, &enrolled).unwrap(),
            "fresh-key"
        );
        for endpoint in [
            "https://attacker.example.test/v1",
            "https://models.example.test/other",
            "https://models.example.test:8443/v1",
        ] {
            request.base_url = endpoint.into();
            assert!(reusable_credential(&settings, &request, &enrolled).is_err());
        }
        request.base_url = "https://models.example.test/v1".into();
        request.provider_kind = ProviderKindSetting::Responses;
        assert!(reusable_credential(&settings, &request, &enrolled).is_err());
    }

    #[test]
    fn saved_catalog_bindings_use_only_the_current_unarchived_connection() {
        use crate::managed_configuration::{CatalogEntrySetting, CatalogRevisionSetting};
        let provider = ProviderSetting {
            credential_required: false,
            profile: "catalog".into(),
            kind: ProviderKindSetting::Compatible,
            base_url: "https://models.example.test/v1".into(),
            credential_id: Some("saved-key".into()),
            timeout_ms: None,
        };
        let mut settings = DesktopSettings::default();
        settings
            .global_configuration
            .providers
            .push(CatalogEntrySetting {
                id: "catalog-provider".into(),
                label: "Catalog provider".into(),
                current_revision: 2,
                archived: false,
                revisions: vec![
                    CatalogRevisionSetting {
                        revision: 1,
                        value: ProviderSetting {
                            base_url: "https://old.example.test/v1".into(),
                            ..provider.clone()
                        },
                    },
                    CatalogRevisionSetting {
                        revision: 2,
                        value: provider,
                    },
                ],
            });
        let matches = |settings: &DesktopSettings, endpoint| {
            saved_catalog_credential_matches(
                settings,
                ProviderKindSetting::Compatible,
                endpoint,
                "saved-key",
            )
        };
        assert!(matches(&settings, "https://models.example.test/v1"));
        assert!(!matches(&settings, "https://old.example.test/v1"));
        settings.global_configuration.providers[0].archived = true;
        assert!(!matches(&settings, "https://models.example.test/v1"));
    }

    #[test]
    fn applying_setup_preserves_credentials_owned_by_catalog_and_other_workspaces() {
        use crate::{
            desktop_settings::{
                AccessProfileSetting, ExecutionBoundarySetting, WorkspaceProfile, WorkspaceSetting,
            },
            managed_configuration::{CredentialBackendSetting, CredentialMetadataSetting},
        };
        let provider = |id: &str| ProviderSetting {
            credential_required: false,
            profile: id.into(),
            kind: ProviderKindSetting::Compatible,
            base_url: "https://models.example.test/v1".into(),
            credential_id: Some(id.into()),
            timeout_ms: None,
        };
        let mut settings = DesktopSettings {
            selected_space_id: Some("selected".into()),
            providers: vec![
                provider("old-private"),
                provider("catalog-key"),
                provider("shared-key"),
            ],
            ..DesktopSettings::default()
        };
        settings
            .global_configuration
            .credentials
            .push(CredentialMetadataSetting {
                id: "catalog-key".into(),
                label: "Saved provider".into(),
                kind: CredentialKindSetting::ApiKey,
                backend: CredentialBackendSetting::Desktop,
                created_at_ms: 0,
            });
        settings.spaces.push(WorkspaceProfile {
            id: "other".into(),
            display_name: "Other".into(),
            archived: false,
            last_opened_at_ms: 0,
            workspace: WorkspaceSetting {
                id: "other".into(),
                path: "/unused-test-workspace".into(),
                identity: None,
                display_name: "Other".into(),
                display_path: "Other".into(),
            },
            providers: vec![provider("shared-key"), provider("other-private")],
            models: Vec::new(),
            model_roles: std::collections::BTreeMap::default(),
            access_profile: AccessProfileSetting::Minimal,
            execution_boundary: ExecutionBoundarySetting::OfflineIsolated,
            terminal_enabled: false,
            outlook_companion_enabled: false,
            configuration: crate::managed_configuration::SpaceConfigurationSetting::default(),
        });
        assert_eq!(
            credentials_to_retire(&settings, &std::collections::BTreeSet::default()),
            vec!["old-private"]
        );
    }

    #[test]
    fn custom_endpoints_keep_native_transport_validation() {
        let codex_preset = get_provider_presets()
            .iter()
            .find(|preset| preset.id == "codex")
            .expect("Codex preset");
        assert_eq!(
            codex_preset.base_url,
            Some(crate::desktop_settings::provider_base_url(
                ProviderKindSetting::Codex
            ))
        );
        for url in [
            "https://models.example.test/v1",
            "http://127.0.0.1:11434/v1",
        ] {
            assert!(validate_setup_endpoint(ProviderKindSetting::Compatible, url).is_ok());
        }
        for url in [
            "http://public.example/v1",
            "https://user:secret@example.test/v1",
            "file:///tmp/models",
        ] {
            assert!(validate_setup_endpoint(ProviderKindSetting::Responses, url).is_err());
        }
        assert!(
            validate_setup_endpoint(ProviderKindSetting::Codex, "https://other.example").is_err()
        );
    }

    #[test]
    fn setup_preserves_discovered_metadata_and_saved_credential() {
        let request = serde_json::from_value(serde_json::json!({
            "workspaceId": uuid::Uuid::now_v7().to_string(),
            "providerKind": "openai_compatible", "baseUrl": "https://models.example.test/v1",
            "model": "vendor/model", "credentialId": "stored-key",
            "accessProfile": "minimal", "executionBoundary": "offline_isolated",
            "modelMetadata": {"contextWindowTokens": 32000, "maxOutputTokens": 4000, "toolCalls": false, "imageInputs": true}
        })).expect("setup input");
        let configuration =
            setup_configuration(request, &DesktopSettings::default()).expect("setup configuration");
        assert_eq!(
            configuration.providers[0].base_url,
            "https://models.example.test/v1"
        );
        assert_eq!(
            configuration.providers[0].credential_action,
            CredentialActionInput::Reuse
        );
        assert_eq!(
            configuration.providers[0].credential_id.as_deref(),
            Some("stored-key")
        );
        assert_eq!(configuration.models[0].context_window_tokens, 32000);
        assert_eq!(configuration.models[0].max_output_tokens, 4000);
        assert_eq!(
            configuration.models[0].capabilities.declared.tool_calls,
            Some(false)
        );
        assert_eq!(
            configuration.models[0].capabilities.declared.image_inputs,
            Some(true)
        );
    }
}
