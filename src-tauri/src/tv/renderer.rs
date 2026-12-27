//! What Lumen asks of a television, whichever language it speaks.

use std::io;

pub struct Film {
    pub url: String,
    pub mime: String,
    pub title: String,
    /// WebVTT.
    pub subtitles: Option<String>,
    /// Where to begin, seconds into what `url` gives.
    pub start: f64,
    pub duration: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Playing,
    Paused,
    /// Over, or stopped with the television's own remote.
    Ended,
    /// It gave up on the film.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    pub phase: Phase,
    /// Seconds into what the television was given.
    pub time: Option<f64>,
    /// 0–1.
    pub volume: Option<f64>,
}

pub trait Renderer: Send {
    fn load(&mut self, film: &Film) -> io::Result<()>;
    fn play(&mut self) -> io::Result<()>;
    fn pause(&mut self) -> io::Result<()>;
    fn seek(&mut self, to: f64) -> io::Result<()>;
    fn set_volume(&mut self, level: f64) -> io::Result<()>;
    fn report(&mut self) -> io::Result<Report>;
    fn stop(&mut self) -> io::Result<()>;
}
