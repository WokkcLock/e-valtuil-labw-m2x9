use crate::error::AppResult;
use sea_orm::DatabaseConnection;

pub struct AgentContextBuilder<'a> {
    system_prompt: &'a str,
    src_language: &'a str,
    dst_language: &'a str,
    glossary_prompt: Option<&'a Vec<String>>,
    history_translations: Vec<(String, String)>,
    current_section: Option<String>,
}

impl<'a> AgentContextBuilder<'a> {
    pub fn new(system_prompt: &'a str, src_language: &'a str, dst_language: &'a str) -> Self {
        Self {
            system_prompt,
            src_language,
            dst_language,
            glossary_prompt: None,
            history_translations: Vec::new(),
            current_section: None,
        }
    }

    pub fn glossary(mut self, glossary: &'a Vec<String>) -> Self {
        self.glossary_prompt = Some(glossary);
        self
    }

    pub fn history_translations(mut self, history: Vec<(String, String)>) -> Self {
        self.history_translations = history;
        self
    }

    pub fn current_section(mut self, section: String) -> Self {
        self.current_section = Some(section);
        self
    }

    pub fn build(self) -> AgentContext<'a> {
        AgentContext { inner: self }
    }
}

pub struct AgentContext<'a> {
    inner: AgentContextBuilder<'a>,
}

impl<'a> AgentContext<'a> {
    /// 将 system_prompt、glossary、历史翻译、当前待译段落拼成完整提示词
    pub fn build_full_prompt(&self) -> String {
        let mut parts = Vec::new();

        // 1. 系统提示词
        parts.push(self.inner.system_prompt.to_string());

        // 2. 术语表
        if let Some(glossary) = &self.inner.glossary_prompt {
            if !glossary.is_empty() {
                let glossary_section = format!(
                    "\n\nGlossary:\n{}",
                    glossary
                        .iter()
                        .enumerate()
                        .map(|(i, entry)| format!("{}. {}", i + 1, entry))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
                parts.push(glossary_section);
            }
        }

        // 3. 历史翻译上下文
        if !self.inner.history_translations.is_empty() {
            let history_section = format!(
                "\n\nPrevious translations for context:\n{}",
                self.inner
                    .history_translations
                    .iter()
                    .map(|(src, dst)| format!("Source: {}\nTranslation: {}", src, dst))
                    .collect::<Vec<_>>()
                    .join("\n\n")
            );
            parts.push(history_section);
        }

        // 4. 当前待翻译段落
        if let Some(section) = &self.inner.current_section {
            parts.push(format!(
                "\n\nTranslate the following text from {} to {}:\n\n{}",
                self.inner.src_language, self.inner.dst_language, section
            ));
        }

        parts.join("")
    }
}


