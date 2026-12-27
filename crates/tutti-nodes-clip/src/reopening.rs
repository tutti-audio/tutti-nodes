//! The source behind a streamed clip: opened when it is first needed and again after a failure,
//! with its errors and panics as one error type.

use std::sync::Arc;

use tutti_buffers::{Float, InterleavedMut, SignalSpec};
use tutti_graph_node::WorkError;
use tutti_nodes_stream::ClipSource;
use tutti_rt_lock::Mutex;
use tutti_rt_panic::catch;
use tutti_units::{Frame, Samples};

pub(crate) type BoxSource<F> = Box<dyn ClipSource<F, Error = WorkError> + Send>;

type Open<F> = Box<dyn Fn() -> Result<BoxSource<F>, WorkError> + Send + Sync>;

/// What the clips of one streamed sound share.
pub(crate) struct StreamedSound<F: Float> {
    pub(crate) spec: SignalSpec,
    pub(crate) frames: Samples,
    open: Open<F>,
    /// The source opened to learn the spec, until a clip takes it.
    first: Mutex<Option<BoxSource<F>>>,
}

impl<F: Float> StreamedSound<F> {
    pub(crate) fn new<S, E>(
        open: impl Fn() -> Result<S, E> + Send + Sync + 'static,
    ) -> Result<Self, E>
    where
        S: ClipSource<F> + Send + 'static,
        S::Error: Send + Sync,
        E: std::error::Error + Send + Sync + 'static,
    {
        let first = open()?;
        let (spec, frames) = (first.spec(), first.frames());
        let open = move || -> Result<BoxSource<F>, WorkError> {
            let source = open().map_err(WorkError::new)?;
            Ok(Box::new(Erased(source)))
        };
        Ok(Self {
            spec,
            frames,
            open: Box::new(open),
            first: Mutex::new(Some(Box::new(Erased(first)))),
        })
    }

    /// Returns a source of its own for one reader of the sound.
    pub(crate) fn source(self: &Arc<Self>) -> Reopening<F> {
        Reopening {
            sound: Arc::clone(self),
            source: None,
            position: Frame::ZERO,
        }
    }
}

struct Erased<S>(S);

impl<F: Float, S> ClipSource<F> for Erased<S>
where
    S: ClipSource<F>,
    S::Error: Send + Sync,
{
    type Error = WorkError;

    fn spec(&self) -> SignalSpec {
        self.0.spec()
    }

    fn frames(&self) -> Samples {
        self.0.frames()
    }

    fn position(&self) -> Frame {
        self.0.position()
    }

    fn seek(&mut self, frame: Frame) -> Result<(), WorkError> {
        self.0.seek(frame).map_err(WorkError::new)
    }

    fn read(&mut self, out: InterleavedMut<'_, F>) -> Result<Samples, WorkError> {
        self.0.read(out).map_err(WorkError::new)
    }
}

/// Why a source opened again is not the one the sound was made with.
#[derive(Debug, thiserror::Error)]
#[error("the source has {frames:?} frames of {spec:?}, not the ones it was opened with")]
struct Changed {
    spec: SignalSpec,
    frames: Samples,
}

#[derive(Debug, thiserror::Error)]
#[error("the source panicked: {0}")]
struct Panicked(String);

/// One reader's source. After a failure the source is closed, and the next call opens it again.
pub(crate) struct Reopening<F: Float> {
    sound: Arc<StreamedSound<F>>,
    source: Option<BoxSource<F>>,
    position: Frame,
}

impl<F: Float> Reopening<F> {
    fn with_source<R>(
        &mut self,
        call: impl FnOnce(&mut BoxSource<F>) -> Result<R, WorkError>,
    ) -> Result<R, WorkError> {
        let (sound, source, position) = (&self.sound, &mut self.source, self.position);
        // The code of the source is the program's: a panic in it is its failure.
        let ran = catch(|| {
            let open = match source {
                Some(source) => source,
                None => {
                    let mut opened = match sound.first.lock().take() {
                        Some(first) => first,
                        None => (sound.open)()?,
                    };
                    let (spec, frames) = (opened.spec(), opened.frames());
                    if (spec, frames) != (sound.spec, sound.frames) {
                        return Err(WorkError::new(Changed { spec, frames }));
                    }
                    if opened.position() != position {
                        opened.seek(position)?;
                    }
                    source.insert(opened)
                }
            };
            call(open)
        });
        let result = ran.unwrap_or_else(|panic| {
            Err(WorkError::new(Panicked(panic.message().to_owned())))
        });
        match &result {
            Ok(_) => {
                if let Some(source) = &self.source {
                    self.position = source.position();
                }
            }
            Err(_) => {
                let closed = self.source.take();
                // A source that failed may panic as it closes.
                let _ = catch(|| drop(closed));
            }
        }
        result
    }
}

impl<F: Float> ClipSource<F> for Reopening<F> {
    type Error = WorkError;

    fn spec(&self) -> SignalSpec {
        self.sound.spec
    }

    fn frames(&self) -> Samples {
        self.sound.frames
    }

    fn position(&self) -> Frame {
        self.position
    }

    fn seek(&mut self, frame: Frame) -> Result<(), WorkError> {
        self.with_source(|source| source.seek(frame))
    }

    fn read(&mut self, out: InterleavedMut<'_, F>) -> Result<Samples, WorkError> {
        self.with_source(|source| source.read(out))
    }
}
