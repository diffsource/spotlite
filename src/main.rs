#![windows_subsystem = "windows"]

mod catalog;
mod input;
mod settings;
mod ui;
mod update;
mod win;

use catalog::{Kind, search};
use std::collections::HashMap;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--selftest") {
        std::process::exit(selftest());
    }
    if args.iter().any(|a| a == "--update") {
        // Console test of the full self-update: check, download, verify, swap the exe.
        match update::run(|v| println!("downloading {v}")) {
            Ok(Some(v)) => println!("updated to {v}"),
            Ok(None) => println!("up to date ({})", update::CURRENT),
            Err(e) => {
                println!("update failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    // After a self-update the old process may still be quitting: wait for it up to 10 s.
    let tries = if args.iter().any(|a| a == "--restarted") { 100 } else { 1 };
    if !(0..tries).any(|i| {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        win::single_instance()
    }) {
        return;
    }
    update::clean_up();
    // `--show [query]` opens the bar right away (handy for screenshots / testing).
    let show_now = args.iter().position(|a| a == "--show").map(|i| args.get(i + 1).cloned().unwrap_or_default());
    ui::run(show_now, args.iter().any(|a| a == "--settings"));
}

/// `spotlite.exe --selftest`: real index build, timings, icon load. Exit code 0 = pass.
fn selftest() -> i32 {
    let t = std::time::Instant::now();
    let items = catalog::build(&catalog::IndexOptions::default());
    let apps = items.iter().filter(|i| i.kind == Kind::App).count();
    println!("indexed {} items ({apps} apps) in {} ms", items.len(), t.elapsed().as_millis());
    catalog::save_cache(&items);
    let t = std::time::Instant::now();
    let cached = catalog::read_cache().map_or(0, |c| c.len());
    println!("cache: {cached} items loaded in {} ms", t.elapsed().as_millis());
    for (mode, prismatic) in [("liquid glass", false), ("prismatic glass", true)] {
        if let Some((cap, render)) = ui::bench_glass(prismatic) {
            println!("{mode}: snapshot+blur {cap} ms, render {render} ms");
        }
    }
    let usage = HashMap::new();
    for q in ["rech", "note", "rechner", "einst", "code", "down", "vsc"] {
        let t = std::time::Instant::now();
        let hits = search(&items, q, 8, &usage);
        let us = t.elapsed().as_micros();
        let names: Vec<String> = hits.iter().map(|&i| format!("{} [{:?}]", items[i].name, items[i].kind)).collect();
        println!("'{q}' {us} us: {}", names.join(" | "));
        for &i in &hits {
            let t = std::time::Instant::now();
            let ok = win::icon_bitmap(&items[i].shell_path(), 32).is_some();
            let ms = t.elapsed().as_millis();
            if ms > 50 || !ok {
                println!("  slow/failed icon {ms} ms ok={ok}: {}", items[i].target);
            }
        }
    }
    let Some(app) = items.iter().find(|i| i.kind == Kind::App) else {
        println!("FAIL: no apps found");
        return 1;
    };
    if win::icon_bitmap(&app.shell_path(), 32).is_none() {
        println!("FAIL: icon load for {}", app.name);
        return 1;
    }
    println!("ok");
    0
}
