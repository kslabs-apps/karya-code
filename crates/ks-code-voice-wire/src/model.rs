//! The model files: where they come from and how each has to look. Read from Hugging Face's own list of files
//! on 2026-12-20. The addresses name one revision, so what is behind them does not change.

use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Eq)]
pub struct File {
    pub name: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

macro_rules! whisper {
    ($name:literal, $bytes:literal, $sha256:literal) => {
        File { name: $name, url: concat!("https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/", $name), bytes: $bytes, sha256: $sha256 }
    };
}

/// Finds where speech is. Needed with every model.
pub const DETECTOR: File = File {
    name: "ggml-silero-v6.2.0.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v6.2.0.bin",
    bytes: 885_098,
    sha256: "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Model {
    Turbo,
    /// The same with finer numbers: larger, and a quarter faster where the processor alone works.
    Turbo8,
    /// For a slow computer, and English alone: in Hindi it gets every second word wrong.
    Small,
}

/// Measured on 2026-12-20 (`specs/karya-voice.md`); on the owner's Mac live speech came out garbled in parts with
/// [`Model::Turbo`] and clean with this one (1.2.0).
impl Default for Model {
    fn default() -> Model {
        Model::Turbo8
    }
}

impl Model {
    pub const ALL: [Model; 3] = [Model::Turbo, Model::Turbo8, Model::Small];

    /// What the first-run card offers (1.3.0, CD-124): the default, which was measured as the best on both systems and,
    /// where the processor alone works, faster than [`Model::Turbo`]. Only a computer with fewer than four threads
    /// and no Mac's graphics chip gets [`Model::Small`]: the default would take many seconds for each part there,
    /// and it is good for English alone, which the card says. `threads` is what the system says it can run at once.
    pub fn recommended(threads: usize, mac: bool) -> Model {
        if !mac && threads < 4 { Model::Small } else { Model::default() }
    }

    pub const fn file(self) -> File {
        match self {
            Model::Turbo => whisper!("ggml-large-v3-turbo-q5_0.bin", 574_041_195, "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2"),
            Model::Turbo8 => whisper!("ggml-large-v3-turbo-q8_0.bin", 874_188_075, "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1"),
            Model::Small => whisper!("ggml-small-q5_1.bin", 190_085_487, "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb"),
        }
    }
}
