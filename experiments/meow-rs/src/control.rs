//! One synthetic profile. All fixture traffic goes through this control.
use crate::{Check, resolve};
use iptv_core::vpn::{VpnControl, VpnState};
use meow_common::{ProxyAdapter, ProxyConn};
use meow_proxy::WireGuardAdapter;
use std::sync::Mutex;

pub struct Profile {
    tunnel: WireGuardAdapter,
    state: Mutex<VpnState>,
}

impl VpnControl for Profile {
    fn state(&self) -> VpnState {
        *self.state.lock().unwrap()
    }

    fn set_enabled(&self, enabled: bool) -> VpnState {
        let mut state = self.state.lock().unwrap();
        if enabled && !state.enabled() {
            *state = VpnState::Connecting;
        } else if !enabled && state.enabled() {
            *state = VpnState::Off;
            self.tunnel.reset_sessions();
        }
        *state
    }
}

impl Profile {
    pub fn new(tunnel: WireGuardAdapter) -> Self {
        Self {
            tunnel,
            state: Mutex::new(VpnState::Off),
        }
    }

    pub async fn connect(&self) -> Check {
        if self.state() != VpnState::Connecting {
            return Err("no pending connection");
        }
        let authenticated = resolve(&self.tunnel).await;
        let mut state = self.state.lock().unwrap();
        if *state != VpnState::Connecting {
            return Err("cancelled");
        }
        *state = if authenticated.is_ok() {
            VpnState::Connected
        } else {
            VpnState::Blocked
        };
        authenticated.map(|_| ())
    }

    pub async fn dial(&self) -> Check<Box<dyn ProxyConn>> {
        if self.state() != VpnState::Connected {
            return Err("route unavailable");
        }
        let target = crate::destination((crate::ORIGIN, 8080).into(), meow_common::Network::Tcp);
        self.tunnel.dial_tcp(&target).await.map_err(|_| "TCP dial")
    }

    pub fn lost(&self) {
        let mut state = self.state.lock().unwrap();
        if state.enabled() {
            *state = VpnState::Blocked;
        }
    }

    pub fn adapter(&self) -> &WireGuardAdapter {
        &self.tunnel
    }
}
