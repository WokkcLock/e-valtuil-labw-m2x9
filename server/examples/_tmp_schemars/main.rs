use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct TestState {
    #[serde(default)]
    pub source_language: String,
    #[serde(default)]
    pub genre: String,
    #[serde(default)]
    pub characters: Vec<String>,
}

fn main() {
    let schema = schemars::schema_for!(TestState);
    println!("=== schema_for!(TestState) ===");
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());

    let camel = r#"{"sourceLanguage":"Japanese","genre":"fantasy","characters":["alice"]}"#;
    let snake = r#"{"source_language":"Japanese","genre":"fantasy","characters":["alice"]}"#;

    let p1: TestState = serde_json::from_str(camel).unwrap_or_default();
    println!("\n=== from camelCase ===");
    println!("source_language='{}' genre='{}' characters={:?}", p1.source_language, p1.genre, p1.characters);

    let p2: TestState = serde_json::from_str(snake).unwrap_or_default();
    println!("=== from snake_case ===");
    println!("source_language='{}' genre='{}' characters={:?}", p2.source_language, p2.genre, p2.characters);
}
