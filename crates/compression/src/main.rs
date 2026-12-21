use aixkom_compression::{Error, Request, execute, failure};
use std::{
    env, fs,
    io::{self, Write},
};
fn main() {
    let mut stdout = io::stdout().lock();
    let mut emit = |v| {
        let _ = writeln!(stdout, "{v}");
        let _ = stdout.flush();
    };
    let read = (|| -> Result<Request, Error> {
        let path = env::args_os()
            .nth(1)
            .ok_or("用法：aixkom-compression <request.json>")?;
        Ok(serde_json::from_str(
            fs::read_to_string(path)?.trim_start_matches('\u{feff}'),
        )?)
    })();
    std::process::exit(match read {
        Ok(job) => execute(job, &|| false, &mut emit),
        Err(e) => failure(&e.to_string(), &mut emit),
    })
}
