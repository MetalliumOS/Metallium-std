//! The first MetalliumOS program written against std: the heap, collections, formatting, arguments, the environment and time.
use std::collections::HashMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn main() {
    let t0 = Instant::now();
    println!("hello from std on MetalliumOS");
    let args: Vec<String> = std::env::args().collect();
    println!("args: {args:?}");
    println!("HOME = {:?}", std::env::var("HOME"));
    let mut words: HashMap<String, usize> = HashMap::new();
    for w in "the quick brown fox jumps over the lazy dog the end".split(' ') {
        *words.entry(w.to_string()).or_default() += 1;
    }
    let mut v: Vec<_> = words.into_iter().collect();
    v.sort();
    println!("words: {v:?}");
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    println!("seconds since 1970: {}", since.as_secs());
    println!("pi is about {:.5}", std::f64::consts::PI);
    std::thread::sleep(std::time::Duration::from_millis(20));
    println!("took {:?}", t0.elapsed());
}
