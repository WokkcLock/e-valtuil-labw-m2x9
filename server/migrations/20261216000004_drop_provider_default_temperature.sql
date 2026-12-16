-- user_llm_providers：采样温度改由流水线参数决定（BootstrapQaParams / JsonlWindowParams 的 temperature），
-- provider 只管连接、鉴权、模型与并发，不再携带 default_temperature。
ALTER TABLE user_llm_providers DROP COLUMN default_temperature;
