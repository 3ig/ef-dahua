//! Opens the web pages that devices have themselves, in the browser.
//!
//! A device with an address is opened as it is. One with a serial number gets a
//! tunnel of its own, which does not depend on what is being watched, and a port
//! of this computer that leads through it.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use dh_store::{password, Address, Profile};
use dh_transport::forward::{forward, End};
use dh_transport::{ConnectError, Credentials, Endpoint};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::engine::CONNECT_TIMEOUT;
use crate::system::open;
use crate::{on_ui, refusal, App};

/// How long a tunnel is kept after its last use. A page that is still being
/// looked at uses it more often than that.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// A page that is open, or being opened. Dropping it ends the tunnel.
pub struct Page {
    /// Tells it from an earlier one of the same device.
    number: u64,
    /// Once it can be opened.
    url: Option<String>,
    task: JoinHandle<()>,
}

impl Page {
    pub fn is_open(&self) -> bool {
        self.url.is_some()
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn page_of(host: &str) -> String {
    match host.parse::<Ipv6Addr>() {
        Ok(ip) => format!("http://[{ip}]/"),
        Err(_) => format!("http://{host}/"),
    }
}

impl App {
    fn browse(&self, url: String) {
        self.runtime.spawn_blocking(move || open(url.as_ref()));
    }

    /// Open the web page of a device, asking for the password if it is not saved.
    pub fn open_web(&self, id: &str) {
        let Some(profile) = self.profile(id) else {
            return;
        };
        if let Address::Host(host) = &profile.address {
            return self.browse(page_of(host));
        }
        if let Some(page) = self.pages.borrow().get(id) {
            if let Some(url) = &page.url {
                self.browse(url.clone());
            }
            return;
        }
        let id = id.to_owned();
        self.runtime.spawn_blocking(move || {
            let saved = password::load(&id);
            on_ui(move |app| match saved {
                Ok(Some(secret)) => app.start_web(&id, secret),
                Ok(None) => app.ask_password(&id, true, ""),
                Err(e) => {
                    let text = format!("The saved password is not available. {e}");
                    app.ask_password(&id, true, &text);
                }
            });
        });
    }

    pub fn start_web(&self, id: &str, secret: String) {
        let Some(Profile {
            address: Address::Serial(serial),
            port,
            user,
            ..
        }) = self.profile(id)
        else {
            return;
        };
        if self.pages.borrow().contains_key(id) {
            return; // clicked twice
        }
        let endpoint = Endpoint::P2p { serial, port };
        let credentials = Credentials {
            user,
            password: secret,
        };
        let number = self.page_count.get() + 1;
        self.page_count.set(number);
        let key = id.to_owned();
        let task = self.runtime.spawn(async move {
            let opened = key.clone();
            let ready = move |url| on_ui(move |app| app.web_opened(&opened, number, url));
            let end = serve(endpoint, credentials, ready).await;
            on_ui(move |app| app.web_ended(&key, number, end));
        });
        let page = Page {
            number,
            url: None,
            task,
        };
        self.pages.borrow_mut().insert(id.into(), page);
        self.show_devices();
    }

    fn web_opened(&self, id: &str, number: u64, url: String) {
        if let Some(page) = self.pages.borrow_mut().get_mut(id) {
            if page.number == number {
                page.url = Some(url.clone());
                self.browse(url);
            }
        }
        self.show_devices();
    }

    fn web_ended(&self, id: &str, number: u64, end: Result<End, ConnectError>) {
        let current = |p: &Page| p.number == number;
        if !self.pages.borrow().get(id).is_some_and(current) {
            return;
        }
        self.close_web(id);
        let name = self.profile(id).map(|p| p.name).unwrap_or_default();
        match end {
            Ok(End::Unused) => {}
            Ok(End::Lost) => {
                let text = format!("The connection to the web page of {name} was lost");
                self.show_notice(&text, None);
            }
            Err(e @ ConnectError::Refused) => {
                let forget = id.to_owned();
                self.runtime
                    .spawn_blocking(move || password::forget(&forget));
                self.ask_password(id, true, &refusal(&e.to_string()));
            }
            Err(ConnectError::PortRefused(_)) => {
                self.show_notice(&format!("{name} does not offer a web page"), None);
            }
            Err(e) => {
                let text = format!("The web page of {name} did not open: {e}");
                self.show_notice(&text, None);
            }
        }
    }

    pub fn close_web(&self, id: &str) {
        let page = self.pages.borrow_mut().remove(id);
        if page.is_some() {
            self.show_devices();
        }
    }
}

/// Reach the device, say where its page can be opened, and serve it.
async fn serve(
    endpoint: Endpoint,
    credentials: Credentials,
    ready: impl FnOnce(String),
) -> Result<End, ConnectError> {
    let session = dh_transport::connect(&endpoint, &credentials, CONNECT_TIMEOUT).await?;
    let port = session.web_port();
    // Better a message here than an empty page in the browser.
    drop(session.open(port).await?);
    // Only programs of this computer can reach it.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    ready(page_of(&listener.local_addr()?.to_string()));
    Ok(forward(Arc::new(session), port, listener, PATIENCE).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_pages() {
        assert_eq!(page_of("192.168.1.108"), "http://192.168.1.108/");
        assert_eq!(page_of("nvr.local"), "http://nvr.local/");
        assert_eq!(page_of("fe80::1"), "http://[fe80::1]/");
        assert_eq!(page_of("127.0.0.1:5000"), "http://127.0.0.1:5000/");
    }
}
