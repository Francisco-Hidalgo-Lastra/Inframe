mod api;
mod bincache;
mod catalog;
mod inventory;
mod market;
mod memory;
mod model;
mod probe;
mod rewards;
mod traders;
mod trades;
mod trends;
mod ui;
mod weapons;
mod wfm;
mod world;

fn main() -> eframe::Result {
    // `inframe --dump <file>` fetches the inventory without opening a window.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--dump") {
        let out = args.get(2).cloned().unwrap_or_else(|| "inventory.json".into());
        match api::Fetcher::default().fetch() {
            Ok(json) => {
                std::fs::write(&out, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
                println!("wrote {out}");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("error: {e:#}");
                std::process::exit(1);
            }
        }
    }

    // `inframe --probe` records where relic rewards sit in game memory.
    if args.get(1).map(String::as_str) == Some("--probe") {
        if let Err(e) = probe::run() {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
        std::process::exit(0);
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Inframe")
            .with_app_id("inframe")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native("Inframe", options, Box::new(|cc| Ok(Box::new(ui::App::new(cc)))))
}
