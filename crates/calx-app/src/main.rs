//! Calx: a spreadsheet written in Rust.
//!
//! This is the app: one binary for the desktop, and the same code built
//! for the browser.

#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod app;
mod edit;
mod files;
mod grid;
mod sample;
mod theme;

use app::CalxApp;

struct Shell {
    app: CalxApp,
}

impl eframe::App for Shell {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.frame(ui);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Calx")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([640.0, 420.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    let mut args = std::env::args().skip(1);
    let mut file = args.next();
    // `calx --export-sample out.xlsx` writes the built-in sample workbook and exits.
    if file.as_deref() == Some("--export-sample") {
        let out = args.next().unwrap_or_else(|| "sample.xlsx".to_string());
        match calx_io::save(&sample::workbook(), std::path::Path::new(&out)) {
            Ok(()) => println!("wrote {out}"),
            Err(e) => eprintln!("could not write {out}: {e}"),
        }
        return Ok(());
    }
    if file.as_deref().is_some_and(|f| f.starts_with("--")) {
        file = None;
    }
    eframe::run_native(
        "Calx",
        options,
        Box::new(move |cc| {
            let mut app = CalxApp::new(false);
            if let Some(path) = file {
                let path = std::path::PathBuf::from(path);
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if app.load_bytes(&cc.egui_ctx, &name, &bytes) {
                            app.path = Some(path);
                        }
                    }
                    Err(e) => app.complain(
                        &cc.egui_ctx,
                        format!("Could not read {}: {e}", path.display()),
                    ),
                }
            }
            Ok(Box::new(Shell { app }))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use eframe::wasm_bindgen::JsCast as _;

    let options = eframe::WebOptions::default();
    wasm_bindgen_futures::spawn_local(async move {
        let document = web_sys::window()
            .and_then(|w| w.document())
            .expect("a page to run in");
        let canvas = document
            .get_element_by_id("calx")
            .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .expect("a canvas with the id `calx`");
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(|_cc| {
                    Ok(Box::new(Shell {
                        app: CalxApp::new(false),
                    }))
                }),
            )
            .await;
        if let Some(loading) = document.get_element_by_id("loading") {
            match started {
                Ok(()) => loading.remove(),
                Err(e) => loading.set_inner_html(&format!("Calx could not start: {e:?}")),
            }
        }
    });
}
