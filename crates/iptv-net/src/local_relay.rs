//! A native player can wrap a runtime-owned relay in its own relay. Only
//! capabilities registered by an active local server may take this path.
use std::sync::Mutex;

static ACTIVE: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) struct Registration(String);

impl Registration {
    pub(crate) fn new(prefix: &str) -> Self {
        ACTIVE.lock().unwrap().push(prefix.to_owned());
        Self(prefix.to_owned())
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().retain(|p| p != &self.0);
    }
}

pub(crate) fn capability(url: &str) -> Option<String> {
    if !url.starts_with("http://127.0.0.1:") {
        return None;
    }
    ACTIVE
        .lock()
        .unwrap()
        .iter()
        .find(|p| {
            if p.ends_with('/') {
                url.starts_with(p.as_str())
            } else {
                url == *p
            }
        })
        .cloned()
}
