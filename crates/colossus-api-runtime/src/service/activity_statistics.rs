use super::{
    AdmissionLimitReached, RuntimeAgentRunApi, activity_runtime_error, capacity_error, missing_run,
};
use colossus_api::{
    ActivityStatistics, ActivityStatisticsRequest, ApiError, ApiErrorReason, ApiResult,
    CallerContext, TokenUsage, scopes,
};

impl RuntimeAgentRunApi {
    pub(super) fn activity_statistics(
        &self,
        caller: &CallerContext,
        request: ActivityStatisticsRequest,
    ) -> ApiResult<ActivityStatistics> {
        caller.require_scope(scopes::RUNS_READ)?;
        request
            .validate()
            .map_err(|error| error.with_correlation_id(caller.request_id().clone()))?;
        let _permit = self
            .lists
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        let session = match request.source_run_id.as_deref() {
            Some(run_id) => {
                let visible_caller = self.visible_run_caller(caller, run_id)?;
                let run = self
                    .repository
                    .get_run(&visible_caller, run_id)?
                    .ok_or_else(|| missing_run(caller))?;
                if !self.session_history_visible(caller, &run.session_id)? {
                    return Err(missing_run(caller));
                }
                Some(run.session_id)
            }
            None if caller.can_read_workspace_activity() => None,
            None => {
                return Err(ApiError::permission_denied(
                    ApiErrorReason::ScopeDenied,
                    "workspace activity statistics require the supervised local workspace grant",
                )
                .with_correlation_id(caller.request_id().clone()));
            }
        };
        let (statistics, through, head) = self
            .runtime
            .activity_statistics(session.as_deref())
            .map_err(|error| activity_runtime_error(caller, error))?;
        if let (Some(run_id), Some(session_id)) = (request.source_run_id.as_deref(), session) {
            // Sharing can be revoked during projection catch-up.
            self.visible_run_caller(caller, run_id)?;
            if !self.session_history_visible(caller, &session_id)? {
                return Err(missing_run(caller));
            }
        }
        Ok(ActivityStatistics {
            session_count: statistics.session_count,
            run_count: statistics.run_count,
            usage_run_count: statistics.usage_run_count,
            usage_report_count: statistics.usage_report_count,
            usage: statistics.usage.map(|usage| TokenUsage {
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                total_tokens: usage.total_tokens,
                cached_input_tokens: usage.cached_input_tokens,
                reasoning_tokens: usage.reasoning_tokens,
            }),
            timed_run_count: statistics.timed_run_count,
            run_time_ms: statistics.run_time_ms,
            caught_up: through >= head,
        })
    }
}
