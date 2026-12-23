use std::path::PathBuf;

#[derive(Default)]
pub struct Options {
    pub local: bool,
    pub open: bool,
    pub paths: Vec<PathBuf>,
}

pub fn parse() -> Options {
    let mut options = Options::default();
    let mut args = std::env::args_os().skip(1);
    for arg in args.by_ref() {
        if arg == "--" {
            break;
        }
        if arg == "--local" {
            options.local = true;
        } else if arg == "--open" {
            options.open = true;
        } else {
            options.paths.push(PathBuf::from(arg));
        }
    }
    options.paths.extend(args.map(PathBuf::from));
    options
}
