//! When to look whether a captured frame shows anything new.
//!
//! An overlay on the monitor it shows makes the system compose that monitor
//! again with every frame it presents, and the capture reports that as a new
//! frame although the overlay is not in it. Drawing such an echo makes the
//! next one, so a still screen would be redrawn for ever. Where the system
//! does not say what changed, the only way to tell an echo is that its
//! pixels are those of the frame before. Comparing costs a copy and a pass
//! over the frame, so it is done at once when a screen may have come to
//! rest, and ever more rarely while the screen keeps changing.

use std::time::Duration;

/// How long after a frame that did change something the next one is compared,
/// the second time in a row. Doubles from there.
const FIRST_WAIT: Duration = Duration::from_millis(50);
/// The longest it takes to notice that a moving screen has come to rest.
const LONGEST_WAIT: Duration = Duration::from_millis(500);

/// Decides for one capture which frames to copy and which to compare with
/// the copy. Holds no frame itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EchoWatch {
    /// There is a copy of the frame that was handed on last.
    copied: bool,
    /// No copy is made before this.
    next: Duration,
    /// How long to wait after the next frame that is different.
    wait: Duration,
}

impl EchoWatch {
    /// Whether the next frame is to be compared with the copy.
    pub fn compares(&self) -> bool {
        self.copied
    }

    /// The frame has the pixels of the copy. It is not handed on, and the
    /// copy stays good for the next one.
    pub fn same(&mut self) {
        self.wait = Duration::ZERO;
    }

    /// The frame differs from the copy, which is of no more use. After a
    /// screen that stood still the new frame is copied at once: it may be
    /// the only change, and its echo is next.
    pub fn different(&mut self, now: Duration) {
        self.copied = false;
        self.next = now + self.wait;
        self.wait = (self.wait * 2).clamp(FIRST_WAIT, LONGEST_WAIT);
    }

    /// Whether to copy the frame that is handed on now.
    pub fn wants_copy(&self, now: Duration) -> bool {
        !self.copied && now >= self.next
    }

    /// The frame that is handed on now has been copied.
    pub fn copied(&mut self) {
        self.copied = true;
    }

    /// Forgets the copy, for example because a frame is handed on without
    /// having been compared.
    pub fn forget_copy(&mut self) {
        self.copied = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    /// A monitor with an overlay of itself: every frame that is handed on
    /// is presented and comes back as one more frame of the same picture.
    #[derive(Default)]
    struct Screen {
        watch: EchoWatch,
        copy: u32,
        now: Duration,
        handed_on: u32,
        compared: u32,
    }

    impl Screen {
        /// A frame arrives. Returns whether it is handed on.
        fn frame(&mut self, picture: u32) -> bool {
            self.now += FRAME;
            if self.watch.compares() {
                self.compared += 1;
                if self.copy == picture {
                    self.watch.same();
                    return false;
                }
                self.watch.different(self.now);
            }
            if self.watch.wants_copy(self.now) {
                self.copy = picture;
                self.watch.copied();
            }
            self.handed_on += 1;
            true
        }

        /// The echoes of a picture until there are none, at most `limit`.
        fn settle(&mut self, picture: u32, limit: u32) -> u32 {
            (0..limit)
                .take_while(|_| self.frame(picture))
                .map(|_| 1)
                .sum()
        }
    }

    #[test]
    fn a_still_screen_is_drawn_once() {
        let mut screen = Screen::default();
        assert_eq!(screen.settle(1, 100), 1);
    }

    #[test]
    fn each_single_change_of_a_still_screen_is_drawn_once() {
        let mut screen = Screen::default();
        for picture in 1..20 {
            assert_eq!(screen.settle(picture, 100), 1, "change {picture}");
            screen.now += Duration::from_secs(1);
        }
    }

    #[test]
    fn echoes_of_several_overlays_are_all_ignored() {
        let mut screen = Screen::default();
        assert!(screen.frame(1));
        for _ in 0..8 {
            assert!(!screen.frame(1));
        }
    }

    #[test]
    fn a_moving_screen_is_drawn_in_full_and_seldom_compared() {
        let mut screen = Screen::default();
        for picture in 0..600 {
            assert!(screen.frame(picture));
        }
        assert_eq!(screen.handed_on, 600);
        assert!(screen.compared <= 25, "{} comparisons", screen.compared);
    }

    #[test]
    fn a_screen_that_comes_to_rest_is_noticed_within_the_longest_wait() {
        let mut screen = Screen::default();
        for picture in 0..600 {
            screen.frame(picture);
        }
        let echoes = screen.settle(599, 1000);
        let limit = LONGEST_WAIT.as_micros() / FRAME.as_micros() + 2;
        assert!(u128::from(echoes) <= limit, "{echoes} echoes drawn");
    }

    #[test]
    fn a_forgotten_copy_is_not_compared_with() {
        let mut watch = EchoWatch::default();
        watch.copied();
        assert!(watch.compares());
        watch.forget_copy();
        assert!(!watch.compares());
        assert!(watch.wants_copy(Duration::ZERO));
    }
}
