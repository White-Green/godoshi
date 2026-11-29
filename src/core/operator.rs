use crate::core::project::{Project, ProjectId, ProjectName, ProjectStore};
use crate::core::user::UserId;

#[derive(Debug, thiserror::Error)]
pub enum CreateProjectError<E> {
    #[error("A project with this name already exists")]
    AlreadyExists,
    #[error(transparent)]
    Backend(#[from] E),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetProjectAdminResult {
    Ok,
    NotFound,
}

impl SetProjectAdminResult {
    pub fn is_ok(self) -> bool {
        matches!(self, SetProjectAdminResult::Ok)
    }

    pub fn is_not_found(self) -> bool {
        matches!(self, SetProjectAdminResult::NotFound)
    }
}

/// Site operations, separate from the permissions of any project member.
pub trait OperatorStore: ProjectStore {
    fn all_projects(&self) -> impl Future<Output = Result<Vec<Project>, Self::Error>> + Send;
    fn project_by_id(&self, id: ProjectId) -> impl Future<Output = Result<Option<Project>, Self::Error>> + Send;
    fn create_project(&self, name: ProjectName) -> impl Future<Output = Result<Project, CreateProjectError<Self::Error>>> + Send;
    fn set_project_admin(
        &self,
        project: ProjectId,
        user: UserId,
        admin: bool,
    ) -> impl Future<Output = Result<SetProjectAdminResult, Self::Error>> + Send;
}
