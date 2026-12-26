#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod start;
mod theme;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui_wgpu::WgpuSetup;
use eframe::wgpu::Backends;
use eframe::{Renderer, egui};

use start::{Graphics, LastStart, StartRecord};

pub const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

/// Graphics to use: `dx12`, `glow` (OpenGL) or `cpu`. Set by hand, only that
/// one is tried. Also how a failed start hands over to the next one.
const GRAPHICS_VAR: &str = "BOARDROOM_RENDERER";
/// Errors of the tries before this one; set only by a failed start.
const ERRORS_VAR: &str = "BOARDROOM_START_ERRORS";
/// In the user's home folder, next to the settings.
const RECORD_FILE: &str = ".boardroom-start";
/// Frames to draw before the start counts as done: a driver can still crash
/// on the first ones.
const START_FRAMES: u32 = 3;

fn main() {
    let chosen = std::env::var(GRAPHICS_VAR).ok().and_then(|name| Graphics::from_name(&name));
    let mut earlier = std::env::var(ERRORS_VAR).ok();
    let by_hand = chosen.is_some() && earlier.is_none();

    let path = app::home().filter(|_| !by_hand).map(|home| home.join(RECORD_FILE));
    let (mut record, last) = path.and_then(StartRecord::open).unzip();
    let graphics = match (chosen, last.flatten()) {
        (Some(graphics), _) | (None, Some(LastStart::Worked(graphics))) => graphics,
        (None, Some(LastStart::Unfinished(graphics))) => {
            earlier = Some(format!("{}: the last start didn't finish", graphics.label()));
            graphics.next().unwrap_or(Graphics::Default)
        }
        (None, None) => Graphics::Default,
    };
    if let Some(record) = &mut record {
        record.begin(graphics);
    }

    let start = Arc::new(Start { done: AtomicBool::new(false), record: Mutex::new(record) });
    let Err(error) = run(graphics, start.clone()) else {
        // Closed before the start counted as done: it worked all the same.
        start.finish();
        return;
    };
    let error = format!("{}: {error}", graphics.label());
    eprintln!("{error}");
    if let Some(record) = start.take_record() {
        record.clear();
    }

    // The app has no console, so without a message a failure looks like the
    // .exe doing nothing. A start that failed before the window was up is
    // tried again with the next graphics, in a new process because the event
    // loop can't be created twice. Never after that: there may be unsaved changes.
    let (title, text) = if start.done.load(Ordering::Relaxed) {
        ("Boardroom stopped", format!("Boardroom ran into a problem and has to close.\n\n{error}"))
    } else {
        let errors = earlier.map_or(error.clone(), |e| format!("{e}\n\n{error}"));
        if !by_hand && graphics.next().is_some_and(|next| restart_with(next, &errors)) {
            return;
        }
        (
            "Boardroom couldn't start",
            format!("Boardroom couldn't open its window. Updating the graphics driver often fixes this.\n\n{errors}"),
        )
    };
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title(title).set_description(text).show();
    std::process::exit(1);
}

/// The start in progress.
struct Start {
    done: AtomicBool,
    record: Mutex<Option<StartRecord>>,
}

impl Start {
    fn take_record(&self) -> Option<StartRecord> {
        self.record.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn finish(&self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(record) = self.take_record() {
            record.worked();
        }
        if let Ok(exe) = std::env::current_exe() {
            boardroom::update::clean_up(&exe);
        }
    }
}

/// The app, plus noticing when its window is up.
struct Window {
    app: app::App,
    start: Arc<Start>,
    frames: u32,
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.frames <= START_FRAMES {
            if self.frames == START_FRAMES {
                self.start.finish();
            }
            self.frames += 1;
            ui.ctx().request_repaint();
        }
        self.app.ui(ui, frame);
    }
}

/// Runs the app until its window closes. Panics come back as errors.
fn run(graphics: Graphics, start: Arc<Start>) -> Result<(), String> {
    let panic_text = Arc::new(Mutex::new(String::new()));
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new({
        let panic_text = panic_text.clone();
        move |info| {
            if let Ok(mut text) = panic_text.lock() {
                *text = info.to_string();
            }
            default_hook(info);
        }
    }));

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("Boardroom v{}", env!("CARGO_PKG_VERSION")))
        .with_inner_size([1280.0, 900.0])
        // A Full HD laptop at 150% scaling has 1280 x 640 points left for it.
        .with_min_inner_size([980.0, 600.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON_PNG) {
        viewport = viewport.with_icon(icon);
    }
    let renderer = if graphics == Graphics::OpenGl { Renderer::Glow } else { Renderer::Wgpu };
    let mut options = eframe::NativeOptions { viewport, renderer, ..Default::default() };
    if let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.native_adapter_selector = Some(Arc::new(move |adapters, surface| {
            adapters
                .iter()
                .filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)))
                .filter_map(|a| Some((graphics.rank(a.get_info().device_type)?, a)))
                .min_by_key(|(rank, _)| *rank)
                .map(|(_, a)| a.clone())
                .ok_or_else(|| "no fitting graphics card found".to_string())
        }));
        // wgpu would try Vulkan first.
        if cfg!(windows) {
            setup.instance_descriptor.backends = Backends::from_env().unwrap_or(Backends::DX12);
        }
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        eframe::run_native(
            "Boardroom",
            options,
            Box::new(move |cc| {
                theme::apply(&cc.egui_ctx);
                Ok(Box::new(Window { app: app::App::new(cc), start, frames: 0 }))
            }),
        )
    }));
    match result {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err(panic_text.lock().map(|t| t.clone()).unwrap_or_default()),
    }
}

/// Starts the version an update just put in place.
pub fn start_new_version(exe: &Path) -> std::io::Result<()> {
    let mut command = Command::new(exe);
    // Graphics picked after a failed start are not for the new version, which
    // tries the default again.
    if std::env::var_os(ERRORS_VAR).is_some() {
        command.env_remove(GRAPHICS_VAR).env_remove(ERRORS_VAR);
    }
    command.spawn().map(drop)
}

/// Starts Boardroom again with other graphics; false when that isn't possible.
fn restart_with(graphics: Graphics, errors: &str) -> bool {
    // An environment variable can't hold a NUL.
    let errors = errors.replace('\0', "");
    std::env::current_exe()
        .and_then(|exe| {
            Command::new(exe)
                .args(std::env::args_os().skip(1))
                .env(GRAPHICS_VAR, graphics.name())
                .env(ERRORS_VAR, errors)
                .spawn()
        })
        .is_ok()
}
