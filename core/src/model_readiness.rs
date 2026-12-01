use crate::managers::model::{ModelInfo, ModelManager};
use crate::settings::get_settings;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

pub(crate) const MODEL_NOT_READY_ERROR: &str =
    "Choose and install a transcription model before recording.";

/// Validate the canonical selected-model predicate without consulting the
/// legacy onboarding bookkeeping flag.
pub(crate) fn validate_selected_model_info(
    selected_model: &str,
    model: Option<ModelInfo>,
) -> Result<ModelInfo, String> {
    let selected_model = selected_model.trim();
    if selected_model.is_empty() {
        return Err(MODEL_NOT_READY_ERROR.to_string());
    }

    let model = model.ok_or_else(|| MODEL_NOT_READY_ERROR.to_string())?;
    if model.id != selected_model || !model.is_downloaded {
        return Err(MODEL_NOT_READY_ERROR.to_string());
    }

    Ok(model)
}

/// Validate GUI recording readiness against both the live registry and the
/// filesystem. If a previously downloaded file vanished, refresh the registry
/// once so stale selection bookkeeping is cleared before returning the error.
pub(crate) fn validate_selected_model_ready(app: &AppHandle) -> Result<ModelInfo, String> {
    let model_manager = app.state::<Arc<ModelManager>>();
    let settings = get_settings(app);

    let first = validate_selected_model_info(
        &settings.selected_model,
        model_manager.get_model_info(&settings.selected_model),
    );

    if let Ok(model) = first {
        if model_manager.get_model_path(&model.id).is_ok() {
            return Ok(model);
        }
    }

    // A registry flag can become stale after an external delete. Recompute it
    // and reconcile persisted selection before the frontend refreshes.
    if let Err(error) = model_manager.refresh_download_status_and_reconcile_selection() {
        log::warn!("Failed to refresh model readiness: {error}");
    }

    let settings = get_settings(app);
    let model = validate_selected_model_info(
        &settings.selected_model,
        model_manager.get_model_info(&settings.selected_model),
    )?;
    model_manager
        .get_model_path(&model.id)
        .map_err(|_| MODEL_NOT_READY_ERROR.to_string())?;
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managers::model::{EngineType, ModelSource};

    fn model(id: &str, downloaded: bool) -> ModelInfo {
        ModelInfo {
            id: id.to_string(),
            name: "Test model".to_string(),
            description: String::new(),
            filename: "test.gguf".to_string(),
            source: ModelSource::Local,
            size_mb: 1,
            is_downloaded: downloaded,
            is_downloading: false,
            partial_size: 0,
            is_directory: false,
            engine_type: EngineType::TranscribeCpp,
            accuracy_score: 0.0,
            speed_score: 0.0,
            supports_translation: false,
            is_recommended: false,
            supported_languages: vec!["en".to_string()],
            supports_language_selection: false,
            is_custom: true,
            supports_streaming: false,
            supports_language_detection: false,
            quant_files: Vec::new(),
        }
    }

    #[test]
    fn rejects_empty_unknown_and_not_downloaded_selection() {
        assert!(validate_selected_model_info("", None).is_err());
        assert!(validate_selected_model_info("missing", None).is_err());
        assert!(validate_selected_model_info("model", Some(model("model", false))).is_err());
        assert!(validate_selected_model_info("other", Some(model("model", true))).is_err());
    }

    #[test]
    fn accepts_matching_downloaded_selection() {
        let ready = validate_selected_model_info("model", Some(model("model", true))).unwrap();
        assert_eq!(ready.id, "model");
    }
}
