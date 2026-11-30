mod overview;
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let started = std::time::Instant::now();
    tauri::Builder::default()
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
        .invoke_handler(tauri::generate_handler![app_ready, daemon_overview])
        .run(tauri::generate_context!())
        .expect("error while running Rook");
}
