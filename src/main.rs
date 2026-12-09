//! `swf-thumbnailer`: a freedesktop.org thumbnailer for Adobe Flash movies.
//!
//! The movie is played for a few seconds of movie time in Ruffle
//! (<https://ruffle.rs>), with sound, networking and file access disabled. A
//! frame is captured every quarter of a second and the most representative
//! one (see [`select`]) is written out as a PNG no larger than the requested
//! size.

mod navigator;
mod render;
mod select;
mod swf_header;

use std::ffi::OsString;
use std::fmt::Display;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use image::{DynamicImage, ImageFormat, RgbaImage};
use ruffle_core::tag_utils::SwfMovieData;

use crate::select::{Candidate, Selector};

/// File managers give up on slow thumbnailers (KDE kills them 5 s after it
/// starts on a file), so the movie stops playing after this much real time...
const PLAY_BUDGET: Duration = Duration::from_millis(2500);

/// ...and, should Ruffle get stuck, whatever was captured by this time is
/// written out and the process ends.
const HARD_DEADLINE: Duration = Duration::from_millis(4000);

const DEFAULT_SIZE: u32 = 256;
const MAX_SIZE: u32 = 4096;
const DEFAULT_SECONDS: f64 = 3.0;
const MAX_SECONDS: f64 = 60.0;

const USAGE: &str = "\
Usage: swf-thumbnailer [OPTIONS] <INPUT> <OUTPUT>

Renders a PNG thumbnail of an Adobe Flash movie (SWF) with Ruffle.

Arguments:
  <INPUT>   SWF file to read (a path or a file:// URI)
  <OUTPUT>  PNG file to write

Options:
  -s, --size <PIXELS>    Largest side of the thumbnail [default: 256]
  -t, --time <SECONDS>   How much of the movie to play while looking for a
                         representative frame; 0 takes the first frame
                         [default: 3]
  -v, --verbose          Report what is going on on stderr
  -h, --help             Print this help
  -V, --version          Print the version

Exits with status 0 if it wrote a thumbnail, 1 if it could not (the file is
not a movie, Ruffle failed, or the movie shows nothing but a blank stage),
and 2 on bad usage.
";

struct Args {
    input: PathBuf,
    output: PathBuf,
    size: u32,
    seconds: f64,
    verbose: bool,
}

enum Command {
    Run(Args),
    Exit,
}

fn main() {
    let start = Instant::now();
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run(args)) => args,
        Ok(Command::Exit) => return,
        Err(message) => {
            eprintln!("swf-thumbnailer: {message}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let log = Log {
        verbose: args.verbose,
        start,
    };
    let output = Arc::new(Output {
        path: args.output.clone(),
        selector: Mutex::default(),
    });

    let watchdog_output = output.clone();
    std::thread::spawn(move || {
        std::thread::sleep(HARD_DEADLINE.saturating_sub(start.elapsed()));
        watchdog_output.finish(Some("timed out".to_owned()), log);
    });

    // Ruffle reports some failures by panicking; the panic message itself is
    // printed by the default hook.
    let error = match catch_unwind(AssertUnwindSafe(|| run(&args, start, &output, log))) {
        Ok(Ok(())) => None,
        Ok(Err(message)) => Some(message),
        Err(_) => Some("Ruffle crashed".to_owned()),
    };
    output.finish(error.map(|e| format!("{}: {e}", args.input.display())), log);
}

fn run(args: &Args, start: Instant, output: &Output, log: Log) -> Result<(), String> {
    let data = std::fs::read(&args.input).map_err(|e| format!("cannot read it: {e}"))?;
    swf_header::check(&data)?;
    let url = file_url(&args.input)?;

    // Setting up the GPU and decompressing the movie both take a while, so
    // they run side by side.
    let (gpu, movie) = std::thread::scope(|scope| {
        let gpu = scope.spawn(render::Gpu::new);
        let movie = SwfMovieData::from_data(&data, url, None, None)
            .map_err(|e| format!("not a valid SWF file: {e}"));
        let gpu = gpu
            .join()
            .unwrap_or_else(|_| Err("GPU setup crashed".to_owned()));
        (gpu, movie)
    });
    drop(data);
    let movie = movie?;
    let gpu = gpu?;
    log.info(format_args!(
        "SWF version {}, ActionScript {}, {}x{} px, {} fps, {} frames; rendering on {}",
        movie.version(),
        if movie.is_action_script_3() { 3 } else { 2 },
        movie.width().to_pixels(),
        movie.height().to_pixels(),
        movie.frame_rate().to_f64(),
        movie.num_frames(),
        gpu.describe(),
    ));

    let settings = render::Settings {
        size: args.size,
        seconds: args.seconds,
        deadline: start + PLAY_BUDGET,
    };
    render::play(&gpu, movie, &settings, log, |candidate| {
        output.offer(candidate)
    })
}

/// The thumbnail being chosen, shared with the watchdog thread so that it can
/// write out the best frame so far if the movie takes too long.
struct Output {
    path: PathBuf,
    selector: Mutex<Selector>,
}

impl Output {
    fn offer(&self, candidate: Candidate) {
        let mut selector = self.selector.lock().unwrap_or_else(PoisonError::into_inner);
        selector.offer(candidate);
    }

    /// Writes out the chosen frame, if any, and exits. Whichever of the main
    /// thread and the watchdog gets here first does so while holding the lock,
    /// so the other one waits until the process is gone.
    fn finish(&self, error: Option<String>, log: Log) -> ! {
        let selector = self.selector.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(error) = error {
            eprintln!("swf-thumbnailer: {error}");
        }
        let status = match selector.chosen() {
            Some(chosen) => match write_png(&chosen.image, &self.path) {
                Ok(()) => {
                    log.info(format_args!(
                        "wrote frame {} (detail {:.2} of at most {:.2} seen) to {}",
                        chosen.frame,
                        chosen.detail,
                        selector.max_detail(),
                        self.path.display()
                    ));
                    0
                }
                Err(e) => {
                    eprintln!("swf-thumbnailer: {e}");
                    1
                }
            },
            None => {
                eprintln!(
                    "swf-thumbnailer: no thumbnail: the movie showed nothing but a blank stage"
                );
                1
            }
        };
        // Skip the exit handlers: GPU drivers can hang in theirs if another
        // thread is still busy rendering, and the kernel cleans up anyway.
        // SAFETY: `_exit` is always safe to call; it just ends the process.
        unsafe { libc::_exit(status) }
    }
}

/// Writes RGB if the frame is opaque, as it usually is, to keep PNGs small.
fn write_png(image: &RgbaImage, path: &Path) -> Result<(), String> {
    let result = if image.pixels().all(|p| p.0[3] == u8::MAX) {
        DynamicImage::ImageRgba8(image.clone())
            .into_rgb8()
            .save_with_format(path, ImageFormat::Png)
    } else {
        image.save_with_format(path, ImageFormat::Png)
    };
    result.map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn file_url(path: &Path) -> Result<String, String> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("cannot resolve the path: {e}"))?;
    url::Url::from_file_path(&path)
        .map(String::from)
        .map_err(|()| format!("cannot make a URL of {}", path.display()))
}

#[derive(Clone, Copy)]
pub struct Log {
    verbose: bool,
    start: Instant,
}

impl Log {
    pub fn info(&self, message: impl Display) {
        if self.verbose {
            let ms = self.start.elapsed().as_millis();
            eprintln!("swf-thumbnailer: [{ms:>4} ms] {message}");
        }
    }
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut size = DEFAULT_SIZE;
    let mut seconds = DEFAULT_SECONDS;
    let mut verbose = false;
    let mut positional = Vec::new();
    let mut options_ended = false;

    while let Some(arg) = args.next() {
        let text = arg.to_str().unwrap_or_default();
        if options_ended || !text.starts_with('-') || text == "-" {
            positional.push(arg);
            continue;
        }
        // Accept both `--size 256` and `--size=256`.
        let (name, inline_value) = match text.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (text, None),
        };
        let mut value = || {
            inline_value
                .clone()
                .or_else(|| args.next().and_then(|v| v.into_string().ok()))
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match name {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(Command::Exit);
            }
            "-V" | "--version" => {
                println!("swf-thumbnailer {}", env!("CARGO_PKG_VERSION"));
                return Ok(Command::Exit);
            }
            "-v" | "--verbose" => verbose = true,
            "-s" | "--size" => {
                let value = value()?;
                size = value
                    .parse()
                    .ok()
                    .filter(|size| (1..=MAX_SIZE).contains(size))
                    .ok_or_else(|| {
                        format!("{name} takes a whole number of pixels from 1 to {MAX_SIZE}, not {value:?}")
                    })?;
            }
            "-t" | "--time" => {
                let value = value()?;
                seconds = value
                    .parse()
                    .ok()
                    .filter(|seconds| (0.0..=MAX_SECONDS).contains(seconds))
                    .ok_or_else(|| {
                        format!("{name} takes a number of seconds from 0 to {MAX_SECONDS}, not {value:?}")
                    })?;
            }
            "--" => options_ended = true,
            _ => return Err(format!("unknown option {text}")),
        }
    }

    let [input, output] = <[OsString; 2]>::try_from(positional)
        .map_err(|_| "expected an input and an output file".to_owned())?;
    Ok(Command::Run(Args {
        input: input_path(input)?,
        output: PathBuf::from(output),
        size,
        seconds,
        verbose,
    }))
}

/// Thumbnailer specs allow the input as a `file://` URI as well as a path.
fn input_path(arg: OsString) -> Result<PathBuf, String> {
    match arg.to_str() {
        Some(uri) if uri.starts_with("file://") => url::Url::parse(uri)
            .ok()
            .and_then(|url| url.to_file_path().ok())
            .ok_or_else(|| format!("not a local file: {uri}")),
        _ => Ok(PathBuf::from(arg)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        match parse_args(args.iter().map(OsString::from))? {
            Command::Run(args) => Ok(args),
            Command::Exit => Err("exited".to_owned()),
        }
    }

    #[test]
    fn parses_the_thumbnailer_command_line() {
        let args = parse(&["-s", "128", "/tmp/in.swf", "/tmp/out.png"]).unwrap();
        assert_eq!(args.size, 128);
        assert_eq!(args.seconds, DEFAULT_SECONDS);
        assert_eq!(args.input, PathBuf::from("/tmp/in.swf"));
        assert_eq!(args.output, PathBuf::from("/tmp/out.png"));
    }

    #[test]
    fn parses_long_options_and_uris() {
        let args = parse(&[
            "--size=512",
            "--time",
            "0",
            "-v",
            "file:///tmp/My%20Movie.swf",
            "out.png",
        ])
        .unwrap();
        assert_eq!((args.size, args.seconds, args.verbose), (512, 0.0, true));
        assert_eq!(args.input, PathBuf::from("/tmp/My Movie.swf"));
    }

    #[test]
    fn files_may_start_with_a_dash_after_double_dash() {
        let args = parse(&["--", "-in.swf", "-out.png"]).unwrap();
        assert_eq!(args.input, PathBuf::from("-in.swf"));
    }

    #[test]
    fn rejects_bad_usage() {
        assert!(parse(&["in.swf"]).is_err());
        assert!(parse(&["in.swf", "out.png", "extra"]).is_err());
        assert!(parse(&["-s", "0", "in.swf", "out.png"]).is_err());
        assert!(parse(&["-s", "big", "in.swf", "out.png"]).is_err());
        assert!(parse(&["-t", "-1", "in.swf", "out.png"]).is_err());
        assert!(parse(&["--frobnicate", "in.swf", "out.png"]).is_err());
        assert!(parse(&["in.swf", "out.png", "-s"]).is_err());
    }
}
