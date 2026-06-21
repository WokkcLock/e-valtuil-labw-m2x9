use serde_json::Value;
use tracing::trace;

fn main() {

    tracing_subscriber::fmt()
        .with_env_filter("json_test1=trace")
        .init();

    let value: Value = serde_json::json!({
                "name": "alice",
                "age": 30
    });

    // to_string_pretty 格式化输出
    trace!("{}", serde_json::to_string_pretty(&value).unwrap());
}
