use super::{table::preview_row_height, *};
use eframe::App;

#[test]
fn interface_renders_at_minimum_and_default_sizes() {
    for (size, format) in [Vec2::new(1040.0, 680.0), Vec2::new(1280.0, 860.0)]
        .into_iter()
        .flat_map(|size| {
            [
                None,
                Some(OutputFormat::Jpeg),
                Some(OutputFormat::Gif),
                Some(OutputFormat::Avif),
            ]
            .map(|format| (size, format))
        })
    {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings = Settings::default();
        if let Some(format) = format {
            app.settings.convert_format = true;
            app.settings.format = format;
        }
        let mut frame = eframe::Frame::_new_kittest();
        let mut version_visible = false;
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            assert!(!output.shapes.is_empty());
            // I comandi principali devono rimanere dentro la finestra.
            for shape in output.shapes {
                if let egui::Shape::Text(text) = shape.shape {
                    if text.galley.job.text == env!("CARGO_PKG_VERSION") {
                        version_visible = true;
                        assert!(text.pos.x >= 0.0 && text.pos.x + text.galley.size().x <= size.x);
                    }
                    if [
                        "+ Immagini",
                        "+ Cartella",
                        "+ Da web",
                        "Menu di sistema",
                        "Comprimi immagini",
                        "Comprimi e converti",
                        "Converti immagini",
                        "Ridimensiona immagini",
                        "Comprimi",
                        "Converti formato",
                    ]
                    .contains(&text.galley.job.text.as_str())
                    {
                        assert!(text.pos.x >= 0.0 && text.pos.x + text.galley.size().x <= size.x);
                    }
                }
            }
        }
        assert!(version_visible);
    }
}

#[test]
fn inactive_operation_controls_are_hidden() {
    for compression in [false, true] {
        for convert_format in [false, true] {
            for resize in [false, true] {
                let ctx = egui::Context::default();
                let cc = eframe::CreationContext::_new_kittest(ctx.clone());
                let mut app = CompressorApp::new(&cc, Vec::new());
                app.settings = Settings {
                    compression,
                    convert_format,
                    resize,
                    format: OutputFormat::Avif,
                    language: Language::It,
                    ..Default::default()
                };
                for _ in 0..3 {
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(360.0, 2000.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                app.settings_panel(ui);
                            });
                        },
                    );
                    let labels: Vec<_> = output
                        .shapes
                        .into_iter()
                        .filter_map(|shape| {
                            if let egui::Shape::Text(text) = shape.shape {
                                Some(text.galley.job.text.clone())
                            } else {
                                None
                            }
                        })
                        .collect();
                    assert_eq!(labels.iter().any(|label| label == "AVIF"), convert_format);
                    assert_eq!(labels.iter().any(|label| label == "Qualità"), compression);
                    assert_eq!(labels.iter().any(|label| label == "Lato lungo"), resize);
                    assert!(labels.iter().any(|label| label == "Comprimi"));
                    assert!(labels.iter().any(|label| label == "Converti formato"));
                    let has_op = compression || convert_format || resize;
                    assert_eq!(
                        labels.iter().any(|label| label == "Cartella separata"),
                        has_op
                    );
                    assert_eq!(
                        labels.iter().any(|label| label == "Accanto agli originali"),
                        has_op
                    );
                    assert_eq!(
                        labels
                            .iter()
                            .any(|label| label == "Sostituisci gli originali"),
                        has_op
                    );
                    assert_eq!(
                        labels.iter().any(|label| label == "Scegli cartella…"),
                        !has_op
                    );
                }
            }
        }
    }
}

#[test]
fn suffix_field_follows_destination_choice() {
    // La cartella separata si chiama da sola e la sostituzione non usa
    // suffissi: il campo esiste solo accanto agli originali.
    for (destination, expected) in [
        (Destination::SiblingFolder, None),
        (Destination::SameFolder, Some("Suffisso file")),
        (Destination::Replace, None),
    ] {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings = Settings {
            language: Language::It,
            destination,
            ..Settings::default()
        };
        let mut labels: Vec<String> = Vec::new();
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(360.0, 2000.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.settings_panel(ui));
                },
            );
            labels = output
                .shapes
                .into_iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(text) = shape.shape {
                        Some(text.galley.job.text.clone())
                    } else {
                        None
                    }
                })
                .collect();
        }
        match expected {
            Some(expected_label) => assert!(
                labels.iter().any(|label| label == expected_label),
                "manca «{expected_label}» con {destination:?}"
            ),
            // Senza campo, nemmeno il valore del suffisso deve comparire
            // nel pannello (la descrizione cita solo «_converted»).
            None => {
                assert!(!labels.iter().any(|label| label == "Suffisso file"));
                assert!(
                    !labels.iter().any(|label| label.contains("compressed")),
                    "il suffisso è ancora visibile: {labels:?}"
                );
            }
        }
    }
}

#[test]
fn startup_folder_shows_recursion_choice_without_compressing() {
    let dir = tempfile::tempdir().unwrap();
    let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
    let app = CompressorApp::new(&cc, vec![dir.path().to_owned()]);
    assert_eq!(app.pending_folders.len(), 1);
    assert!(app.work_rx.is_none());
    assert!(app.import_rx.is_none());
}

#[test]
fn common_ancestor_picks_deepest_shared_folder() {
    assert_eq!(
        common_ancestor(Path::new("/a/b/c"), Path::new("/a/b/d")),
        PathBuf::from("/a/b")
    );
    assert_eq!(
        common_ancestor(Path::new("/a/b"), Path::new("/c")),
        PathBuf::from("/")
    );
}

// Con il puntatore fermo su una riga le icone restano identiche e nessuna
// riga sparisce: regressione per lo sfarfallio della prima versione hover.
// La colonna delle azioni deve anche restare dentro il pannello.
#[test]
fn row_action_icons_are_always_visible_and_stable() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = CompressorApp::new(&cc, Vec::new());
    app.settings = Settings {
        language: Language::It,
        ..Settings::default()
    };
    // Panoramica, quadrata e verticale: le righe si adattano a ciascuna.
    for (n, dimensions) in [(300, 70), (64, 64), (100, 200)].into_iter().enumerate() {
        let texture = ctx.load_texture(
            format!("test-preview-{n}"),
            egui::ColorImage::new([1, 1], egui::Color32::BLACK),
            Default::default(),
        );
        app.rows.push(Row {
            source: Source {
                path: PathBuf::from(format!("/tmp/foto/a{n}.png")),
                root: PathBuf::from("/tmp/foto"),
                bytes: 10,
                modified: None,
                format: "Png".into(),
                dimensions: [dimensions.0, dimensions.1],
            },
            texture,
            status: Status::Ready,
            replaced: false,
            selected: false,
        });
    }
    // Il pannello centrale finisce dove inizia quello impostazioni.
    let central_right = 1280.0 - 340.0;
    let mut frame = eframe::Frame::_new_kittest();
    let pointer = egui::pos2(400.0, 250.0);
    let mut previous_waiting: Option<Vec<f32>> = None;
    for iteration in 0..6 {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                events: vec![egui::Event::PointerMoved(pointer)],
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        let mut icons = 0;
        let mut waiting: Vec<f32> = Vec::new();
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                if text.galley.job.text.contains('🗑') || text.galley.job.text.contains('🗀') {
                    icons += 1;
                    assert!(
                        text.pos.x + text.galley.size().x <= central_right + 1.0,
                        "colonna delle azioni tagliata: {:?}",
                        text.pos
                    );
                }
                if text.galley.job.text == "In attesa" {
                    waiting.push(text.pos.y);
                }
            }
        }
        // Due icone per ciascuna delle tre righe, ogni frame.
        assert_eq!(icons, 6, "frame {iteration}: icone mancanti o in eccesso");
        // Le righe non cambiano posizione e non spariscono.
        assert_eq!(waiting.len(), 3, "frame {iteration}: righe {waiting:?}");
        if let Some(previous) = &previous_waiting {
            assert_eq!(&waiting, previous, "frame {iteration}: righe instabili");
        }
        previous_waiting = Some(waiting);
        assert_eq!(app.rows.len(), 3);
    }
    // Righe compatte: il passo tra due righe resta sotto i 90 px, anche
    // per la riga alta (immagine verticale).
    let spacing = previous_waiting.unwrap();
    assert!(
        spacing.windows(2).all(|pair| pair[1] - pair[0] < 90.0),
        "righe troppo alte: {spacing:?}"
    );
}

#[test]
fn row_height_follows_the_real_preview_shape() {
    let ctx = egui::Context::default();
    let texture = ctx.load_texture(
        "test-preview-shape",
        egui::ColorImage::new([1, 1], egui::Color32::BLACK),
        Default::default(),
    );
    let row = |dimensions| Row {
        source: Source {
            path: PathBuf::from("/tmp/a.png"),
            root: PathBuf::from("/tmp"),
            bytes: 1,
            modified: None,
            format: "Png".into(),
            dimensions,
        },
        texture: texture.clone(),
        status: Status::Ready,
        replaced: false,
        selected: false,
    };
    // La firma panoramica non spreca l'altezza di un'immagine quadrata.
    assert_eq!(preview_row_height(&row([300, 70])), 48.0);
    assert_eq!(preview_row_height(&row([64, 64])), 74.0);
    assert_eq!(preview_row_height(&row([100, 200])), 74.0);
    // Immagine piccola: mai ingrandita, minimo dato dalle altre colonne.
    assert_eq!(preview_row_height(&row([20, 10])), 48.0);
}

#[test]
fn summary_offers_to_open_the_folder_of_completed_outputs() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = CompressorApp::new(&cc, Vec::new());
    app.settings = Settings {
        language: Language::It,
        ..Settings::default()
    };
    let texture = ctx.load_texture(
        "test-preview",
        egui::ColorImage::new([1, 1], egui::Color32::BLACK),
        Default::default(),
    );
    app.rows.push(Row {
        source: Source {
            path: PathBuf::from("/tmp/foto/vacanze/a.jpg"),
            root: PathBuf::from("/tmp/foto"),
            bytes: 10,
            modified: None,
            format: "Jpeg".into(),
            dimensions: [1920, 1080],
        },
        texture,
        status: Status::Done(CompressionResult {
            path: PathBuf::from("/tmp/foto/compresso/a.webp"),
            input_bytes: 10,
            output_bytes: 5,
            warning: None,
            original_retained: false,
        }),
        replaced: false,
        selected: false,
    });
    app.summary = Some(Summary {
        input: 10,
        output: 5,
        succeeded: 1,
        ..Default::default()
    });
    assert_eq!(
        app.output_dir().as_deref(),
        Some(Path::new("/tmp/foto/compresso"))
    );
    let mut frame = eframe::Frame::_new_kittest();
    let mut button_visible = false;
    let mut action_visible = false;
    let mut dimensions_visible = false;
    for _ in 0..3 {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        for shape in output.shapes {
            if let egui::Shape::Text(text) = shape.shape {
                if text.galley.job.text == "Apri cartella dei risultati" {
                    button_visible = true;
                }
                if text.galley.job.text == "Comprimi immagini" {
                    action_visible = true;
                }
                if text.galley.job.text == "1920×1080" {
                    dimensions_visible = true;
                }
            }
        }
    }
    assert!(button_visible, "manca il bottone per aprire la cartella");
    assert!(
        action_visible,
        "il bottone principale deve restare accanto a quello della cartella"
    );
    assert!(
        dimensions_visible,
        "mancano le dimensioni sotto la miniatura"
    );
}

#[test]
fn web_dialog_renders_found_images() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = CompressorApp::new(&cc, Vec::new());
    app.settings = Settings {
        language: Language::It,
        ..Settings::default()
    };
    app.web.open = true;
    app.web.push_item_for_tests(crate::web::WebImage {
        url: url::Url::parse("https://esempio.it/foto-1920x1080.jpg").unwrap(),
        alternate: None,
        page: url::Url::parse("https://esempio.it/").unwrap(),
        bytes: 230_000,
        dimensions: [1920, 1080],
        format: "Jpeg".into(),
        preview: None,
        folder: None,
    });
    let mut frame = eframe::Frame::_new_kittest();
    let mut labels: Vec<String> = Vec::new();
    for _ in 0..3 {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        labels = output
            .shapes
            .into_iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = shape.shape {
                    Some(text.galley.job.text.clone())
                } else {
                    None
                }
            })
            .collect();
    }
    for expected in [
        "Recupera da pagina web",
        "Seleziona tutte",
        "1920×1080",
        "esempio.it",
        "Scegli immagini (0)",
    ] {
        assert!(
            labels.iter().any(|label| label.contains(expected)),
            "manca «{expected}» in {labels:?}"
        );
    }
}

#[test]
fn web_dialog_width_stays_bounded_across_frames() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = CompressorApp::new(&cc, Vec::new());
    app.web.open = true;
    let mut frame = eframe::Frame::_new_kittest();
    let mut widths = Vec::new();
    for _ in 0..10 {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        let max_width = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.rect.width() >= 700.0 && rect.rect.width() < 1200.0 =>
                {
                    Some(rect.rect.width())
                }
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        widths.push(max_width);
    }
    let settled = *widths.last().unwrap();
    assert!(settled > 0.0 && settled <= 1000.0, "larghezze: {widths:?}");
    assert!(
        (widths[9] - widths[5]).abs() < 1.0,
        "la finestra continua ad allargarsi: {widths:?}"
    );
}

#[test]
fn mass_selection_and_bulk_removal_removes_selected_rows() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = CompressorApp::new(&cc, Vec::new());
    app.settings = Settings {
        language: Language::It,
        ..Settings::default()
    };
    for i in 0..5 {
        let texture = ctx.load_texture(
            format!("test-multi-{i}"),
            egui::ColorImage::new([1, 1], egui::Color32::BLACK),
            Default::default(),
        );
        app.rows.push(Row {
            source: Source {
                path: PathBuf::from(format!("/tmp/img{i}.png")),
                root: PathBuf::from("/tmp"),
                bytes: 100,
                modified: None,
                format: "Png".into(),
                dimensions: [100, 100],
            },
            texture,
            status: Status::Ready,
            replaced: false,
            selected: i == 1 || i == 3,
        });
    }
    let mut frame = eframe::Frame::_new_kittest();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1280.0, 860.0),
            )),
            ..Default::default()
        },
        |ctx| app.update(ctx, &mut frame),
    );
    let labels: Vec<String> = output
        .shapes
        .into_iter()
        .filter_map(|shape| {
            if let egui::Shape::Text(text) = shape.shape {
                Some(text.galley.job.text.clone())
            } else {
                None
            }
        })
        .collect();
    assert!(labels.iter().any(|l| l.contains("2 / 5 selezionate")));
    assert!(labels.iter().any(|l| l.contains("Rimuovi selezionate (2)")));

    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1280.0, 860.0),
            )),
            events: vec![egui::Event::Key {
                key: egui::Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| app.update(ctx, &mut frame),
    );
    assert_eq!(app.rows.len(), 3);
    assert_eq!(app.rows[0].source.path, PathBuf::from("/tmp/img0.png"));
    assert_eq!(app.rows[1].source.path, PathBuf::from("/tmp/img2.png"));
    assert_eq!(app.rows[2].source.path, PathBuf::from("/tmp/img4.png"));
}

#[test]
fn select_all_shortcut_toggles_selection_for_all_rows() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = CompressorApp::new(&cc, Vec::new());
    for i in 0..3 {
        let texture = ctx.load_texture(
            format!("test-sel-{i}"),
            egui::ColorImage::new([1, 1], egui::Color32::BLACK),
            Default::default(),
        );
        app.rows.push(Row {
            source: Source {
                path: PathBuf::from(format!("/tmp/img{i}.png")),
                root: PathBuf::from("/tmp"),
                bytes: 100,
                modified: None,
                format: "Png".into(),
                dimensions: [100, 100],
            },
            texture,
            status: Status::Ready,
            replaced: false,
            selected: false,
        });
    }
    let mut frame = eframe::Frame::_new_kittest();
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1280.0, 860.0),
            )),
            modifiers: egui::Modifiers::COMMAND,
            events: vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        },
        |ctx| app.update(ctx, &mut frame),
    );
    assert!(app.rows.iter().all(|r| r.selected));

    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1280.0, 860.0),
            )),
            events: vec![egui::Event::Key {
                key: egui::Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| app.update(ctx, &mut frame),
    );
    assert!(app.rows.is_empty());
}

#[test]
fn preferences_popup_renders_language_updates_and_context_menu() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = CompressorApp::new(&cc, Vec::new());
    app.settings.language = Language::En;
    app.show_preferences = true;
    let mut frame = eframe::Frame::_new_kittest();
    let mut labels = Vec::new();
    for _ in 0..3 {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 860.0),
                )),
                ..Default::default()
            },
            |ctx| app.update(ctx, &mut frame),
        );
        labels = output
            .shapes
            .into_iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = shape.shape {
                    Some(text.galley.job.text.clone())
                } else {
                    None
                }
            })
            .collect();
    }
    for expected in [
        "App preferences",
        "Interface language",
        "English",
        "Check for updates on startup",
        "System context menu",
    ] {
        assert!(
            labels.iter().any(|l| l == expected),
            "missing '{expected}' in {labels:?}"
        );
    }
}

#[test]
fn hidden_rows_are_never_processed_selected_or_removed() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = CompressorApp::new(&cc, Vec::new());
    for name in ["mare.png", "monte.png", "MARE-2.png"] {
        app.rows.push(Row {
            source: Source {
                path: PathBuf::from(format!("/tmp/{name}")),
                root: PathBuf::from("/tmp"),
                bytes: 100,
                modified: None,
                format: "Png".into(),
                dimensions: [100, 100],
            },
            texture: ctx.load_texture(
                name,
                egui::ColorImage::new([1, 1], Color32::BLACK),
                Default::default(),
            ),
            status: Status::Ready,
            replaced: false,
            selected: false,
        });
    }
    assert_eq!(app.target_indices(), [0, 1, 2]);
    app.filter = "mare".into();
    assert_eq!(app.target_indices(), [0, 2]);
    // Una selezione nascosta dal filtro non conta.
    app.rows[1].selected = true;
    assert_eq!(app.target_indices(), [0, 2]);
    app.select_visible(true);
    app.remove_selected();
    assert_eq!(app.rows.len(), 1);
    assert_eq!(app.rows[0].source.path, PathBuf::from("/tmp/monte.png"));
    // Nessuna riga visibile: niente da elaborare.
    assert!(app.target_indices().is_empty());
}

#[test]
fn shortcuts_do_not_reach_the_list_behind_a_dialog() {
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut frame = eframe::Frame::_new_kittest();
    let open: [fn(&mut CompressorApp); 5] = [
        |app| app.confirm_replace = true,
        |app| app.show_preferences = true,
        |app| app.show_messages = true,
        |app| app.web.open = true,
        |app| app.pending_folders.push_back(vec![PathBuf::from("/tmp")]),
    ];
    for open in open {
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings = Settings::default();
        app.rows.push(Row {
            source: Source {
                path: PathBuf::from("/tmp/assente.png"),
                root: PathBuf::from("/tmp"),
                bytes: 100,
                modified: None,
                format: "Png".into(),
                dimensions: [100, 100],
            },
            texture: ctx.load_texture(
                "dialog",
                egui::ColorImage::new([1, 1], Color32::BLACK),
                Default::default(),
            ),
            status: Status::Ready,
            replaced: false,
            selected: true,
        });
        open(&mut app);
        for (key, modifiers) in [
            (egui::Key::Backspace, egui::Modifiers::NONE),
            (egui::Key::A, egui::Modifiers::COMMAND),
            (egui::Key::Enter, egui::Modifiers::COMMAND),
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1280.0, 860.0),
                    )),
                    modifiers,
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            assert_eq!(app.rows.len(), 1, "{key:?}");
            assert!(app.rows[0].selected, "{key:?}");
            assert!(app.work_rx.is_none(), "{key:?}");
        }
    }
}

/// Alla larghezza minima la colonna delle azioni e i comandi della selezione
/// finivano sotto il pannello delle impostazioni.
#[test]
fn list_fits_the_minimum_window_in_every_language() {
    for language in Language::ALL {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings = Settings {
            language,
            ..Settings::default()
        };
        app.sort_column = Some(SortColumn::Savings);
        for i in 0..40 {
            let texture = ctx.load_texture(
                format!("test-min-{i}"),
                egui::ColorImage::new([1, 1], egui::Color32::BLACK),
                Default::default(),
            );
            let path = PathBuf::from(format!("/tmp/cartella-con-nome-lungo/immagine-{i}.jpg"));
            app.rows.push(Row {
                source: Source {
                    path: path.clone(),
                    root: PathBuf::from("/tmp"),
                    bytes: 1023 * 1024 * 1024,
                    modified: None,
                    format: "Jpeg".into(),
                    dimensions: [12000, 12000],
                },
                texture,
                status: if i % 2 == 0 {
                    Status::Ready
                } else {
                    Status::Done(CompressionResult {
                        path,
                        input_bytes: 1023 * 1024 * 1024,
                        output_bytes: 512 * 1024 * 1024,
                        warning: Some("avviso".into()),
                        original_retained: false,
                    })
                },
                replaced: false,
                selected: true,
            });
        }
        let mut frame = eframe::Frame::_new_kittest();
        for pass in 0..4 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1040.0, 680.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            // Al primo frame egui non conosce ancora la larghezza dei pannelli.
            if pass == 0 {
                continue;
            }
            let central_right = 1040.0 - 340.0;
            let mut icons = 0;
            for shape in &output.shapes {
                let egui::Shape::Text(text) = &shape.shape else {
                    continue;
                };
                // Solo ciò che sta nell'area centrale, tra le due barre.
                if text.pos.x >= central_right || !(80.0..590.0).contains(&text.pos.y) {
                    continue;
                }
                let label = &text.galley.job.text;
                icons += usize::from(label.contains('🗀'));
                // `rect` tiene conto dei testi allineati a destra.
                let right = text.pos.x + text.galley.rect.right();
                assert!(
                    right <= central_right - 6.0,
                    "{language:?}: «{label}» arriva a {right}"
                );
            }
            assert!(icons > 0);
        }
    }
}

#[test]
fn preferences_keep_the_close_button_inside_the_minimum_window() {
    for language in Language::ALL {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = CompressorApp::new(&cc, Vec::new());
        app.settings.language = language;
        app.show_preferences = true;
        let mut frame = eframe::Frame::_new_kittest();
        let close = i18n::get(language).close;
        let mut bottom = None;
        for _ in 0..4 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1040.0, 680.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.update(ctx, &mut frame),
            );
            bottom = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == close => {
                    Some(text.pos.y + text.galley.size().y)
                }
                _ => None,
            });
        }
        assert!(
            bottom.is_some_and(|y| y < 670.0),
            "{language:?}: {bottom:?}"
        );
    }
}
