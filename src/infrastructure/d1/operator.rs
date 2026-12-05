use super::{D1Store, error};
use crate::core::operator::OperatorStore;
use crate::core::project::{Project, ProjectId, ProjectName};
use crate::core::user::UserId;

impl OperatorStore for D1Store {
    #[worker::send]
    async fn all_projects(&self) -> Result<Vec<Project>, Self::Error> {
        self.0
            .prepare("SELECT id, name FROM project ORDER BY name, id")
            .all()
            .await
            .map_err(error)?
            .results()
            .map_err(error)
    }

    #[worker::send]
    async fn project_by_id(&self, id: ProjectId) -> Result<Option<Project>, Self::Error> {
        worker::query!(&self.0, "SELECT id, name FROM project WHERE id = ?", id)
            .map_err(error)?
            .first(None)
            .await
            .map_err(error)
    }

    #[worker::send]
    async fn create_project(&self, name: ProjectName) -> Result<Option<Project>, Self::Error> {
        worker::query!(
            &self.0,
            "INSERT INTO project (name) VALUES (?) ON CONFLICT (name) DO NOTHING RETURNING id, name",
            name
        )
        .map_err(error)?
        .first(None)
        .await
        .map_err(error)
    }

    #[worker::send]
    async fn set_project_admin(&self, project: ProjectId, user: UserId, admin: bool) -> Result<bool, Self::Error> {
        worker::query!(
            &self.0,
            "UPDATE project_member SET permission_set = (permission_set & ~1) | ?
             WHERE project_id = ? AND user_id = ? RETURNING user_id",
            u8::from(admin),
            project,
            user
        )
        .map_err(error)?
        .first::<UserId>(Some("user_id"))
        .await
        .map(|id| id.is_some())
        .map_err(error)
    }
}
