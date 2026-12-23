// Test-only subprocess: it never answers. Not shipped with the application.
fn main() {
    std::thread::sleep(std::time::Duration::from_secs(60));
}
