//! Stands for Karya Code's window in tests: each line of the input is a call that a person said yes to, or "stop". In no build
//! of the app or of the helper. The helper takes its word only when it is signed, or lies, as the app is.

use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ks_code_browser::{link, message};

fn main() {
    let folder = link::folder().unwrap();
    let mut over = Arc::new(AtomicBool::new(false));
    for line in std::io::stdin().lock().lines() {
        let said: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
        if said == "stop" {
            std::mem::take(&mut over).store(true, Ordering::Relaxed);
            println!("stopped");
            continue;
        }
        let call = message::call(said["tool"].as_str().unwrap(), &said["arguments"]).unwrap();
        match link::approve(&folder, said["answer"].as_str().unwrap(), &call) {
            Ok(held) => {
                let over = Arc::clone(&over);
                std::thread::spawn(move || held.wait(&|| over.load(Ordering::Relaxed)));
                println!("yes");
            }
            Err(e) => println!("{e}"),
        }
    }
}
