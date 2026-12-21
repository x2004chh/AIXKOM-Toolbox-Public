fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let result = (|| {
        if args.len() != 3 {
            return Err("expected profile, proxy u16, fixture u16".into());
        }
        aixkom_dedicated_session::offline::probe(
            std::path::Path::new(&args[0]),
            args[1].parse()?,
            args[2].parse()?,
        )
    })();
    match result {
        Ok(value) => println!("{value}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
