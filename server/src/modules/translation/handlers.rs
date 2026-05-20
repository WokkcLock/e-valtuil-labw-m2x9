use axum::extract::State;
use axum::response::Response;

use crate::error::AppResult;
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;
use super::providers::openai_chat::OpenAIChatProvider;
use super::providers::openai_responses::OpenAIResponsesProvider;
use super::service::TranslationService;

pub async fn instant_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<InstantTranslationRequest>,
) -> AppResult<Response> {
    let api_mode = req.api_mode.as_deref().unwrap_or("chat");
    let timeout = state.config.openai_timeout_seconds;

    let result = if api_mode == "responses" {
        let provider = OpenAIResponsesProvider::new(
            &state.config.openai_api_key,
            &state.config.openai_base_url,
            timeout,
        );
        let service = TranslationService::new(
            &state.pool,
            &state.translation_cache,
            &provider,
        );
        service.translate(&req, &auth_user.user.id).await?
    } else {
        let provider = OpenAIChatProvider::new(
            &state.config.openai_api_key,
            &state.config.openai_base_url,
            timeout,
        );
        let service = TranslationService::new(
            &state.pool,
            &state.translation_cache,
            &provider,
        );
        service.translate(&req, &auth_user.user.id).await?
    };

    Ok(crate::error::ApiResponse::success_with(result))
}
