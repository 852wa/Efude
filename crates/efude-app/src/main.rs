// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Hakoniwa
// No console window beside the app; debug builds keep it for messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
mod instance;

/// Files named on the command line, as full paths: they may be opened by
/// another Efude with a different current folder.
fn files_to_open() -> Vec<std::path::PathBuf> {
    std::env::args_os()
        .skip(1)
        .filter(|argument| !argument.is_empty())
        .map(|argument| std::path::absolute(&argument).unwrap_or_else(|_| argument.into()))
        .collect()
}

/// Without a console a crash would leave no trace: append it to
/// `%LOCALAPPDATA%\Efude\crash.log`.
fn log_crashes() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(folder) = std::env::var_os("LOCALAPPDATA") {
            let folder = std::path::Path::new(&folder).join("Efude");
            let _ = std::fs::create_dir_all(&folder);
            if let Ok(mut log) = std::fs::File::options()
                .create(true)
                .append(true)
                .open(folder.join("crash.log"))
            {
                use std::io::Write;
                let seconds = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs());
                let _ = writeln!(
                    log,
                    "[unix {seconds}] Efude {}: {info}\n{}",
                    env!("CARGO_PKG_VERSION"),
                    std::backtrace::Backtrace::force_capture()
                );
            }
        }
        default(info);
    }));
}

fn main() -> std::process::ExitCode {
    log_crashes();
    let files = files_to_open();
    let (sender, receiver) = efude_ui::file_channel();
    #[cfg(target_os = "windows")]
    {
        let _lock = instance::StartupLock::acquire();
        let pipe = instance::pipe_name();
        if !files.is_empty() && instance::hand_over(&pipe, &files) {
            return std::process::ExitCode::SUCCESS;
        }
        if let Err(error) = instance::listen(&pipe, sender.clone()) {
            eprintln!("efude: other launches cannot hand files over: {error}");
        }
    }
    if !files.is_empty() {
        sender.send(files);
    }
    match run(receiver) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Efude")
                .set_description(format!(
                    "Efudeを起動できませんでした。\nEfude could not start.\n\n{error}"
                ))
                .show();
            std::process::ExitCode::FAILURE
        }
    }
}

fn run(files: efude_ui::FileReceiver) -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/Efude_sub.png"
    )))
    .ok()
    .map(std::sync::Arc::new);
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Efude")
        .with_inner_size([1280., 820.])
        .with_min_inner_size([900., 600.]);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let opts = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: egui_wgpu::WgpuConfiguration {
            // AutoNoVsync prefers Mailbox when the adapter supports it and
            // safely falls back on surfaces that do not expose that mode.
            present_mode: wgpu::PresentMode::AutoNoVsync,
            ..Default::default()
        },
        // Dithering adds noise to every drawn colour; the canvas must show
        // its pixels exactly.
        dithering: false,
        ..Default::default()
    };
    eframe::run_native(
        "Efude",
        opts,
        Box::new(|cc| {
            Ok(Box::new(
                efude_ui::EfudeApp::from_creation_context(cc).with_files(files, &cc.egui_ctx),
            ))
        }),
    )
}
