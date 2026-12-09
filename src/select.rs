//! Chooses which captured frame becomes the thumbnail.
//!
//! The first frame of a movie is often a poor choice: blank, a preloader, or
//! the start of a fade-in. Frames are captured as the movie plays, and the one
//! picked is the *latest* frame that is nearly as detailed as the most detailed
//! frame seen. That lands past preloaders and intros, on title screens and the
//! like, while passing over frames that are blank or mid-transition.

use image::RgbaImage;

/// A later frame wins over the most detailed one as long as it keeps this share
/// of the detail.
const LATER_FRAME_TOLERANCE: f64 = 0.8;

/// Frames with less detail than this are blank: a flat colour scores 0, and it
/// takes about a quarter of a percent of the pixels standing out to reach it.
/// A blank thumbnail tells less than the file manager's own icon.
const BLANK: f64 = 0.02;

pub struct Candidate {
    pub image: RgbaImage,
    /// 1-based frame number.
    pub frame: u32,
    pub detail: f64,
}

impl Candidate {
    pub fn new(image: RgbaImage, frame: u32) -> Self {
        let detail = detail(&image);
        Self {
            image,
            frame,
            detail,
        }
    }
}

/// Picks frames as they come in; see the module documentation.
#[derive(Default)]
pub struct Selector {
    chosen: Option<Candidate>,
    max_detail: f64,
}

impl Selector {
    pub fn offer(&mut self, candidate: Candidate) {
        // Keeping only the current choice is enough: a frame that falls short of
        // the tolerance can't raise the maximum, so it can't unseat the choice.
        self.max_detail = self.max_detail.max(candidate.detail);
        if candidate.detail >= LATER_FRAME_TOLERANCE * self.max_detail {
            self.chosen = Some(candidate);
        }
    }

    /// The frame to use, unless every frame seen so far was blank.
    pub fn chosen(&self) -> Option<&Candidate> {
        self.chosen.as_ref().filter(|c| !is_blank(c.detail))
    }

    pub fn max_detail(&self) -> f64 {
        self.max_detail
    }
}

pub fn is_blank(detail: f64) -> bool {
    detail < BLANK
}

/// How much there is to see in an image: the Shannon entropy, in bits, of its
/// colours quantised to 4 bits per channel. 0 for a flat colour, at most 12.
pub fn detail(image: &RgbaImage) -> f64 {
    let mut histogram = vec![0u32; 1 << 12];
    for pixel in image.pixels() {
        let [r, g, b, _] = pixel.0;
        let bin = (usize::from(r >> 4) << 8) | (usize::from(g >> 4) << 4) | usize::from(b >> 4);
        histogram[bin] += 1;
    }
    let total = f64::from(image.width()) * f64::from(image.height());
    histogram
        .iter()
        .filter(|&&count| count > 0)
        .map(|&count| {
            let count = f64::from(count);
            count / total * (total / count).log2()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    const BLACK: Rgba<u8> = Rgba([0, 0, 0, 255]);
    const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);

    fn flat(colour: Rgba<u8>) -> RgbaImage {
        RgbaImage::from_pixel(64, 48, colour)
    }

    /// Black and white halves: exactly 1 bit of detail.
    fn halves() -> RgbaImage {
        RgbaImage::from_fn(64, 48, |x, _| if x < 32 { BLACK } else { WHITE })
    }

    /// Four colours in equal parts: exactly 2 bits of detail.
    fn quarters() -> RgbaImage {
        RgbaImage::from_fn(64, 48, |x, _| Rgba([(x / 16 * 64) as u8, 0, 0, 255]))
    }

    fn frames(images: Vec<RgbaImage>) -> Selector {
        let mut selector = Selector::default();
        for (i, image) in images.into_iter().enumerate() {
            selector.offer(Candidate::new(image, i as u32 + 1));
        }
        selector
    }

    #[test]
    fn detail_is_colour_entropy() {
        assert_eq!(detail(&flat(WHITE)), 0.0);
        assert!((detail(&halves()) - 1.0).abs() < 1e-9);
        assert!((detail(&quarters()) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn skips_a_blank_first_frame() {
        let selector = frames(vec![flat(WHITE), halves()]);
        assert_eq!(selector.chosen().map(|c| c.frame), Some(2));
    }

    #[test]
    fn prefers_later_frames_that_are_nearly_as_detailed() {
        // A static title screen: the last copy wins.
        let selector = frames(vec![quarters(), quarters(), quarters()]);
        assert_eq!(selector.chosen().map(|c| c.frame), Some(3));
    }

    #[test]
    fn passes_over_later_frames_that_lose_too_much_detail() {
        // A title screen fading to black.
        let selector = frames(vec![halves(), quarters(), halves(), flat(BLACK)]);
        assert_eq!(selector.chosen().map(|c| c.frame), Some(2));
    }

    #[test]
    fn a_movie_that_stays_blank_has_no_thumbnail() {
        let selector = frames(vec![flat(WHITE), flat(BLACK)]);
        assert!(selector.chosen().is_none());
    }
}
