use crate::settings::Language;
use std::sync::OnceLock;

macro_rules! define_strings {
    ($($(#[cfg_attr($($attr:tt)*)])* $field:ident),* $(,)?) => {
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
    compression_level,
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
    #[cfg_attr(all(), allow(dead_code))]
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
    #[cfg_attr(all(), allow(dead_code))]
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
    #[cfg_attr(target_os = "macos", allow(dead_code))]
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

#[cfg(test)]
mod tests {
    use super::*;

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
