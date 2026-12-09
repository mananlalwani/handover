use std::{env, process, thread, time::Duration};

use handover_google_messages::native;
use tokio::io::{stdin, stdout};

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let (timeout, is_setup) = match args.as_slice() {
        [flag] if flag == "--local-setup" => (Duration::from_secs(5 * 60), true),
        [flag] if flag == "--local-read-only" => (Duration::from_secs(30), false),
        _ => {
            eprintln!("invalid_arguments");
            process::exit(2);
        }
    };
    // Tokio's stdin reader may block in an OS read that cancellation cannot stop.
    thread::spawn(move || {
        thread::sleep(timeout);
        process::exit(124);
    });
    let result = if is_setup {
        native::run_local_setup(stdin(), stdout()).await
    } else {
        native::run_local_read_only(stdin(), stdout()).await
    };
    process::exit(if result.is_ok() { 0 } else { 1 });
}
