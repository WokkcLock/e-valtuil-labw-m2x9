use crate::entities::chapters as OrmChapter;
use crate::error::AppResult;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};

/// 逐章编排器
pub struct Orchestrator {
    db: DatabaseConnection,
}

impl Orchestrator {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// 逐章翻译主循环
    pub async fn run_chapter_loop(&self, novel_id: &str) -> AppResult<()> {
        let _chapters = self.load_chapters_in_order(novel_id).await?;
        todo!("run_chapter_loop: 逐章串行处理")
    }

    async fn load_chapters_in_order(
        &self,
        novel_id: &str,
    ) -> AppResult<Vec<crate::entities::chapters::Model>> {
        let chapters = OrmChapter::Entity::find()
            .filter(OrmChapter::Column::NovelId.eq(novel_id))
            .order_by_asc(OrmChapter::Column::Id)
            .all(&self.db)
            .await?;
        Ok(chapters)
    }
}
