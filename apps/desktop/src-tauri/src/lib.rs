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
        .invoke_handler(tauri::generate_handler![app_ready])
        .run(tauri::generate_context!())
        .expect("error while running Rook");
}
