// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Hakoniwa
//! Files that reach the app from outside its own dialogs: dropped on the
//! window, given on the command line (a double-click in Explorer), or
//! handed over by a second launch of Efude.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, mpsc};

/// File types `open_path` can open as a document.
pub(crate) const DOCUMENT_EXTENSIONS: [&str; 7] =
    ["efude", "psd", "png", "jpg", "jpeg", "bmp", "gif"];

/// Hands files to a running app from any thread.
#[derive(Clone)]
pub struct FileSender {
    sender: mpsc::Sender<Vec<PathBuf>>,
    window: Arc<OnceLock<egui::Context>>,
}

impl FileSender {
    /// Asks the app to come to the front and open `paths` in tabs. Returns
    /// false when the app is closing and will not open them.
    pub fn send(&self, paths: Vec<PathBuf>) -> bool {
        let sent = self.sender.send(paths).is_ok();
        if let Some(ctx) = self.window.get() {
            ctx.request_repaint();
        }
        sent
    }
}

/// The app's end of a [`FileSender`].
pub struct FileReceiver {
    receiver: mpsc::Receiver<Vec<PathBuf>>,
    window: Arc<OnceLock<egui::Context>>,
}

/// A connected sender and receiver. Files sent before the window exists are
/// opened as soon as it does.
pub fn file_channel() -> (FileSender, FileReceiver) {
    let (sender, receiver) = mpsc::channel();
    let window = Arc::new(OnceLock::new());
    (
        FileSender {
            sender,
            window: window.clone(),
        },
        FileReceiver { receiver, window },
    )
}

/// Whether two paths name the same existing file.
fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(a), Ok(b)) if a == b
        )
}

impl EfudeApp {
    /// Opens the files that arrive through `files`.
    pub fn with_files(mut self, files: FileReceiver, ctx: &egui::Context) -> Self {
        let _ = files.window.set(ctx.clone());
        self.file_receiver = Some(files);
        self
    }

    /// Collects dropped and handed-over files, and opens them once no
    /// stroke or drag is in progress.
    pub(crate) fn open_external_files(&mut self, ctx: &egui::Context) {
        let mut handed_over = false;
        if let Some(files) = &self.file_receiver {
            while let Ok(paths) = files.receiver.try_recv() {
                handed_over = true;
                self.external_files.extend(paths);
            }
        }
        if handed_over {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        self.external_files.extend(ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect::<Vec<_>>()
        }));
        if self.external_files.is_empty() {
            return;
        }
        if !self.active.is_empty() || ctx.input(|input| input.pointer.any_down()) {
            ctx.request_repaint();
            return;
        }
        let mut opened: Vec<PathBuf> = Vec::new();
        for path in std::mem::take(&mut self.external_files) {
            if !opened.iter().any(|other| same_file(other, &path)) {
                self.open_external_file(path.clone(), ctx);
                opened.push(path);
            }
        }
    }

    /// Opens one file by its type; a file that is already open is shown
    /// instead of opened twice.
    fn open_external_file(&mut self, path: PathBuf, ctx: &egui::Context) {
        let open_tab = (0..self.tabs.slots.len()).find(|&index| {
            self.tab_path(index)
                .is_some_and(|open| same_file(open, &path))
        });
        if let Some(index) = open_tab {
            self.switch_tab(index);
            return;
        }
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if extension == efude_comic::book::EXTENSION {
            match self.open_book(&path) {
                Ok(()) => self.book_ui.open = true,
                Err(error) => self.status = error,
            }
        } else if DOCUMENT_EXTENSIONS.contains(&extension.as_str()) {
            self.open_path(path, ctx);
        } else {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            self.status = if self.language_english {
                format!("Efude cannot open this type of file: {name}")
            } else {
                format!("Efudeでは開けない種類のファイルです: {name}")
            };
        }
    }

    /// Shows that files held over the window can be dropped.
    pub(crate) fn drop_overlay(&self, ctx: &egui::Context) {
        if ctx.input(|input| input.raw.hovered_files.is_empty()) {
            return;
        }
        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("drop-overlay"),
        ));
        painter.rect_filled(screen, 0.0, Color32::from_black_alpha(170));
        painter.rect_stroke(
            screen.shrink(14.0),
            12.0,
            Stroke::new(3.0, layout::ACCENT),
            egui::StrokeKind::Inside,
        );
        painter.text(
            screen.center(),
            egui::Align2::CENTER_CENTER,
            self.text("ここにドロップして開く", "Drop to open"),
            egui::FontId::proportional(28.0),
            Color32::WHITE,
        );
    }
}
