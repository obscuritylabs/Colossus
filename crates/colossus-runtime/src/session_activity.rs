use super::*;
use colossus_projection::{
    ACTIVITY_STATISTICS_PROJECTION, ProjectedActivityStatistics, SESSION_ACTIVITY_PROJECTION,
};

impl Runtime {
    /// Bring the activity feed forward without waiting for other read models.
    pub fn drain_session_activity_projection(&self) -> Result<(), RuntimeError> {
        self.projections
            .drain_selected(256, 16, |name| name == SESSION_ACTIVITY_PROJECTION)?;
        Ok(())
    }

    /// Read one bounded newest-first page from the rebuildable session activity projection.
    pub fn session_activity_page(
        &self,
        session_id: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<ProjectedSessionActivityPage, RuntimeError> {
        self.session_activity
            .list_page(session_id, after_key, limit)
            .map_err(Into::into)
    }

    /// Read bounded, canonical run accounting and the two coverage positions.
    pub fn activity_statistics(
        &self,
        session_id: Option<&str>,
    ) -> Result<(ProjectedActivityStatistics, u64, u64), RuntimeError> {
        self.projections
            .drain_selected(256, 4, |name| name == ACTIVITY_STATISTICS_PROJECTION)?;
        self.projections
            .read_without_reset(|| {
                let (totals, through) = self.session_activity.statistics(session_id)?;
                let (head, _) = self.journal.head()?;
                Ok((totals, through, head))
            })
            .map_err(Into::into)
    }
}
