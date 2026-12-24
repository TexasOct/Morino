//! Opt-in diagnostic: real TerminalPanel scene construction and native offscreen rendering.
//! `cargo run -p octarium-ui-terminal --example scroll_latency`
//! Offscreen readback is NOT native-window presentation latency.
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::Dimensions as _,
    term::Config,
    vte::ansi::{Processor, Rgb},
};
use gpui_kit::{AppContext as _, HeadlessAppContext, px, size, test::TestWindowExt as _};
use octarium_domain::workspace::WorkspaceTerminalId;
use octarium_sync::PoisonExt;
use octarium_ui_terminal::{
    TerminalPanel,
    runtime::{TerminalFactory, TerminalRuntime, TerminalSize},
};

struct Events;
impl EventListener for Events {
    fn send_event(&self, _: Event) {}
}
struct Runtime {
    term: Mutex<Term<Events>>,
    changed: AtomicBool,
    closed: AtomicBool,
    wait_ns: AtomicU64,
    held_ns: AtomicU64,
}
impl TerminalRuntime for Runtime {
    type Events = Events;
    fn with_term<T>(&self, f: impl FnOnce(&mut Term<Events>) -> T) -> T {
        let start = Instant::now();
        let mut term = self.term.lock_or_recover();
        self.wait_ns
            .fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        let start = Instant::now();
        let result = f(&mut term);
        self.held_ns
            .fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        result
    }
    fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
    fn title(&self) -> String {
        "Synthetic native TUI".into()
    }
    fn set_default_colors(&self, _: Rgb, _: Rgb) {}
    fn default_color(index: usize, defaults: [Rgb; 2]) -> Rgb {
        if index == 0 { defaults[1] } else { defaults[0] }
    }
    fn error(&self) -> Option<String> {
        None
    }
    fn exited(&self) -> bool {
        false
    }
    fn cleanup_finished(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    fn write(&self, _: Vec<u8>) -> Result<(), String> {
        Ok(())
    }
    fn resize(&self, size: TerminalSize) -> Result<(), String> {
        self.with_term(|term| term.resize(size));
        Ok(())
    }
    fn request_shutdown(&self) {
        self.closed.store(true, Ordering::Release);
    }
    fn shutdown_until(&self, _: Instant) -> Result<(), String> {
        self.request_shutdown();
        Ok(())
    }
}
struct Factory(Arc<Runtime>);
impl TerminalFactory for Factory {
    type Runtime = Runtime;
    fn spawn(self, _: &Path) -> Result<Arc<Runtime>, String> {
        Ok(self.0)
    }
}
fn percentiles(samples: &mut [f64]) -> (f64, f64, f64) {
    samples.sort_by(f64::total_cmp);
    (
        samples[samples.len() / 2],
        samples[samples.len() * 95 / 100],
        samples[samples.len() - 1],
    )
}
fn main() {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(()),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|app| {
        gpui_kit::init(app);
        octarium_ui_theme::register_themes(app);
    });
    for (width, height) in [(900., 600.), (1600., 1000.), (2400., 1400.)] {
        let runtime = Arc::new(Runtime {
            term: Mutex::new(Term::new(
                Config::default(),
                &TerminalSize::default(),
                Events,
            )),
            changed: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            wait_ns: AtomicU64::new(0),
            held_ns: AtomicU64::new(0),
        });
        let supplied = runtime.clone();
        let handle = cx
            .open_window(size(px(width), px(height)), move |window, app| {
                app.new(|cx| {
                    TerminalPanel::new(
                        WorkspaceTerminalId::new(),
                        PathBuf::from("/"),
                        Factory(supplied),
                        window,
                        cx,
                    )
                })
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, app| window.render_frame(app))
            .unwrap();
        let (columns, rows) = runtime.with_term(|term| (term.columns(), term.screen_lines()));
        let mut content = String::new();
        for row in 0..500 {
            content.push_str(&format!("\x1b[38;5;{}m", 30 + row % 16));
            for col in 0..columns.saturating_sub(1) {
                content.push((b'!' + ((row + col) % 90) as u8) as char);
            }
            content.push_str("\r\n");
        }
        runtime.with_term(|term| {
            let mut parser: Processor = Processor::new();
            parser.advance(term, content.as_bytes());
        });
        cx.update_window(handle.into(), |_, window, app| window.render_frame(app))
            .unwrap();
        let _ = cx.capture_screenshot(handle.into()).unwrap();
        runtime.wait_ns.store(0, Ordering::Relaxed);
        runtime.held_ns.store(0, Ordering::Relaxed);
        let mut scene = Vec::new();
        let mut raster = Vec::new();
        for i in 0..40 {
            runtime
                .with_term(|term| term.scroll_display(alacritty_terminal::grid::Scroll::Delta(1)));
            let start = Instant::now();
            cx.update_window(handle.into(), |_, window, app| window.render_frame(app))
                .unwrap();
            scene.push(start.elapsed().as_secs_f64() * 1000.);
            if i < 10 {
                let start = Instant::now();
                let _ = cx.capture_screenshot(handle.into()).unwrap();
                raster.push(start.elapsed().as_secs_f64() * 1000.);
            }
        }
        println!(
            "native full TerminalPanel {width}x{height} grid={columns}x{rows}: scene_ms(p50,p95,max)={:?}; offscreen_GPU_readback_ms={:?}; term_wait_total_ms={:.3}; term_hold_total_ms={:.3}",
            percentiles(&mut scene),
            percentiles(&mut raster),
            runtime.wait_ns.load(Ordering::Relaxed) as f64 / 1e6,
            runtime.held_ns.load(Ordering::Relaxed) as f64 / 1e6
        );
        runtime.request_shutdown();
    }
}
