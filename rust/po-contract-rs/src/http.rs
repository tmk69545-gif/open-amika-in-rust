//! Shared `reqwest` client factory that avoids Android `rustls-platform-verifier`
//! JNI initialization panics in CLI/Termux binaries by embedding Mozilla WebPKI roots.

#![forbid(unsafe_code)]

use reqwest::{Client, ClientBuilder};

#[cfg(any(target_os = "android", test))]
fn webpki_tls_config() -> rustls::ClientConfig {
    use std::sync::{Arc, OnceLock};

    static CFG: OnceLock<rustls::ClientConfig> = OnceLock::new();
    CFG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = rustls::crypto::CryptoProvider::get_default()
            .cloned()
            .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()));
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("valid default TLS protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth()
    })
    .clone()
}

/// Returns a `ClientBuilder` safe for standalone Android Termux CLI as well as desktop OSes.
pub fn client_builder() -> ClientBuilder {
    #[cfg(target_os = "android")]
    {
        Client::builder().tls_backend_preconfigured(webpki_tls_config())
    }
    #[cfg(not(target_os = "android"))]
    {
        Client::builder()
    }
}

/// Builds a ready-to-use `Client` via `client_builder()`.
pub fn client() -> Client {
    #[cfg(target_os = "android")]
    {
        client_builder()
            .build()
            .expect("valid preconfigured WebPKI TLS client")
    }
    #[cfg(not(target_os = "android"))]
    {
        client_builder().build().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webpki_client_builder_compiles_and_builds() {
        let built = Client::builder()
            .tls_backend_preconfigured(webpki_tls_config())
            .timeout(std::time::Duration::from_secs(5))
            .build();
        assert!(built.is_ok());
        assert!(
            client_builder()
                .timeout(std::time::Duration::from_secs(2))
                .build()
                .is_ok()
        );
        let _ = client();
    }
}
