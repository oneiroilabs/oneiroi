//! The light around what the preview shows: the sky, or an image of light
//! an artist picked, made ready on another thread.

use std::sync::{Mutex, mpsc};

use iced::wgpu::{Device, Queue};
use oneiroi_graph::EnvironmentImage;
use oneiroi_wgpu::light::{Environment, Sky, read_hdr};

use crate::textures::wake;

/// The endings of the files an image of light is read from.
pub const ENVIRONMENT_EXTENSIONS: [&str; 1] = ["hdr"];

/// How wide an image of light is at most before it goes to the GPU. The
/// sharpest thing made of it is a cube map of 128 texels a side, 512 all
/// the way around, so nothing finer would ever be seen.
const WIDEST: u32 = 2048;

/// How far an artist can turn the brightness of an image of light up and
/// down, in stops.
pub const STOPS: f32 = 6.0;

/// The brightness of `image` in stops, 0 as bright as it is by default.
pub fn stops(image: &EnvironmentImage) -> f32 {
    (image.intensity / EnvironmentImage::INTENSITY)
        .log2()
        .clamp(-STOPS, STOPS)
}

/// The intensity of an image `stops` brighter than it is by default.
pub fn intensity(stops: f32) -> f32 {
    EnvironmentImage::INTENSITY * stops.exp2()
}

/// The image of light the editor starts with, if `ONEIROI_ENVIRONMENT`
/// names one, as bright as `ONEIROI_ENVIRONMENT_INTENSITY` says.
pub fn asked() -> Option<EnvironmentImage> {
    let path = std::env::var("ONEIROI_ENVIRONMENT").ok()?;
    let mut image = EnvironmentImage::new(path);
    if let Some(intensity) = std::env::var("ONEIROI_ENVIRONMENT_INTENSITY")
        .ok()
        .and_then(|value| value.parse().ok())
    {
        image.intensity = intensity;
    }
    Some(image)
}

/// What became of the light which was picked last.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Light {
    /// It is what the preview is lit with.
    #[default]
    Ready,
    /// It is being made ready, the one before is drawn with until then.
    Loading,
    /// Why it could not be read. The one before stays.
    Failed(String),
}

/// Makes the last thing which was asked for on another thread, one at a
/// time: whatever was asked for and taken back in between is never made.
struct Latest<K, T> {
    /// What was made last, or could not be.
    made: K,
    /// In a mutex only so that it can be shared, as the pipelines of a
    /// user interface are.
    making: Option<(K, Mutex<mpsc::Receiver<Result<T, String>>>)>,
}

impl<K: Clone + PartialEq + Send + 'static, T: Send + 'static> Latest<K, T> {
    fn new(made: K) -> Self {
        Self { made, making: None }
    }

    /// What was made of `wanted` since the last call. Starts to `make` it
    /// if it is something else than what there is; `wake` is called once
    /// that is done.
    fn poll(
        &mut self,
        wanted: &K,
        make: impl FnOnce(K) -> Result<T, String> + Send + 'static,
        wake: impl FnOnce() + Send + 'static,
    ) -> Option<Result<T, String>> {
        let mut made = None;
        if let Some((key, receiver)) = &self.making {
            let result = match receiver.lock().unwrap().try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => Err("reading the light failed".into()),
            };
            if key == wanted {
                self.made = key.clone();
                made = Some(result);
            }
            self.making = None;
        }
        if self.made != *wanted {
            let (sender, receiver) = mpsc::channel();
            let key = wanted.clone();
            std::thread::spawn(move || {
                let _ = sender.send(make(key));
                wake();
            });
            self.making = Some((wanted.clone(), Mutex::new(receiver)));
        }
        made
    }
}

/// Keeps the light of the preview what was picked last.
pub struct EnvironmentLoader {
    /// By the path of the image, the sky for none.
    latest: Latest<Option<String>, Environment>,
    /// What became of [`Latest::made`].
    settled: Light,
    light: Light,
}

impl EnvironmentLoader {
    /// For a preview which is lit by the default sky.
    pub fn new() -> Self {
        Self {
            latest: Latest::new(None),
            settled: Light::Ready,
            light: Light::Ready,
        }
    }

    pub fn light(&self) -> &Light {
        &self.light
    }

    /// The light to draw with from now on if it changes from `current`:
    /// another one which is ready, or the same one of another brightness.
    pub fn update(
        &mut self,
        wanted: Option<&EnvironmentImage>,
        current: &Environment,
        device: &Device,
        queue: &Queue,
    ) -> Option<Environment> {
        let path = wanted.map(|image| image.path.clone());
        let (device, queue) = (device.clone(), queue.clone());
        let made = self
            .latest
            .poll(&path, move |path| make(path, &device, &queue), wake);
        let mut next = None;
        match made {
            Some(Ok(environment)) => {
                self.settled = Light::Ready;
                next = Some(environment);
            }
            Some(Err(error)) => self.settled = Light::Failed(error),
            None => {}
        }
        // One picked and taken back again is what it was before.
        self.light = match self.latest.made == path {
            true => self.settled.clone(),
            false => Light::Loading,
        };
        // The brightness is of the image picked, not of the one still drawn
        // while that is made ready.
        if self.light == Light::Ready {
            let intensity = wanted.map_or(1.0, |image| image.intensity);
            let environment = next.as_ref().unwrap_or(current);
            if environment.intensity() != intensity {
                let mut environment = environment.clone();
                environment.set_intensity(intensity);
                next = Some(environment);
            }
        }
        next
    }
}

impl Default for EnvironmentLoader {
    fn default() -> Self {
        Self::new()
    }
}

fn make(path: Option<String>, device: &Device, queue: &Queue) -> Result<Environment, String> {
    let Some(path) = path else {
        return Ok(Environment::new(device, queue, &Sky::default()));
    };
    let image = std::fs::read(&path)
        .map_err(|error| error.to_string())
        .and_then(|bytes| read_hdr(&bytes).map_err(|error| error.to_string()))
        .map_err(|error| format!("{path}: {error}"))?
        .shrunk(WIDEST);
    Ok(Environment::from_equirect(
        device,
        queue,
        &image,
        EnvironmentImage::INTENSITY,
    ))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn stops_double_the_intensity_and_come_back_as_they_were() {
        assert_eq!(intensity(0.0), EnvironmentImage::INTENSITY);
        assert_eq!(intensity(2.0), 4.0 * EnvironmentImage::INTENSITY);
        for quarter in -24..=24 {
            let picked = quarter as f32 * 0.25;
            let image = EnvironmentImage {
                intensity: intensity(picked),
                ..EnvironmentImage::new("a.hdr")
            };
            assert!((stops(&image) - picked).abs() < 1e-4, "{picked}");
        }
        // What was typed into a file can be anything, a slider can not.
        let image = EnvironmentImage {
            intensity: 0.0,
            ..EnvironmentImage::new("a.hdr")
        };
        assert_eq!(stops(&image), -STOPS);
    }

    /// Asks for `wanted` until the thread making it is done.
    fn wait(
        latest: &mut Latest<u32, u32>,
        woken: &mpsc::Receiver<()>,
        wanted: u32,
    ) -> Option<Result<u32, String>> {
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        latest.poll(&wanted, |_| panic!("nothing else to make"), || {})
    }

    #[test]
    fn only_the_last_light_asked_for_is_taken_and_a_broken_one_is_tried_once() {
        let (wake, woken) = mpsc::channel();
        let waker = || {
            let wake = wake.clone();
            move || wake.send(()).unwrap()
        };
        let (open, gate) = mpsc::channel::<()>();
        let mut latest = Latest::new(0);
        // 1 is being made when 2 and then 3 are asked for.
        let first = move |key| {
            gate.recv().unwrap();
            Ok(key * 10)
        };
        assert_eq!(latest.poll(&1, first, waker()), None);
        assert_eq!(latest.poll(&2, |_| panic!("one at a time"), || {}), None);
        open.send(()).unwrap();
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        // 1 is done but not wanted anymore, and 2 was never made.
        assert_eq!(latest.poll(&3, |key| Ok(key * 10), waker()), None);
        assert_eq!(wait(&mut latest, &woken, 3), Some(Ok(30)));
        // It is there: nothing is made again.
        assert_eq!(latest.poll(&3, |_| panic!("made already"), || {}), None);

        assert_eq!(latest.poll(&4, |_| Err("broken".into()), waker()), None);
        assert_eq!(wait(&mut latest, &woken, 4), Some(Err("broken".into())));
        assert_eq!(latest.poll(&4, |_| panic!("tried already"), || {}), None);
        // Another one after it is.
        assert_eq!(latest.poll(&3, |key| Ok(key * 10), waker()), None);
        assert_eq!(wait(&mut latest, &woken, 3), Some(Ok(30)));
    }
}
