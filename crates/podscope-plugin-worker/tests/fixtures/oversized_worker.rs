// Test-only subprocess: emit an invalid frame length and stay alive.
use std::io::Write;

fn main() {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&u32::MAX.to_be_bytes()).unwrap();
    stdout.flush().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(60));
}
