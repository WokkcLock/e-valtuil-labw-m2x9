use crate::entities::chapters as OrmChapter;
use anyhow::{Result, anyhow};
use async_stream::stream;
use futures::Stream;
use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
};

struct BootStrapNode {
    db: DatabaseConnection,
}

impl BootStrapNode {
    async fn sampling_chapter(
        &self,
        novel_id: &str,
    ) -> Result<impl Stream<Item = Result<String>>> {
        let chapter_ids: Vec<String> = OrmChapter::Entity::find()
            .filter(OrmChapter::Column::NovelId.eq(novel_id))
            .select_only()
            .column(OrmChapter::Column::Id)
            .order_by_asc(OrmChapter::Column::ChapterIdx)
            .into_tuple::<(String,)>()
            .all(&self.db)
            .await?
            .into_iter()
            .map(|item| item.0)
            .collect();

        Ok(stream! {
            // 默认的for 就是into_iter()
            for i in 0..chapter_ids.len() {
                if i > 2 && i != chapter_ids.len() - 1 && i % 3 != 2 {
                    // 前3章取, 后面每三章取一章 0, 1, 2, 5, 8...
                    // 尾章必取
                    continue;
                }
                let select_result = OrmChapter::Entity::find()
                    .filter(OrmChapter::Column::Id.eq(&chapter_ids[i]))
                    .select_only()
                    .column(OrmChapter::Column::NormalizedText)
                    .into_tuple::<(String,)>()
                    .one(&self.db)
                    .await;
                match select_result {
                    Ok(opt_tup) => {
                        if let Some(tup) = opt_tup {
                            yield Ok(tup.0);
                        } else {
                            continue;
                        }
                    },
                    Err(db_err) => {
                        // 保留错误信息栈
                        let anyhow_err = anyhow::Error::from(db_err);
                        yield Err(anyhow_err);
                    },
                } 
                    
            }
        })
    }
    
    async fn do_bootstrap (&self) {
        
    }
}
