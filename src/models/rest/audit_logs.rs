use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ListAuditLogsQuery {
    pub limit: Option<u32>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub user_id: Option<String>,
    pub action_type: Option<u32>,
}
