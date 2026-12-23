use crate::settings::Language;
use std::{
    fmt::Display,
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
};

macro_rules! define_strings {
    ($($(#[cfg_attr($($attr:tt)*)])* $field:ident),* $(,)?) => {
        // Alcuni testi servono solo su una piattaforma.
        #[allow(dead_code)]
        pub struct Strings {
            $(
                $(#[cfg_attr($($attr)*)])*
                pub $field: &'static str,
            )*
        }

        #[derive(serde::Deserialize)]
        struct RawStrings {
            $($field: String,)*
        }

        impl From<RawStrings> for Strings {
            fn from(raw: RawStrings) -> Self {
                Self {
                    $($field: Box::leak(raw.$field.into_boxed_str()),)*
                }
            }
        }
    };
}

define_strings!(
    // Toolbar
    add_images,
    add_folder,
    from_web,
    app_menu,
    clear_list,
    messages_btn,
    // Settings sidebar
    settings_heading,
    settings_auto_saved,
    card_convert_title,
    keep_original_format_hint,
    transparency_hint,
    card_compress_title,
    quality_label,
    hint_orig_format,
    hint_png,
    hint_fixed_quality,
    hint_jpeg,
    hint_avif,
    hint_default_quality,
    skip_if_larger,
    skip_if_larger_tip,
    encode_only_hint,
    card_size_title,
    long_edge,
    short_edge,
    max_dimension,
    resize_hint,
    card_dest_title,
    dest_sibling,
    dest_same,
    dest_replace,
    dest_sibling_hint,
    dest_same_hint,
    dest_replace_hint,
    dest_choose_folder,
    dest_choose_folder_hint,
    dest_selected_folder_prefix,
    file_suffix,
    example_prefix,
    original_ext,
    card_privacy_title,
    strip_on_hint,
    strip_off_hint,
    // Central panel & table
    your_images,
    selected_suffix,
    remove_selected_prefix,
    remove_selected_tip,
    deselect,
    select_all,
    select_all_tip_prefix,
    filter_hint,
    clear_filter,
    files_word,
    drag_hint,
    no_filter_match,
    // Empty state
    drop_title,
    drop_subtitle,
    choose_images,
    choose_folder,
    fetch_from_web,
    // Table headers & rows
    col_photo,
    col_name,
    col_format,
    col_original,
    col_output,
    col_savings,
    sort_tip,
    select_all_cb,
    deselect_all_cb,
    status_ready,
    status_working,
    status_error,
    status_warning,
    replaced_preview_note,
    remove_row_tip,
    wait_processing_tip,
    reveal_row_tip,
    // Status bar & summary
    stop_after_current,
    enable_operation_hint,
    importing_previews,
    selecting_files,
    originals_replaced_hint,
    images_word,
    resize_active,
    original_dimensions,
    open_results_folder,
    summary_interrupted,
    summary_completed,
    summary_before_after,
    summary_total_savings,
    errors_word,
    retained_note,
    replaced_note,
    run_selected_tip_prefix,
    run_all_tip_prefix,
    // Live conversion panel
    live_completed,
    live_photo_shrunk,
    live_compressing,
    live_left_one,
    live_left_many_prefix,
    live_elapsed_prefix,
    live_eta_suffix,
    live_photos_per_sec,
    live_compression_heading,
    live_waiting_first,
    live_last_photo,
    // Dynamic action & format labels
    action_compress_and_convert,
    action_compress,
    action_convert,
    action_resize,
    action_process,
    action_download,
    original_format,
    // App Preferences / Menu popup
    prefs_title,
    prefs_language_title,
    prefs_language_hint,
    prefs_updates_title,
    prefs_check_updates,
    prefs_updates_on_hint,
    prefs_updates_off_hint,
    prefs_check_now,
    prefs_checking,
    prefs_updates_desktop_note,
    prefs_context_title,
    prefs_context_installed,
    prefs_context_not_installed,
    prefs_context_note,
    prefs_context_install,
    prefs_context_reinstall,
    prefs_context_remove,
    close,
    // Other modals
    close_prompt_title,
    close_prompt_body,
    close_prompt_continue,
    close_prompt_stop,
    folder_prompt_title,
    folder_prompt_body,
    folder_prompt_subfolders,
    folder_prompt_main_only,
    cancel,
    replace_prompt_title,
    replace_prompt_note,
    replace_prompt_confirm,
    messages_window_title,
    drop_busy,
    drop_ready,
    // Web import dialog
    web_downloading_title,
    web_title,
    web_subtitle,
    web_page_label,
    web_analyze,
    web_this_page,
    web_whole_site,
    web_max_pages,
    web_min_weight,
    web_min_width,
    web_min_height,
    web_filter_zero_hint,
    web_save_in,
    web_browse,
    web_drag_hint,
    web_cancel_import,
    // Errori, avvisi e messaggi delle operazioni in background.
    err_source_changed,
    err_name_collisions,
    err_invalid_destination,
    err_replace_multiframe,
    err_replace_heic,
    err_replace_failed,
    err_webp_size,
    err_codec_crash,
    err_unsupported_format,
    err_decode,
    err_empty_image,
    err_heic_decode,
    err_choose_format,
    err_quality_or_size,
    err_suffix,
    err_settings_unreadable,
    err_settings_folder,
    warn_larger_kept,
    warn_larger_cleaned,
    warn_metadata_kept,
    warn_original_kept,
    warn_xmp,
    warn_exif,
    settings_not_loaded,
    settings_not_saved,
    pick_destination,
    op_failed,
    op_interrupted,
    import_interrupted,
    processing_interrupted,
    exact_size,
    upd_app_folder,
    upd_not_writable,
    upd_download_failed,
    upd_bad_size,
    upd_bad_hash,
    upd_extract,
    upd_mismatch,
    upd_bad_bundle,
    upd_launch,
    upd_only_app,
    upd_latest,
    upd_none_title,
    upd_failed_title,
    upd_alert_body,
    upd_open_releases,
    upd_preparing_title,
    upd_preparing_body,
    upd_available,
    upd_restart_note,
    upd_install,
    upd_skip,
    ctx_desc_macos,
    ctx_desc_windows,
    ctx_desc_linux,
    ctx_installed,
    ctx_removed,
    ctx_exists,
    ctx_home,
    ctx_bad_path,
    web_err_request,
    web_err_read,
    web_err_not_html,
    web_err_folder,
    web_err_download,
    web_robots,
    web_crawling,
    web_scanning,
    web_found,
    web_none_found,
    web_scan_interrupted,
    web_partial_import,
    web_download_interrupted,
    web_none_usable,
    web_ready,
    web_last_problem,
    web_bad_url,
    web_bad_scheme,
    web_need_url,
    web_page_prefix,
    web_folder_prefix,
);

fn parse_locale(json: &str) -> Strings {
    serde_json::from_str::<RawStrings>(json)
        .expect("embedded locale JSON must match Strings schema")
        .into()
}

pub fn get(lang: Language) -> &'static Strings {
    static IT: OnceLock<Strings> = OnceLock::new();
    static EN: OnceLock<Strings> = OnceLock::new();
    static ES: OnceLock<Strings> = OnceLock::new();
    static DE: OnceLock<Strings> = OnceLock::new();
    static FR: OnceLock<Strings> = OnceLock::new();
    static PT: OnceLock<Strings> = OnceLock::new();
    static RU: OnceLock<Strings> = OnceLock::new();
    static ZH: OnceLock<Strings> = OnceLock::new();
    match lang {
        Language::It => IT.get_or_init(|| parse_locale(include_str!("../locales/it.json"))),
        Language::En => EN.get_or_init(|| parse_locale(include_str!("../locales/en.json"))),
        Language::Es => ES.get_or_init(|| parse_locale(include_str!("../locales/es.json"))),
        Language::De => DE.get_or_init(|| parse_locale(include_str!("../locales/de.json"))),
        Language::Fr => FR.get_or_init(|| parse_locale(include_str!("../locales/fr.json"))),
        Language::Pt => PT.get_or_init(|| parse_locale(include_str!("../locales/pt.json"))),
        Language::Ru => RU.get_or_init(|| parse_locale(include_str!("../locales/ru.json"))),
        Language::Zh => ZH.get_or_init(|| parse_locale(include_str!("../locales/zh.json"))),
    }
}

/// Lingua per il codice senza accesso alle impostazioni (thread di lavoro,
/// errori). L'interfaccia la aggiorna a ogni fotogramma.
static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn set_current(language: Language) {
    let index = Language::ALL.iter().position(|&known| known == language);
    CURRENT.store(index.unwrap_or(0), Ordering::Relaxed);
}

/// Testi nella lingua corrente.
pub fn tr() -> &'static Strings {
    get(Language::ALL[CURRENT.load(Ordering::Relaxed)])
}

/// Sostituisce, nell'ordine, ogni «{}» del testo con il valore corrispondente.
pub fn fill(template: &str, values: &[&dyn Display]) -> String {
    let mut parts = template.split("{}");
    let mut output = parts.next().unwrap_or_default().to_owned();
    for (index, part) in parts.enumerate() {
        if let Some(value) = values.get(index) {
            output.push_str(&value.to_string());
        }
        output.push_str(part);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_replaces_placeholders_in_order() {
        assert_eq!(fill("{} di {}", &[&1, &"{}"]), "1 di {}");
        assert_eq!(fill("niente", &[]), "niente");
    }

    #[test]
    fn every_language_has_the_same_keys_and_placeholders() {
        type Map = std::collections::BTreeMap<String, String>;
        let read = |text: &str| serde_json::from_str::<Map>(text).unwrap();
        let reference = read(include_str!("../locales/en.json"));
        for (name, text) in [
            ("it", include_str!("../locales/it.json")),
            ("es", include_str!("../locales/es.json")),
            ("de", include_str!("../locales/de.json")),
            ("fr", include_str!("../locales/fr.json")),
            ("pt", include_str!("../locales/pt.json")),
            ("ru", include_str!("../locales/ru.json")),
            ("zh", include_str!("../locales/zh.json")),
        ] {
            let other = read(text);
            assert!(other.keys().eq(reference.keys()), "chiavi diverse: {name}");
            for (key, value) in &other {
                assert!(!value.is_empty(), "{name}: {key} vuoto");
                assert_eq!(
                    value.matches("{}").count(),
                    reference[key].matches("{}").count(),
                    "{name}: {key}"
                );
            }
        }
    }

    #[test]
    fn all_locale_json_files_parse_cleanly() {
        for lang in Language::ALL {
            let s = get(lang);
            assert!(!s.add_images.is_empty());
            assert!(!s.live_compressing.is_empty());
            assert!(!s.action_compress.is_empty());
        }
    }
}
