//! Find songs whose tags can't be read or written back (works on temporary copies):
//! `cargo run -p md98-core --example tagcheck -- <music folder> <scratch folder>`
use md98_core::{extras, tags};
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let files = extras::walk_audio(Path::new(&a[0]), extras::AUDIO_EXT, &[]);
    let tmp = Path::new(&a[1]);
    let (mut unread, mut unwritten) = (0, 0);
    for p in &files {
        let t = tmp.join(format!("t{}", md98_core::paths::ext_lower(p)));
        std::fs::copy(p, &t).unwrap();
        if tags::duration(p).is_none() {
            unread += 1;
            println!("READ  {}", p.display());
        }
        if let Err(e) = tags::write_gain(&t, -3.0, 0.9) {
            unwritten += 1;
            println!("WRITE {}: {e}", p.display());
        } else if tags::duration(&t).is_none() {
            println!("BROKE {}", p.display());
        }
        let _ = std::fs::remove_file(&t);
    }
    println!("{} files, {unread} unreadable, {unwritten} can't be written", files.len());
}
