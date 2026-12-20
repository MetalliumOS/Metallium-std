//! A child for stdcheck's process section: what it does is its first argument.
//!   echo WORDS...   print the words
//!   exit N          end with code N
//!   env KEY         print the variable and the working directory
//!   cat             copy standard input to standard output in capitals, then "cat: N bytes" on standard error
//!   big N           write N bytes of a pattern to standard output and a line to standard error
//!   panic           panic (the program aborts)
//!   sleep           sleep for a minute
//!   inherit         print a line to the parent's own standard output
use std::io::{Read, Write};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("echo") => println!("{}", args[2..].join(" ")),
        Some("exit") => std::process::exit(args[2].parse().unwrap()),
        Some("env") => println!("{} {}", std::env::var(&args[2]).unwrap_or_default(), std::env::current_dir().unwrap().display()),
        Some("cat") => {
            let (mut inp, mut out) = (std::io::stdin().lock(), std::io::stdout().lock());
            let (mut buf, mut total) = ([0u8; 1000], 0);
            loop {
                let n = inp.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                buf[..n].make_ascii_uppercase();
                out.write_all(&buf[..n]).unwrap();
                total += n;
            }
            out.flush().unwrap();
            eprintln!("cat: {total} bytes");
        }
        Some("big") => {
            let n: usize = args[2].parse().unwrap();
            let data: Vec<u8> = (0..n).map(|i| b'a' + (i % 26) as u8).collect();
            std::io::stdout().write_all(&data).unwrap();
            eprintln!("big: wrote {n}");
        }
        Some("panic") => panic!("stdchild panics on purpose"),
        Some("sleep") => std::thread::sleep(std::time::Duration::from_secs(60)),
        Some("inherit") => println!("stdchild: this line went straight to the parent's output"),
        _ => std::process::exit(99),
    }
}
