//! Opening and saving. On the desktop this uses the system file dialogs;
//! in a browser a file is picked through the page and saving downloads it.

use calx_io::CsvOptions;

use crate::app::CalxApp;

/// Something that arrived from a file dialog or a dropped file.
pub enum IoEvent {
    Opened {
        name: String,
        bytes: Vec<u8>,
        #[cfg(not(target_arch = "wasm32"))]
        path: Option<std::path::PathBuf>,
    },
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    Note(String),
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name)
}

impl CalxApp {
    /// Picks up finished file dialogs and files dropped on the window.
    pub fn poll_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            let name = file
                .path()
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            #[cfg(not(target_arch = "wasm32"))]
            match file.bytes() {
                Ok(bytes) => {
                    let path = Some(file.path().to_path_buf()).filter(|p| p.is_file());
                    let _ = self.io_tx.send(IoEvent::Opened { name, bytes, path });
                }
                Err(e) => self.complain(ctx, format!("Could not read the file: {e}")),
            }
            #[cfg(target_arch = "wasm32")]
            {
                let tx = self.io_tx.clone();
                let ctx = ctx.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    let event = match file.bytes_async().await {
                        Ok(bytes) => IoEvent::Opened { name, bytes },
                        Err(e) => IoEvent::Note(format!("Could not read the file: {e}")),
                    };
                    let _ = tx.send(event);
                    ctx.request_repaint();
                });
            }
        }
        while let Ok(event) = self.io_rx.try_recv() {
            match event {
                IoEvent::Opened {
                    name,
                    bytes,
                    #[cfg(not(target_arch = "wasm32"))]
                    path,
                } => {
                    if self.load_bytes(ctx, &name, &bytes) {
                        #[cfg(not(target_arch = "wasm32"))]
                        {
                            self.path = path;
                        }
                    }
                }
                IoEvent::Note(text) => self.say(ctx, text),
            }
        }
    }

    /// Loads a workbook from the bytes of a file. Returns whether it worked.
    pub fn load_bytes(&mut self, ctx: &egui::Context, name: &str, bytes: &[u8]) -> bool {
        match extension(name).as_str() {
            "csv" | "tsv" | "txt" => {
                let text = String::from_utf8_lossy(bytes);
                let wb = calx_io::read_csv(
                    &text,
                    &CsvOptions {
                        delimiter: None,
                        formulas: true,
                    },
                );
                self.set_workbook(wb, stem(name).to_string());
                self.say(ctx, format!("Opened {name}"));
                true
            }
            _ => match calx_io::read_xlsx(bytes) {
                Ok(loaded) => {
                    let notes = loaded.warnings.len();
                    self.set_workbook(loaded.workbook, stem(name).to_string());
                    if notes == 0 {
                        self.say(ctx, format!("Opened {name}"));
                    } else {
                        let first = loaded.warnings.first().cloned().unwrap_or_default();
                        self.say(ctx, format!("Opened {name}. {first}"));
                    }
                    true
                }
                Err(e) => {
                    self.complain(ctx, format!("Could not open {name}: {e}"));
                    false
                }
            },
        }
    }

    pub fn open(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let picked = rfd::FileDialog::new()
                .add_filter("Spreadsheets", &["xlsx", "xlsm", "csv", "tsv", "txt"])
                .add_filter("All files", &["*"])
                .pick_file();
            if let Some(path) = picked {
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let _ = self.io_tx.send(IoEvent::Opened {
                            name,
                            bytes,
                            path: Some(path),
                        });
                    }
                    Err(e) => self.complain(ctx, format!("Could not read the file: {e}")),
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let tx = self.io_tx.clone();
            let ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let dialog = rfd::AsyncFileDialog::new()
                    .add_filter("Spreadsheets", &["xlsx", "xlsm", "csv", "tsv", "txt"]);
                if let Some(file) = dialog.pick_file().await {
                    let bytes = file.read().await;
                    let _ = tx.send(IoEvent::Opened {
                        name: file.file_name(),
                        bytes,
                    });
                    ctx.request_repaint();
                }
            });
        }
    }

    /// Saves the workbook. `save_as` always asks where.
    pub fn save(&mut self, ctx: &egui::Context, save_as: bool) {
        if self.edit.is_some() {
            self.commit_edit(ctx, (0, 0));
            if self.edit.is_some() {
                return;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target = match (&self.path, save_as) {
                (Some(p), false)
                    if matches!(
                        extension(&p.to_string_lossy()).as_str(),
                        "xlsx" | "csv" | "tsv"
                    ) =>
                {
                    Some(p.clone())
                }
                _ => rfd::FileDialog::new()
                    .set_file_name(format!("{}.xlsx", self.file_name))
                    .add_filter("Workbook (.xlsx)", &["xlsx"])
                    .add_filter("Comma-separated values (.csv)", &["csv"])
                    .save_file(),
            };
            let Some(path) = target else {
                return;
            };
            match calx_io::save(&self.wb, &path) {
                Ok(()) => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.file_name = stem(&name).to_string();
                    self.path = Some(path);
                    self.dirty = false;
                    self.say(ctx, format!("Saved {name}"));
                }
                Err(e) => self.complain(ctx, format!("Could not save: {e}")),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = save_as;
            match calx_io::write_xlsx(&self.wb) {
                Ok(bytes) => {
                    let name = format!("{}.xlsx", self.file_name);
                    let tx = self.io_tx.clone();
                    let ctx2 = ctx.clone();
                    wasm_bindgen_futures::spawn_local(async move {
                        if let Some(file) = rfd::AsyncFileDialog::new()
                            .set_file_name(&name)
                            .save_file()
                            .await
                        {
                            let note = match file.write(&bytes).await {
                                Ok(()) => format!("Saved {name}"),
                                Err(e) => format!("Could not save: {e}"),
                            };
                            let _ = tx.send(IoEvent::Note(note));
                            ctx2.request_repaint();
                        }
                    });
                    self.dirty = false;
                }
                Err(e) => self.complain(ctx, format!("Could not save: {e}")),
            }
        }
    }

    /// Writes the current sheet as comma-separated values.
    pub fn export_csv(&mut self, ctx: &egui::Context) {
        let text = calx_io::write_csv(
            &self.wb,
            self.sheet,
            &CsvOptions {
                delimiter: Some(b','),
                formulas: false,
            },
        );
        let name = format!("{}.csv", self.wb.sheet(self.sheet).name());
        #[cfg(not(target_arch = "wasm32"))]
        {
            let picked = rfd::FileDialog::new()
                .set_file_name(&name)
                .add_filter("Comma-separated values", &["csv"])
                .save_file();
            if let Some(path) = picked {
                match std::fs::write(&path, text) {
                    Ok(()) => self.say(
                        ctx,
                        format!(
                            "Exported {}",
                            path.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or(name)
                        ),
                    ),
                    Err(e) => self.complain(ctx, format!("Could not export: {e}")),
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let tx = self.io_tx.clone();
            let ctx2 = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(file) = rfd::AsyncFileDialog::new()
                    .set_file_name(&name)
                    .save_file()
                    .await
                {
                    let note = match file.write(text.as_bytes()).await {
                        Ok(()) => format!("Exported {name}"),
                        Err(e) => format!("Could not export: {e}"),
                    };
                    let _ = tx.send(IoEvent::Note(note));
                    ctx2.request_repaint();
                }
            });
        }
    }
}
