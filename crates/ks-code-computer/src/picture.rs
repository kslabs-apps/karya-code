//! The picture of one window: secret fields are covered and it is made smaller before anything else sees it.

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn middle(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn holds(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    /// Where the window is on the screen, in points.
    pub place: Rect,
    pub width: usize,
    pub height: usize,
    /// Red, green, blue and alpha of each pixel, line by line.
    pub rgba: Vec<u8>,
}

impl Picture {
    /// Whether its sizes fit together. What a system gives is checked once.
    pub fn sound(&self) -> bool {
        let size = self.width.checked_mul(self.height).and_then(|n| n.checked_mul(4));
        self.width > 0 && self.height > 0 && self.place.width > 0.0 && self.place.height > 0.0 && size == Some(self.rgba.len())
    }

    /// Black over a part of the screen, with a little more on each side.
    pub fn cover(&mut self, part: &Rect) {
        let (wide, high) = (self.width as f64 / self.place.width, self.height as f64 / self.place.height);
        // A negative or too large number ends at the border.
        let left = ((part.x - self.place.x) * wide - 2.0).floor() as usize;
        let top = ((part.y - self.place.y) * high - 2.0).floor() as usize;
        let right = (((part.x + part.width - self.place.x) * wide + 2.0).ceil() as usize).min(self.width);
        let bottom = (((part.y + part.height - self.place.y) * high + 2.0).ceil() as usize).min(self.height);
        for line in top..bottom {
            for at in left..right {
                let at = (line * self.width + at) * 4;
                self.rgba[at..at + 4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }

    /// No side longer than `most`; each new pixel is the mean of those it stands for.
    pub fn shrink(&mut self, most: usize) {
        let longest = self.width.max(self.height);
        if longest <= most {
            return;
        }
        let (width, height) = ((self.width * most / longest).max(1), (self.height * most / longest).max(1));
        let mut small = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let lines = y * self.height / height..(y + 1) * self.height / height;
            for x in 0..width {
                let columns = x * self.width / width..(x + 1) * self.width / width;
                let count = (lines.len() * columns.len()) as u64;
                for colour in 0..4 {
                    let sum: u64 = lines.clone().flat_map(|l| columns.clone().map(move |c| (l, c))).map(|(l, c)| u64::from(self.rgba[(l * self.width + c) * 4 + colour])).sum();
                    small.push((sum / count) as u8);
                }
            }
        }
        (self.width, self.height, self.rgba) = (width, height, small);
    }

    /// The point on the screen for a pixel of the picture.
    pub fn point(&self, x: f64, y: f64) -> (f64, f64) {
        (self.place.x + (x + 0.5) * self.place.width / self.width as f64, self.place.y + (y + 0.5) * self.place.height / self.height as f64)
    }
}
