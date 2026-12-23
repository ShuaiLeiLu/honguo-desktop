//! Injectable HTTP transport used by live source adapters.

use crate::web_guard::guarded_media_request;
use hg_net::http::{HttpRequest, HttpResponse, ProxyMode};
use std::sync::Arc;

pub trait HttpTransport: Send + Sync {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String>;
    /// Send with per-request official-site trusted DNS semantics (used by website
    /// HTML/fallback routes while keeping the shared transport for App/openhongguo).
    fn send_trusted(
        &self,
        request: &HttpRequest,
        _trusted_official_dns: bool,
    ) -> Result<HttpResponse, String> {
        self.send(request)
    }
}

pub struct SystemTransport;

impl HttpTransport for SystemTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        hg_net::http::request(&ProxyMode::System, request)
    }
}

pub struct DirectTransport;

impl HttpTransport for DirectTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        hg_net::http::request(&ProxyMode::Direct, request)
    }
}

pub struct GuardedTransport {
    pub trusted_official_dns: bool,
    pub proxy: ProxyMode,
}

impl Default for GuardedTransport {
    fn default() -> Self {
        Self {
            trusted_official_dns: false,
            proxy: ProxyMode::System,
        }
    }
}

impl HttpTransport for GuardedTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        let proxy = if self.trusted_official_dns {
            ProxyMode::Direct
        } else {
            self.proxy.clone()
        };
        guarded_media_request(&proxy, request, self.trusted_official_dns)
    }

    fn send_trusted(
        &self,
        request: &HttpRequest,
        trusted_official_dns: bool,
    ) -> Result<HttpResponse, String> {
        guarded_media_request(
            &self.proxy,
            request,
            trusted_official_dns || self.trusted_official_dns,
        )
    }
}

impl<T: HttpTransport + ?Sized> HttpTransport for Arc<T> {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        (**self).send(request)
    }
    fn send_trusted(
        &self,
        request: &HttpRequest,
        trusted_official_dns: bool,
    ) -> Result<HttpResponse, String> {
        (**self).send_trusted(request, trusted_official_dns)
    }
}
