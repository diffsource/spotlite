#![windows_subsystem = "windows"]

mod catalog;
mod input;
mod settings;
mod ui;
mod win;

use catalog::{Kind, search};
use std::collections::HashMap;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--selftest") {
        std::process::exit(selftest());
    }
    if !win::single_instance() {
        return;
    }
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
    if let Some((cap, render)) = ui::bench_glass() {
        println!("liquid glass: snapshot+blur {cap} ms, render {render} ms");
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
