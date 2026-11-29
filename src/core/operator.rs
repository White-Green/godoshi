use crate::core::project::{Project, ProjectId, ProjectName, ProjectStore};
use crate::core::user::UserId;

/// Site operations, separate from the permissions of any project member.
pub trait OperatorStore: ProjectStore {
    fn all_projects(&self) -> impl Future<Output = Result<Vec<Project>, Self::Error>> + Send;
    fn project_by_id(&self, id: ProjectId) -> impl Future<Output = Result<Option<Project>, Self::Error>> + Send;
    /// Returns None if the name is already in use, including concurrent submissions.
    fn create_project(&self, name: ProjectName) -> impl Future<Output = Result<Option<Project>, Self::Error>> + Send;
    /// Changes only the ADMIN bit, preserving all other permissions atomically.
    fn set_project_admin(&self, project: ProjectId, user: UserId, admin: bool) -> impl Future<Output = Result<bool, Self::Error>> + Send;
}
