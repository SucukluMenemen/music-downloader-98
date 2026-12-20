/// A progress report from a download source. Only the fields that are set change.
#[derive(Clone, Debug, Default)]
pub struct Update {
    pub frac: Option<f64>,
    pub msg: String,
    pub quality: Option<String>,
    pub size: Option<u64>,
    pub speed: Option<f64>,
    /// Some(None) clears the time left
    pub eta: Option<Option<f64>>,
}

impl Update {
    pub fn new(frac: Option<f64>, msg: impl Into<String>) -> Self {
        Update { frac, msg: msg.into(), ..Default::default() }
    }

    pub fn quality(mut self, q: impl Into<String>) -> Self {
        self.quality = Some(q.into());
        self
    }

    pub fn size(mut self, s: u64) -> Self {
        self.size = Some(s);
        self
    }

    pub fn speed(mut self, s: f64) -> Self {
        self.speed = Some(s);
        self
    }

    pub fn eta(mut self, e: Option<f64>) -> Self {
        self.eta = Some(e);
        self
    }

    /// speed 0 and no time left
    pub fn idle(self) -> Self {
        self.speed(0.0).eta(None)
    }
}

pub type Report<'a> = &'a (dyn Fn(Update) + Sync);
pub type Check<'a> = &'a (dyn Fn() -> bool + Sync);
