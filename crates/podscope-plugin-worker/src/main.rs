fn main() {
    if let Err(error) =
        podscope_plugin_worker::run_once(std::io::stdin().lock(), std::io::stdout().lock())
    {
        eprintln!("Plugin worker failed: {error:#}");
        std::process::exit(1);
    }
}
