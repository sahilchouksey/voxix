use crate::actions::process_transcription_output;
use crate::managers::history::{HistoryManager, PaginatedHistory};
use std::sync::Arc;
use tauri::{AppHandle, State};

#[tauri::command]
#[specta::specta]
pub async fn get_history_entries(
    _app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
    cursor: Option<i64>,
    limit: Option<usize>,
) -> Result<PaginatedHistory, String> {
    history_manager
        .get_history_entries(cursor, limit)
        .await
        .map_err(|e| e.to_string())
}

/// Assign (or clear) the icon shown for every history entry from `label`.
///
/// `label` is the client identifier attached to the entry (e.g. a phone or
/// SDK name); `icon` is an emoji, short text, image URL or `data:image` URI.
#[tauri::command]
#[specta::specta]
pub async fn set_client_icon(
    _app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
    label: String,
    icon: Option<String>,
) -> Result<(), String> {
    history_manager
        .set_client_icon(&label, icon.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn get_audio_file_path(
    _app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
    file_name: String,
) -> Result<String, String> {
    let path = history_manager.get_audio_file_path(&file_name);
    path.to_str()
        .ok_or_else(|| "Invalid file path".to_string())
        .map(|s| s.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn delete_all_history(
    _app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
) -> Result<(), String> {
    history_manager
        .delete_all_entries()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn delete_history_entry(
    _app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
    id: i64,
) -> Result<(), String> {
    history_manager
        .delete_entry(id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn retry_history_entry_transcription(
    app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
    id: i64,
) -> Result<(), String> {
    let entry = history_manager
        .get_entry_by_id(id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("History entry {} not found", id))?;

    let audio_path = history_manager.get_audio_file_path(&entry.file_name);
    let samples = crate::audio_toolkit::read_wav_samples(&audio_path)
        .map_err(|e| format!("Failed to load audio: {}", e))?;

    if samples.is_empty() {
        return Err("Recording has no audio samples".to_string());
    }

    // Re-transcribe through the same service path dictation uses; this
    // avoids loading a second model copy in the GUI on retry. The service is
    // told the GUI owns the history row, so a retry never creates one — the
    // existing entry is updated in place below on success (I3).
    let transcription = crate::service::inproc::retranscribe_entry(&app, &samples).await?;

    if transcription.is_empty() {
        return Err("Recording contains no speech".to_string());
    }

    let processed =
        process_transcription_output(&app, &transcription, entry.post_process_requested).await;
    history_manager
        .update_transcription(
            id,
            retry_persisted_text(&processed, &transcription),
            processed.post_processed_text,
            processed.post_process_prompt,
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The text a history row keeps after a retry: `processed.final_text`, i.e.
/// the re-transcription WITH the user's transforms (lowercase, word
/// removal/remap, punctuation) applied — exactly what the dictation path
/// saves (`actions.rs` passes `processed.final_text` to `save_entry`). The
/// retry path used to pass the raw transcription and silently drop every
/// transform on that row.
pub(crate) fn retry_persisted_text(
    processed: &crate::actions::ProcessedTranscription,
    raw_transcription: &str,
) -> String {
    if processed.final_text.is_empty() {
        raw_transcription.to_string()
    } else {
        processed.final_text.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{apply_transforms, ProcessedTranscription};
    use crate::settings::get_default_settings;

    /// Build the `ProcessedTranscription` the retry command receives, with
    /// the REAL transform pipeline applied (no post-processing, so
    /// `final_text` is exactly `apply_transforms` of the raw text).
    fn processed_with(
        raw: &str,
        tune: impl FnOnce(&mut crate::settings::AppSettings),
    ) -> ProcessedTranscription {
        let mut settings = get_default_settings();
        tune(&mut settings);
        let final_text = apply_transforms(raw, &settings);
        ProcessedTranscription {
            final_text,
            // Mirrors `process_transcription_output`: when only transforms
            // ran, the transformed text is also reported as post-processed.
            post_processed_text: Some(apply_transforms(raw, &settings)),
            post_process_prompt: None,
        }
    }

    /// Audit #4: a retry used to persist the RAW transcription, so a row
    /// lost lowercase / removals / punctuation transforms after retrying.
    /// The stored text must equal the transformed text, like dictation.
    #[test]
    fn retry_persists_transformed_text_lowercase() {
        let processed = processed_with("Hello World", |s| s.lowercase_output = true);
        assert_eq!(
            retry_persisted_text(&processed, "Hello World"),
            "hello world",
            "retry must store the transformed text, not the raw one"
        );
    }

    /// Word removal and punctuation transforms survive a retry too.
    #[test]
    fn retry_persists_transformed_text_removals_and_punctuation() {
        let processed = processed_with("Um, well -- hello!", |s| {
            s.word_removals_enabled = true;
            s.word_removal_patterns = vec!["um".into(), "well".into()];
            s.remove_punctuation = true;
        });
        assert_eq!(
            retry_persisted_text(&processed, "Um, well -- hello!"),
            "hello"
        );
    }

    /// With no transforms the stored text is the raw transcription.
    #[test]
    fn retry_persists_raw_text_when_no_transforms_apply() {
        let processed = processed_with("Hello World", |_| {});
        assert_eq!(
            retry_persisted_text(&processed, "Hello World"),
            "Hello World"
        );
    }

    /// Guard: an empty processed text (which the command rejects earlier
    /// as "no speech") never wipes the row.
    #[test]
    fn retry_never_persists_empty_text() {
        let processed = ProcessedTranscription {
            final_text: String::new(),
            post_processed_text: None,
            post_process_prompt: None,
        };
        assert_eq!(retry_persisted_text(&processed, "keep me"), "keep me");
    }
}

#[tauri::command]
#[specta::specta]
pub async fn update_history_limit(
    app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
    limit: i64,
) -> Result<(), String> {
    // Negative limits mean "unlimited": keep -1 in settings (exact JS
    // round-trip) and skip count-based cleanup entirely.
    let unlimited = limit < 0;
    let mut settings = crate::settings::get_settings(&app);
    settings.history_limit = limit;
    crate::settings::write_settings_checked(&app, settings)?;

    if !unlimited {
        history_manager
            .cleanup_old_entries()
            .map_err(|e| e.to_string())?;
    }

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn update_recording_retention_period(
    app: AppHandle,
    history_manager: State<'_, Arc<HistoryManager>>,
    period: String,
) -> Result<(), String> {
    use crate::settings::RecordingRetentionPeriod;

    let retention_period = match period.as_str() {
        "never" => RecordingRetentionPeriod::Never,
        "preserve_limit" => RecordingRetentionPeriod::PreserveLimit,
        "days3" => RecordingRetentionPeriod::Days3,
        "weeks2" => RecordingRetentionPeriod::Weeks2,
        "months3" => RecordingRetentionPeriod::Months3,
        _ => return Err(format!("Invalid retention period: {}", period)),
    };

    let mut settings = crate::settings::get_settings(&app);
    settings.recording_retention_period = retention_period;
    crate::settings::write_settings_checked(&app, settings)?;

    history_manager
        .cleanup_old_entries()
        .map_err(|e| e.to_string())?;

    Ok(())
}
