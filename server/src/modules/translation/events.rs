use serde::Serialize;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind")]
pub enum TranslationEventKind {
    SectionCompleted { section_id: String, chapter_id: String },
    TitleCompleted { chapter_id: String },
    JobProgress { job_id: String, done: i64, total: i64 },
    JobCompleted { job_id: String, status: String },
}

#[derive(Debug, Clone)]
pub struct TranslationEvent {
    pub novel_id: String,
    pub kind: TranslationEventKind,
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<TranslationEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _rx) = broadcast::channel(capacity);
        Self { tx }
    }

    pub fn publish(&self, event: TranslationEvent) {
        if let Err(e) = self.tx.send(event) {
            tracing::warn!("event publish failed (no receivers or full): {}", e);
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TranslationEvent> {
        self.tx.subscribe()
    }
}
