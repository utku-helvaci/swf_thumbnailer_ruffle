//! Plays a movie in Ruffle and captures frames from it.

use std::any::Any;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use image::RgbaImage;
use image::imageops::{self, FilterType};
use ruffle_core::backend::navigator::NullExecutor;
use ruffle_core::config::Letterbox;
use ruffle_core::events::{MouseButton, PlayerEvent};
use ruffle_core::limits::ExecutionLimit;
use ruffle_core::tag_utils::SwfMovieData;
use ruffle_core::{FloatDuration, Player, PlayerBuilder};
use ruffle_render_wgpu::backend::{
    WgpuRenderBackend, create_wgpu_instance, request_adapter_and_device,
};
use ruffle_render_wgpu::descriptors::Descriptors;
use ruffle_render_wgpu::target::TextureTarget;
use ruffle_render_wgpu::wgpu;
use ruffle_video_software::backend::SoftwareVideoBackend;

use crate::Log;
use crate::navigator::OfflineNavigator;
use crate::select::{self, Candidate};

/// Movie time between two captured frames, in seconds.
const SAMPLE_INTERVAL: f64 = 0.25;

/// Frames are rendered this many times larger than the thumbnail and then
/// scaled down, for smooth edges.
const SUPERSAMPLING: u32 = 2;

/// Ruffle gives up on scripts that run longer than this; Flash Player allowed
/// 15 s, far beyond what a thumbnail can wait for.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(1);

/// Flash Player's default stage size, for movies that don't declare a usable one.
const DEFAULT_STAGE_SIZE: (f64, f64) = (550.0, 400.0);

/// Frame rate used to count movie time when a movie declares none.
const FALLBACK_FRAME_RATE: f64 = 12.0;

/// A GPU device to render on.
pub struct Gpu(Arc<Descriptors>);

impl Gpu {
    /// Prefers the low-power GPU on machines with two, so a thumbnail doesn't
    /// wake up a sleeping discrete GPU, and Vulkan over OpenGL. wgpu's
    /// `WGPU_BACKEND` and `WGPU_POWER_PREF` environment variables override both.
    pub fn new() -> Result<Self, String> {
        let power = wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);
        let attempts = match wgpu::Backends::from_env() {
            Some(backends) => vec![backends],
            // Setting up OpenGL takes time too, so only try it if Vulkan fails.
            None => vec![wgpu::Backends::PRIMARY, wgpu::Backends::GL],
        };
        let mut errors = Vec::new();
        for backends in attempts {
            let instance =
                create_wgpu_instance(backends, wgpu::BackendOptions::from_env_or_default(), None);
            match futures::executor::block_on(request_adapter_and_device(
                backends, &instance, None, power,
            )) {
                Ok((adapter, device, queue)) => {
                    return Ok(Self(Arc::new(Descriptors::new(
                        instance, adapter, device, queue,
                    ))));
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        Err(format!("no usable GPU: {}", errors.join("; ")))
    }

    pub fn describe(&self) -> String {
        let info = self.0.adapter.get_info();
        format!("{} ({})", info.name, info.backend)
    }
}

pub struct Settings {
    /// Largest side of the thumbnail, in pixels.
    pub size: u32,
    /// How much movie time to play, in seconds.
    pub seconds: f64,
    /// When to stop playing, whatever the movie time reached.
    pub deadline: Instant,
}

/// Plays `movie` from the start and passes captured frames, scaled to fit
/// `settings.size`, to `offer` as they come.
pub fn play(
    gpu: &Gpu,
    movie: SwfMovieData,
    settings: &Settings,
    log: Log,
    mut offer: impl FnMut(Candidate),
) -> Result<(), String> {
    let (movie_width, movie_height) = stage_size(&movie);
    let (width, height) = fit(movie_width, movie_height, settings.size);
    let max_texture = gpu.0.limits.max_texture_dimension_2d;
    let supersampling = SUPERSAMPLING.min(max_texture / width.max(height)).max(1);
    let (render_width, render_height) = (width * supersampling, height * supersampling);

    let target = TextureTarget::new(&gpu.0.device, (render_width, render_height)).map_err(|e| {
        format!("cannot create a {render_width}x{render_height} render target: {e}")
    })?;
    let renderer = WgpuRenderBackend::new(gpu.0.clone(), target)
        .map_err(|e| format!("cannot set up the renderer: {e}"))?;
    let mut executor = NullExecutor::new();
    let player = PlayerBuilder::new()
        .with_renderer(renderer)
        .with_navigator(OfflineNavigator::new(executor.spawner()))
        .with_video(SoftwareVideoBackend::new())
        .with_movie(movie)
        // Movies in "no scale" mode get a stage of the viewport size divided by
        // the scale factor: this makes it their own size, as in Flash Player.
        .with_viewport_dimensions(
            render_width,
            render_height,
            f64::from(render_width) / movie_width,
        )
        .with_autoplay(true)
        .with_letterbox(Letterbox::Off)
        .with_max_execution_duration(SCRIPT_TIMEOUT)
        .build();

    // Load the whole movie before the first frame, as Flash Player does with a
    // local file: preloaders then find it complete and move on at once.
    let mut loaded = false;
    while !loaded && Instant::now() < settings.deadline {
        let mut limit = ExecutionLimit::with_max_ops_and_time(100_000, Duration::from_millis(50));
        loaded = lock(&player).preload(&mut limit);
        executor.run();
    }
    log.info(format_args!(
        "{} the movie; rendering at {render_width}x{render_height} for a {width}x{height} thumbnail",
        if loaded { "loaded" } else { "ran out of time loading" }
    ));

    let mut frame = 0;
    let mut movie_time = 0.0;
    let mut next_sample = 0.0;
    let mut end_time = settings.seconds;
    let mut max_detail: f64 = 0.0;
    let mut nudged = false;
    loop {
        if nudged {
            force_play(&player);
        }
        // A movie may change its frame rate as it plays.
        let frame_rate = lock(&player).frame_rate();
        let frame_ms = if frame_rate > 0.0 && frame_rate.is_finite() {
            1000.0 / frame_rate
        } else {
            1000.0 / FALLBACK_FRAME_RATE
        };
        step(&player, FloatDuration::from_millis(frame_ms));
        executor.run();
        frame += 1;
        movie_time += frame_ms / 1000.0;

        let out_of_time = Instant::now() >= settings.deadline;
        let last = out_of_time || movie_time >= end_time;
        if last || movie_time >= next_sample {
            let candidate = Candidate::new(capture(&player, width, height)?, frame);
            log.info(format_args!(
                "frame {frame} at {movie_time:.2} s: detail {:.2}",
                candidate.detail
            ));
            max_detail = max_detail.max(candidate.detail);
            offer(candidate);
            while next_sample <= movie_time {
                next_sample += SAMPLE_INTERVAL;
            }
        } else {
            // Not looked at, but still "rendered", as some movies depend on it.
            lock(&player).render_no_draw();
        }
        if last {
            // Some movies wait on a blank stage for a click, or for the web
            // page around them to start them. Rather than give up on those,
            // click the middle of the stage, keep the main timeline playing,
            // and look again for as long.
            if !nudged && !out_of_time && end_time > 0.0 && select::is_blank(max_detail) {
                log.info("nothing to see yet: clicking the stage and playing the main timeline");
                click(&player, render_width, render_height);
                nudged = true;
                end_time = movie_time + settings.seconds;
                continue;
            }
            log.info(format_args!(
                "played {frame} frames ({movie_time:.2} s of the movie)"
            ));
            return Ok(());
        }
    }
}

/// Runs one frame, and moves the movie's timers on by `frame_time`.
///
/// This is `Player::tick` without the part that keeps the timeline in step
/// with "stream" sounds: with no sound output those never move on, so a movie
/// with a soundtrack would be held back on its first frames.
fn step(player: &Mutex<Player>, frame_time: FloatDuration) {
    let mut player = lock(player);
    player.run_frame();
    player.update_sockets();
    player.update_net_connections();
    player.update_workers();
    player.update_timers(frame_time);
}

/// Clicks the middle of the stage (given in viewport pixels).
fn click(player: &Mutex<Player>, width: u32, height: u32) {
    let (x, y) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    let button = MouseButton::Left;
    let mut player = lock(player);
    player.handle_event(PlayerEvent::MouseMove { x, y });
    player.handle_event(PlayerEvent::MouseDown {
        x,
        y,
        button,
        index: None,
    });
    player.handle_event(PlayerEvent::MouseUp { x, y, button });
}

/// Restarts the main timeline if it stopped, like Ruffle's exporter does with
/// `--force-play`.
fn force_play(player: &Mutex<Player>) {
    lock(player).mutate_with_update_context(|context| {
        if let Some(clip) = context
            .stage
            .root_clip()
            .and_then(|root| root.as_movie_clip())
            && !clip.playing()
        {
            clip.play();
        }
    });
}

fn capture(player: &Mutex<Player>, width: u32, height: u32) -> Result<RgbaImage, String> {
    let mut player = lock(player);
    player.render();
    let renderer =
        <dyn Any>::downcast_mut::<WgpuRenderBackend<TextureTarget>>(player.renderer_mut())
            .ok_or("Ruffle is not using the expected renderer")?;
    let frame = renderer
        .capture_frame()
        .ok_or("cannot read the frame back from the GPU")?;
    drop(player);
    Ok(if frame.dimensions() == (width, height) {
        frame
    } else {
        imageops::resize(&frame, width, height, FilterType::Triangle)
    })
}

/// The stage size in pixels, as declared in the SWF header.
fn stage_size(movie: &SwfMovieData) -> (f64, f64) {
    let (width, height) = (movie.width().to_pixels(), movie.height().to_pixels());
    let usable = |side: f64| side.is_finite() && side >= 1.0;
    if usable(width) && usable(height) {
        (width, height)
    } else {
        DEFAULT_STAGE_SIZE
    }
}

/// The largest size with the stage's aspect ratio that fits in a square of
/// `size` pixels.
fn fit(width: f64, height: f64, size: u32) -> (u32, u32) {
    let scale = f64::from(size) / width.max(height);
    let side = |length: f64| ((length * scale).round() as u32).clamp(1, size);
    (side(width), side(height))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn fit_keeps_the_aspect_ratio() {
        assert_eq!(fit(550.0, 400.0, 256), (256, 186));
        assert_eq!(fit(400.0, 550.0, 256), (186, 256));
        assert_eq!(fit(100.0, 100.0, 128), (128, 128));
        // Small movies are scaled up: they are vector graphics.
        assert_eq!(fit(80.0, 15.0, 256), (256, 48));
    }

    #[test]
    fn fit_never_returns_an_empty_side() {
        assert_eq!(fit(10_000.0, 1.0, 128), (128, 1));
    }
}
