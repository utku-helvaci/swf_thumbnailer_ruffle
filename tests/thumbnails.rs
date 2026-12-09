//! End-to-end tests: build small movies, run the thumbnailer on them, and look
//! at the PNGs it writes.
//!
//! Rendering needs a GPU, or a software Vulkan or OpenGL driver. Without one
//! the tests that render are skipped, with a note on stderr.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use image::{Rgb, RgbImage};
use ruffle_core::swf::{
    self, AudioCompression, CharacterId, Color, Compression, FillStyle, Fixed8, Header, Matrix,
    PlaceObject, PlaceObjectAction, Point, PointDelta, Rectangle, Shape, ShapeFlag, ShapeRecord,
    ShapeStyles, SoundFormat, SoundStreamHead, StyleChangeData, Tag, Twips,
};

const BLUE: Color = Color::from_rgb(0x0000ff, 255);
const RED: Color = Color::from_rgb(0xff0000, 255);
const GREEN: Color = Color::from_rgb(0x00ff00, 255);

/// AVM1 `stop()`, then the end of the action list.
const STOP: &[u8] = &[0x07, 0x00];

/// The tags of a 550x400 movie on a blue stage, given those of each frame.
fn movie(compression: Compression, frames: Vec<Vec<Tag<'_>>>) -> Vec<u8> {
    let header = Header {
        compression,
        // LZMA compression came with SWF 13.
        version: if compression == Compression::Lzma {
            13
        } else {
            10
        },
        stage_size: Rectangle {
            x_min: Twips::ZERO,
            x_max: Twips::from_pixels(550.0),
            y_min: Twips::ZERO,
            y_max: Twips::from_pixels(400.0),
        },
        frame_rate: Fixed8::from_f64(24.0),
        num_frames: frames.len() as u16,
    };
    let mut tags = vec![Tag::SetBackgroundColor(BLUE)];
    for frame in frames {
        tags.extend(frame);
        tags.push(Tag::ShowFrame);
    }
    let mut data = Vec::new();
    swf::write_swf(&header, &tags, &mut data).expect("cannot write a test movie");
    data
}

/// Defines a filled square with its top left corner at (`x`, `y`).
fn square(id: CharacterId, color: Color, x: f64, y: f64, side: f64) -> Tag<'static> {
    let bounds = Rectangle {
        x_min: Twips::from_pixels(x),
        x_max: Twips::from_pixels(x + side),
        y_min: Twips::from_pixels(y),
        y_max: Twips::from_pixels(y + side),
    };
    let edge = |dx, dy| ShapeRecord::StraightEdge {
        delta: PointDelta::from_pixels(dx, dy),
    };
    Tag::DefineShape(Box::new(Shape {
        version: 1,
        id,
        shape_bounds: bounds,
        edge_bounds: bounds,
        flags: ShapeFlag::empty(),
        styles: ShapeStyles {
            fill_styles: vec![FillStyle::Color(color)],
            line_styles: vec![],
        },
        shape: vec![
            ShapeRecord::StyleChange(Box::new(StyleChangeData {
                move_to: Some(Point::from_pixels(x, y)),
                fill_style_0: None,
                fill_style_1: Some(1),
                line_style: None,
                new_styles: None,
            })),
            edge(side, 0.0),
            edge(0.0, side),
            edge(-side, 0.0),
            edge(0.0, -side),
        ],
    }))
}

fn place(id: CharacterId, depth: u16) -> Tag<'static> {
    Tag::PlaceObject(Box::new(PlaceObject {
        version: 2,
        action: PlaceObjectAction::Place(id),
        depth,
        matrix: Some(Matrix::IDENTITY),
        color_transform: None,
        ratio: None,
        name: None,
        clip_depth: None,
        class_name: None,
        filters: None,
        background_color: None,
        blend_mode: None,
        clip_actions: None,
        has_image: false,
        is_bitmap_cached: None,
        is_visible: None,
        amf_data: None,
    }))
}

/// A red square in the middle of the stage.
fn red_square() -> Vec<Tag<'static>> {
    vec![square(1, RED, 175.0, 100.0, 200.0), place(1, 1)]
}

/// A scratch directory for one test.
struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "swf-thumbnailer-test-{}-{test}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Set SWF_THUMBNAILER_KEEP_TEST_FILES to look at the movies and
        // thumbnails afterwards.
        if std::env::var_os("SWF_THUMBNAILER_KEEP_TEST_FILES").is_some() {
            eprintln!("kept {}", self.0.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn thumbnailer(args: &[&str], input: &Path, output: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_swf-thumbnailer"))
        .args(args)
        .arg(input)
        .arg(output)
        .output()
        .expect("cannot run the thumbnailer")
}

/// Runs the thumbnailer and loads the thumbnail, or returns `None` if there is
/// no GPU to render on.
fn render(args: &[&str], input: &Path, output: &Path) -> Option<RgbImage> {
    let result = thumbnailer(args, input, output);
    let stderr = String::from_utf8_lossy(&result.stderr);
    if stderr.contains("no usable GPU") {
        eprintln!("skipped: no GPU to render on ({})", stderr.trim());
        return None;
    }
    assert!(result.status.success(), "thumbnailer failed: {stderr}");
    Some(image::open(output).expect("not a PNG").into_rgb8())
}

/// Checks that a pixel is close to a colour (edges are anti-aliased, and GPUs
/// round differently).
fn assert_colour(image: &RgbImage, x: u32, y: u32, expected: Color) {
    let Rgb([r, g, b]) = *image.get_pixel(x, y);
    let close = |a: u8, b: u8| a.abs_diff(b) <= 8;
    assert!(
        close(r, expected.r) && close(g, expected.g) && close(b, expected.b),
        "pixel ({x}, {y}) is #{r:02x}{g:02x}{b:02x}, expected #{:02x}{:02x}{:02x}",
        expected.r,
        expected.g,
        expected.b
    );
}

#[test]
fn renders_movies_with_every_compression() {
    let scratch = Scratch::new("compression");
    for (name, compression) in [
        ("uncompressed", Compression::None),
        ("zlib", Compression::Zlib),
        ("lzma", Compression::Lzma),
    ] {
        let input = scratch.write(
            &format!("{name}.swf"),
            &movie(compression, vec![red_square()]),
        );
        let Some(image) = render(&[], &input, &scratch.path(&format!("{name}.png"))) else {
            return;
        };
        // 550x400 scaled to fit 256x256.
        assert_eq!(image.dimensions(), (256, 186), "{name}");
        assert_colour(&image, 128, 93, RED);
        assert_colour(&image, 4, 4, BLUE);
    }
}

#[test]
fn fits_the_requested_size() {
    let scratch = Scratch::new("size");
    let input = scratch.write("movie.swf", &movie(Compression::Zlib, vec![red_square()]));
    for (size, expected) in [("64", (64, 47)), ("1024", (1024, 745))] {
        let Some(image) = render(&["-s", size], &input, &scratch.path("movie.png")) else {
            return;
        };
        assert_eq!(image.dimensions(), expected);
    }
}

#[test]
fn skips_a_blank_first_frame() {
    let scratch = Scratch::new("blank-first-frame");
    let mut second_frame = red_square();
    second_frame.push(Tag::DoAction(STOP));
    let input = scratch.write(
        "movie.swf",
        &movie(Compression::Zlib, vec![vec![], second_frame]),
    );
    let Some(image) = render(&[], &input, &scratch.path("movie.png")) else {
        return;
    };
    assert_colour(&image, 128, 93, RED);

    // Asked for the first frame only, there is nothing to show.
    let output = scratch.path("first-frame.png");
    let result = thumbnailer(&["--time", "0"], &input, &output);
    if !String::from_utf8_lossy(&result.stderr).contains("no usable GPU") {
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&result.stderr).contains("blank stage"));
        assert!(!output.exists());
    }
}

#[test]
fn plays_movies_with_a_soundtrack() {
    // Flash keeps the timeline in step with its "stream" sound. There is no
    // sound output here, so the movie must not wait for one.
    let scratch = Scratch::new("soundtrack");
    let format = SoundFormat {
        compression: AudioCompression::Uncompressed,
        sample_rate: 5512,
        is_stereo: false,
        is_16_bit: false,
    };
    let samples_per_frame = 5512 / 24;
    let silence = vec![128u8; samples_per_frame.into()];
    // A second of silence over a blank stage, then the red square.
    let mut frames: Vec<Vec<Tag<'_>>> = (0..24)
        .map(|_| vec![Tag::SoundStreamBlock(&silence)])
        .collect();
    frames[0].insert(
        0,
        Tag::SoundStreamHead(SoundStreamHead {
            stream_format: format.clone(),
            playback_format: format,
            num_samples_per_block: samples_per_frame,
            latency_seek: 0,
        }),
    );
    let mut last_frame = red_square();
    last_frame.push(Tag::DoAction(STOP));
    frames.push(last_frame);

    let input = scratch.write("movie.swf", &movie(Compression::Zlib, frames));
    let Some(image) = render(&[], &input, &scratch.path("movie.png")) else {
        return;
    };
    assert_colour(&image, 128, 93, RED);
}

#[test]
fn movies_cannot_load_local_files() {
    let scratch = Scratch::new("no-file-access");
    // A movie with a red square in the middle...
    let red = scratch.write("red.swf", &movie(Compression::None, vec![red_square()]));
    let url = url::Url::from_file_path(&red).unwrap().to_string();
    // ...and one with a small green square in a corner that tries to load it
    // on top of itself, with `loadMovieNum(url, 1)` (AVM1 `GetURL` to
    // "_level1"). Both squares together are more detailed than the green one
    // alone, so had the load worked, the thumbnail would show it.
    let mut get_url = vec![0x83];
    let body = [url.as_bytes(), b"\0_level1\0"].concat();
    get_url.extend_from_slice(&(body.len() as u16).to_le_bytes());
    get_url.extend_from_slice(&body);
    get_url.extend_from_slice(STOP);
    let input = scratch.write(
        "loader.swf",
        &movie(
            Compression::None,
            vec![vec![
                square(1, GREEN, 10.0, 10.0, 50.0),
                place(1, 1),
                Tag::DoAction(&get_url),
            ]],
        ),
    );
    let Some(image) = render(&[], &input, &scratch.path("loader.png")) else {
        return;
    };
    assert_colour(&image, 128, 93, BLUE);
}

#[test]
fn rejects_files_that_are_not_movies() {
    let scratch = Scratch::new("not-a-movie");
    let output = scratch.path("out.png");
    for (name, data) in [
        ("empty.swf", &b""[..]),
        ("page.swf", &b"<!DOCTYPE html><html></html>"[..]),
        // A zlib movie claiming to inflate to 4 GiB.
        ("bomb.swf", &b"CWS\x0a\xff\xff\xff\xff\x78\x9c"[..]),
        (
            "truncated.swf",
            &movie(Compression::Zlib, vec![red_square()])[..20],
        ),
    ] {
        let result = thumbnailer(&[], &scratch.write(name, data), &output);
        assert_eq!(result.status.code(), Some(1), "{name}");
        assert!(!output.exists(), "{name}");
    }
}

#[test]
fn reports_bad_usage() {
    let result = Command::new(env!("CARGO_BIN_EXE_swf-thumbnailer"))
        .arg("only-one-file.swf")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
}
