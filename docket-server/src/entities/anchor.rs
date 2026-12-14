use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq)]
#[sea_orm(table_name = "anchors")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub rid: i64,
    #[sea_orm(primary_key, auto_increment = false)]
    pub repo: String,
    pub sha: String,
    pub at: String,
    pub cites: serde_json::Value,
    pub checked_at: Option<String>,
    pub checked_head: Option<String>,
    pub drift: Option<serde_json::Value>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
