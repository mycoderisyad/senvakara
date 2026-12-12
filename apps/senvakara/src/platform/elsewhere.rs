//! Systems other than Windows: desktop notifications and the hand-over from a second launch
//! are not built there yet (ADR-045 names Windows only). The same names as `windows.rs`, doing
//! nothing, so the rest of the app has one shape.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::Toast;

pub(crate) struct Toasts;

impl Toasts {
    pub(crate) fn start(_data_dir: PathBuf, _clicked: Arc<dyn Fn(u64) + Send + Sync>) -> Self {
        Self
    }

    pub(crate) fn show(&self, _toast: Toast) {}

    pub(crate) fn stop(&mut self) {}
}

pub(crate) fn second_launch_name(_data_dir: &Path) -> String {
    String::new()
}

pub(crate) fn second_launch_show(_name: &str) -> bool {
    false
}

pub(crate) struct SecondLaunch;

impl SecondLaunch {
    pub(crate) fn listen(
        _runtime: &tokio::runtime::Handle,
        _name: String,
        _asked: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self
    }

    pub(crate) fn stop(&self) {}
}
