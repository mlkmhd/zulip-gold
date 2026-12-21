use std::io;

fn main() -> io::Result<()> {
    let input = io::stdin().lock();
    let output = io::BufWriter::new(io::stdout().lock());
    _zulip_backend::event_storage_worker::serve(input, output)
}
