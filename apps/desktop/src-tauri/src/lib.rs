mod board;
mod overview;
mod plans;
mod ready;

fn bench_mode() -> bool {
    ready::bench_enabled(std::env::var("ROOK_BENCH").ok().as_deref())
}

#[tauri::command]
fn app_ready(ms: u64) {
    if bench_mode() {
        println!("{}", ready::ready_line(ms));
    }
}

/// Read-only daemon overview for the UI. Runs the blocking IPC off the async runtime.
#[tauri::command]
async fn daemon_overview() -> overview::Overview {
    let socket = match rook_client::paths::Paths::resolve() {
        Ok(p) => p.socket(),
        Err(e) => {
            return overview::Overview {
                error: Some(e.to_string()),
                ..Default::default()
            };
        }
    };
    tauri::async_runtime::spawn_blocking(move || overview::fetch(&socket))
        .await
        .unwrap_or_else(|e| overview::Overview {
            error: Some(e.to_string()),
            ..Default::default()
        })
}

/// The latest plan-window readings (`usage.plans`). Runs the blocking IPC off the async runtime.
#[tauri::command]
async fn usage_plans() -> Result<serde_json::Value, String> {
    let socket = rook_client::paths::Paths::resolve()
        .map_err(|e| e.to_string())?
        .socket();
    tauri::async_runtime::spawn_blocking(move || plans::fetch(&socket))
        .await
        .map_err(|e| e.to_string())?
}

/// The running board watcher's stop flag; a new watch replaces the old one.
#[derive(Default)]
struct Watcher(std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>);

/// Stream the live board to the WebView through `on_event` until the page asks again or closes.
#[tauri::command]
fn board_watch(watcher: tauri::State<'_, Watcher>, on_event: tauri::ipc::Channel<board::Msg>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let previous = watcher
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(stop.clone());
    if let Some(old) = previous {
        old.store(true, Ordering::Relaxed);
    }
    std::thread::spawn(move || match rook_client::paths::Paths::resolve() {
        Ok(paths) => board::watch(&paths.socket(), &stop, |m| on_event.send(m).is_ok()),
        Err(e) => {
            let _ = on_event.send(board::Msg::Offline {
                error: Some(e.to_string()),
            });
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let started = std::time::Instant::now();
    tauri::Builder::default()
        .manage(Watcher::default())
        .setup(move |_app| {
            if bench_mode() {
                eprintln!("{}", ready::setup_line(started.elapsed().as_millis()));
            }
            Ok(())
        })
        .on_page_load(|_webview, payload| {
            if bench_mode() {
                let event = match payload.event() {
                    tauri::webview::PageLoadEvent::Started => "started",
                    tauri::webview::PageLoadEvent::Finished => "finished",
                };
                eprintln!("{}", ready::page_load_line(event, payload.url().as_str()));
            }
        })
        .invoke_handler(tauri::generate_handler![
            app_ready,
            daemon_overview,
            board_watch,
            usage_plans
        ])
        .run(tauri::generate_context!())
        .expect("error while running Rook");
}
