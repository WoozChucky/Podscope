// Test-only subprocess: report whether the parent leaked a known environment key.
use std::io::{Read, Write};

fn main() {
    let mut input = std::io::stdin().lock();
    let mut size = [0u8; 4];
    input.read_exact(&mut size).unwrap();
    let mut body = vec![0u8; u32::from_be_bytes(size) as usize];
    input.read_exact(&mut body).unwrap();
    let text = if std::env::var_os("PODSCOPE_TEST_LEAK").is_some() {
        "leaked"
    } else {
        "cleared"
    };
    let response =
        format!(r#"{{"ok":true,"document":{{"components":[{{"type":"text","text":"{text}"}}]}}}}"#);
    let mut output = std::io::stdout().lock();
    output
        .write_all(&(response.len() as u32).to_be_bytes())
        .unwrap();
    output.write_all(response.as_bytes()).unwrap();
    output.flush().unwrap();
}
