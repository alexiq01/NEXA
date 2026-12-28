//! TLS for the VM target (v1.0.0), built on rustls with the `ring`
//! provider.
//!
//! Verification is real by default: [`tls_connect`] mode 0 verifies
//! the peer against the public `WebPKI` roots (`webpki-roots`) and
//! checks the hostname. Mode 2 verifies against caller-supplied CA
//! certificate(s) in PEM form (the self-signed / private-CA path).
//! Mode 1 is explicitly insecure — no verification at all — and
//! exists only for local testing; the stdlib names it
//! `tls_connect_insecure` so it can never be picked by accident.
//! There is no plaintext fallback: a failed handshake is an error.
//!
//! The native target implements the same intrinsic contract in the
//! C runtime (`runtime/native/nexa_runtime.c`) by loading the
//! system OpenSSL at runtime; mode 0 there verifies against the
//! operating system's trust store instead of the bundled `WebPKI`
//! roots. On `wasm32` (browser) every operation here fails with
//! "networking is not available in the browser", matching the
//! plain-TCP stubs in the VM.

use std::io::{Read, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::net::TcpStream;
use std::time::Duration;

/// How [`tls_connect`] verifies the server certificate. The `i64`
/// values are the `__nexa_tls_connect` mode operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsVerify {
    /// Public `WebPKI` roots + hostname check (mode 0).
    WebPki,
    /// No verification at all (mode 1, local testing only).
    Insecure,
    /// Caller-supplied CA PEM text + hostname check (mode 2).
    CaPem,
}

impl TlsVerify {
    /// Decode the intrinsic mode operand.
    ///
    /// # Errors
    /// Returns an error message for an unknown mode.
    pub fn from_mode(mode: i64) -> Result<Self, String> {
        match mode {
            0 => Ok(Self::WebPki),
            1 => Ok(Self::Insecure),
            2 => Ok(Self::CaPem),
            other => Err(format!("invalid TLS verify mode {other}")),
        }
    }
}

/// Encode one unmasked WebSocket frame (RFC 6455 server side).
/// Shared by the VM's `ws_send_frame`/`ws_broadcast` intrinsics;
/// the C runtime has the identical encoder.
#[must_use]
pub fn encode_ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x80 | (opcode & 0x0f));
    let length = payload.len();
    if length < 126 {
        #[allow(clippy::cast_possible_truncation)]
        frame.push(length as u8);
    } else if length <= 0xffff {
        frame.push(126);
        #[allow(clippy::cast_possible_truncation)]
        frame.push((length >> 8) as u8);
        #[allow(clippy::cast_possible_truncation)]
        frame.push(length as u8);
    } else {
        frame.push(127);
        frame.extend_from_slice(&(length as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    frame
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::{Duration, Read, TcpStream, TlsVerify, Write};
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::ring;
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{
        ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, ServerConfig,
        ServerConnection, SignatureScheme, StreamOwned,
    };
    use std::io::{self, Cursor};
    use std::net::{TcpListener, ToSocketAddrs};
    use std::sync::Arc;
    use std::time::Instant;

    /// Handshake budget for connect/accept: a peer that stalls the
    /// handshake must not pin the caller forever.
    const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

    #[allow(deprecated)] // ring provider: no PQ key exchange, by design
    fn provider() -> Arc<rustls::crypto::CryptoProvider> {
        Arc::new(ring::default_provider())
    }

    /// The mode-1 verifier: accepts every certificate. Only wired
    /// up when the caller explicitly asked for insecure mode.
    #[derive(Debug)]
    struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

    impl ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp_response: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    fn client_config(verify: TlsVerify, ca_pem: &str) -> Result<ClientConfig, String> {
        let provider = provider();
        let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?;
        let mut config = match verify {
            TlsVerify::WebPki => {
                let mut roots = RootCertStore::empty();
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                builder.with_root_certificates(roots).with_no_client_auth()
            }
            TlsVerify::CaPem => {
                let mut roots = RootCertStore::empty();
                let mut added = 0usize;
                for cert in rustls_pemfile::certs(&mut Cursor::new(ca_pem.as_bytes())) {
                    let cert = cert.map_err(|error| format!("invalid CA PEM: {error}"))?;
                    roots
                        .add(cert)
                        .map_err(|error| format!("invalid CA certificate: {error}"))?;
                    added += 1;
                }
                if added == 0 {
                    return Err("no CA certificate found in PEM text".to_owned());
                }
                builder.with_root_certificates(roots).with_no_client_auth()
            }
            TlsVerify::Insecure => builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
                .with_no_client_auth(),
        };
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config)
    }

    fn server_config(cert_pem: &str, key_pem: &str) -> Result<ServerConfig, String> {
        let mut certs = Vec::new();
        for cert in rustls_pemfile::certs(&mut Cursor::new(cert_pem.as_bytes())) {
            certs.push(cert.map_err(|error| format!("invalid certificate PEM: {error}"))?);
        }
        if certs.is_empty() {
            return Err("no certificate found in PEM text".to_owned());
        }
        let key = rustls_pemfile::private_key(&mut Cursor::new(key_pem.as_bytes()))
            .map_err(|error| format!("invalid private key PEM: {error}"))?
            .ok_or_else(|| "no private key found in PEM text".to_owned())?;
        let mut config = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|error| format!("invalid TLS server certificate/key: {error}"))?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config)
    }

    enum Inner {
        Client(StreamOwned<ClientConnection, TcpStream>),
        Server(StreamOwned<ServerConnection, TcpStream>),
    }

    /// One TLS stream over a connected TCP socket.
    pub struct TlsStream {
        inner: Inner,
    }

    impl TlsStream {
        fn sock(&self) -> &TcpStream {
            match &self.inner {
                Inner::Client(stream) => &stream.sock,
                Inner::Server(stream) => &stream.sock,
            }
        }

        fn handshake(&mut self) -> Result<(), String> {
            let _ = self.sock().set_read_timeout(Some(HANDSHAKE_TIMEOUT));
            let _ = self.sock().set_write_timeout(Some(HANDSHAKE_TIMEOUT));
            let result = loop {
                let (handshaking, io_result) = match &mut self.inner {
                    Inner::Client(stream) => (
                        stream.conn.is_handshaking(),
                        stream.conn.complete_io(&mut stream.sock),
                    ),
                    Inner::Server(stream) => (
                        stream.conn.is_handshaking(),
                        stream.conn.complete_io(&mut stream.sock),
                    ),
                };
                match io_result {
                    Ok(_) if !handshaking => break Ok(()),
                    Ok((0, 0)) if handshaking => {
                        break Err("TLS handshake failed: connection closed".to_owned());
                    }
                    Ok(_) => {}
                    Err(error) => break Err(format!("TLS handshake failed: {error}")),
                }
            };
            let _ = self.sock().set_read_timeout(None);
            let _ = self.sock().set_write_timeout(None);
            result
        }

        /// Bound blocking reads/writes (`None` clears), like the
        /// plain-TCP timeout intrinsic. A timeout surfaces as an
        /// `io::Error` of kind `WouldBlock`/`TimedOut`.
        ///
        /// # Errors
        /// Returns the OS error when setting the timeout fails.
        pub fn set_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            self.sock().set_read_timeout(timeout)?;
            self.sock().set_write_timeout(timeout)
        }

        /// Send `close_notify` (best effort) and close the socket.
        pub fn shutdown(&mut self) {
            match &mut self.inner {
                Inner::Client(stream) => {
                    stream.conn.send_close_notify();
                    let _ = stream.conn.complete_io(&mut stream.sock);
                }
                Inner::Server(stream) => {
                    stream.conn.send_close_notify();
                    let _ = stream.conn.complete_io(&mut stream.sock);
                }
            }
            let _ = self.sock().shutdown(std::net::Shutdown::Both);
        }
    }

    impl Read for TlsStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let result = match &mut self.inner {
                Inner::Client(stream) => stream.read(buffer),
                Inner::Server(stream) => stream.read(buffer),
            };
            // A peer that closes without close_notify (curl and
            // most HTTP clients do) is EOF, matching plain TCP and
            // the native OpenSSL mapping.
            match result {
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
                other => other,
            }
        }
    }

    impl Write for TlsStream {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            match &mut self.inner {
                Inner::Client(stream) => stream.write(buffer),
                Inner::Server(stream) => stream.write(buffer),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            match &mut self.inner {
                Inner::Client(stream) => stream.flush(),
                Inner::Server(stream) => stream.flush(),
            }
        }
    }

    /// Connect to `host:port` and complete the TLS handshake.
    /// `ca_pem` is only read in [`TlsVerify::CaPem`] mode.
    ///
    /// # Errors
    /// Returns a message for resolution, connection, certificate
    /// verification, or handshake failures.
    pub fn tls_connect(
        host: &str,
        port: i64,
        verify: TlsVerify,
        ca_pem: &str,
    ) -> Result<TlsStream, String> {
        let port = u16::try_from(port).map_err(|_| format!("invalid port {port}"))?;
        let config = Arc::new(client_config(verify, ca_pem)?);
        let server_name = ServerName::try_from(host.to_owned())
            .map_err(|_| format!("invalid TLS server name {host}"))?;
        let addresses = (host, port)
            .to_socket_addrs()
            .map_err(|error| error.to_string())?;
        let mut last_error = format!("could not resolve {host}:{port}");
        for address in addresses {
            match TcpStream::connect(address) {
                Ok(sock) => {
                    let connection =
                        ClientConnection::new(Arc::clone(&config), server_name.clone())
                            .map_err(|error| error.to_string())?;
                    let mut stream = TlsStream {
                        inner: Inner::Client(StreamOwned::new(connection, sock)),
                    };
                    stream.handshake()?;
                    return Ok(stream);
                }
                Err(error) => last_error = error.to_string(),
            }
        }
        Err(last_error)
    }

    /// A TLS listener: a TCP listener plus the server config every
    /// accepted connection handshakes with.
    pub struct TlsListener {
        listener: TcpListener,
        config: Arc<ServerConfig>,
    }

    impl TlsListener {
        /// The bound port, or -1 when it cannot be read.
        #[must_use]
        pub fn local_port(&self) -> i64 {
            self.listener
                .local_addr()
                .map_or(-1, |addr| i64::from(addr.port()))
        }

        /// Accept one connection and complete its handshake,
        /// waiting at most `millis` for a connection to arrive
        /// (negative waits forever, 0 polls once). A timeout is
        /// `Err("timed out")`; a handshake failure is an `Err`
        /// and the listener stays usable.
        ///
        /// # Errors
        /// Returns a message for accept or handshake failures.
        pub fn accept_timeout(&self, millis: i64) -> Result<TlsStream, String> {
            let sock = accept_tcp_timeout(&self.listener, millis)?;
            let connection = ServerConnection::new(Arc::clone(&self.config))
                .map_err(|error| error.to_string())?;
            let mut stream = TlsStream {
                inner: Inner::Server(StreamOwned::new(connection, sock)),
            };
            stream.handshake()?;
            Ok(stream)
        }
    }

    /// Bind a TLS listener on all interfaces. `cert_pem` is the
    /// certificate chain and `key_pem` the private key, both as
    /// PEM *contents*. Port 0 picks an ephemeral port.
    ///
    /// # Errors
    /// Returns a message for invalid PEM or bind failures.
    pub fn tls_listen(port: i64, cert_pem: &str, key_pem: &str) -> Result<TlsListener, String> {
        let port = u16::try_from(port).map_err(|_| format!("invalid port {port}"))?;
        let config = Arc::new(server_config(cert_pem, key_pem)?);
        let listener = TcpListener::bind(("0.0.0.0", port)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(TlsListener { listener, config })
    }

    /// Accept on a nonblocking listener with a bounded wait.
    /// Shared with the VM's plain `tcp_accept_timeout` intrinsic.
    ///
    /// # Errors
    /// `Err("timed out")` on timeout, otherwise the OS message.
    pub fn accept_tcp_timeout(listener: &TcpListener, millis: i64) -> Result<TcpStream, String> {
        let deadline = if millis < 0 {
            None
        } else {
            Some(Instant::now() + Duration::from_millis(u64::try_from(millis).unwrap_or(u64::MAX)))
        };
        loop {
            match listener.accept() {
                Ok((stream, _peer)) => {
                    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
                    return Ok(stream);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if let Some(deadline) = deadline {
                        if Instant::now() >= deadline {
                            return Err("timed out".to_owned());
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::{Duration, Read, TlsVerify, Write};
    use std::io;

    const BROWSER: &str = "networking is not available in the browser";

    /// Browser stub: no sockets exist, so no TLS stream can exist.
    pub struct TlsStream {
        _private: (),
    }

    impl TlsStream {
        /// # Errors
        /// Always fails in the browser.
        pub fn set_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, BROWSER))
        }

        /// No-op stub.
        pub fn shutdown(&mut self) {}
    }

    impl Read for TlsStream {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::Unsupported, BROWSER))
        }
    }

    impl Write for TlsStream {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::Unsupported, BROWSER))
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, BROWSER))
        }
    }

    /// Browser stub listener.
    pub struct TlsListener {
        _private: (),
    }

    impl TlsListener {
        /// Always -1 in the browser.
        #[must_use]
        pub fn local_port(&self) -> i64 {
            -1
        }

        /// # Errors
        /// Always fails in the browser.
        pub fn accept_timeout(&self, _millis: i64) -> Result<TlsStream, String> {
            Err(BROWSER.to_owned())
        }
    }

    /// # Errors
    /// Always fails in the browser.
    pub fn tls_connect(
        _host: &str,
        _port: i64,
        _verify: TlsVerify,
        _ca_pem: &str,
    ) -> Result<TlsStream, String> {
        Err(BROWSER.to_owned())
    }

    /// # Errors
    /// Always fails in the browser.
    pub fn tls_listen(_port: i64, _cert_pem: &str, _key_pem: &str) -> Result<TlsListener, String> {
        Err(BROWSER.to_owned())
    }

    /// # Errors
    /// Always fails in the browser.
    pub fn accept_tcp_timeout(
        _listener: &std::net::TcpListener,
        _millis: i64,
    ) -> Result<std::net::TcpStream, String> {
        Err(BROWSER.to_owned())
    }
}

pub use imp::{accept_tcp_timeout, tls_connect, tls_listen, TlsListener, TlsStream};

#[cfg(test)]
mod tests {
    use super::*;

    // Test fixtures: a throwaway CA and a leaf for localhost /
    // 127.0.0.1 signed by it. Test-only; never real credentials.
    // (A single self-signed cert cannot serve as both CA and
    // end-entity under WebPKI rules, hence the pair.)
    const CA_PEM: &str = include_str!("testdata/test_ca.pem");
    const CERT_PEM: &str = include_str!("testdata/test_cert.pem");
    const KEY_PEM: &str = include_str!("testdata/test_key.pem");

    #[test]
    fn ws_frame_encoding_lengths() {
        assert_eq!(encode_ws_frame(1, b"hi"), vec![0x81, 2, b'h', b'i']);
        let medium = encode_ws_frame(1, &[7u8; 200]);
        assert_eq!(&medium[..4], &[0x81, 126, 0, 200]);
        let large = encode_ws_frame(1, &vec![7u8; 70_000]);
        assert_eq!(large[1], 127);
        assert_eq!(&large[2..10], &70_000u64.to_be_bytes());
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn echo_once(listener: TlsListener) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut stream = listener.accept_timeout(10_000).expect("accept");
            let mut buffer = [0u8; 64];
            let read = stream.read(&mut buffer).expect("read");
            stream.write_all(&buffer[..read]).expect("write");
            stream.shutdown();
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tls_round_trip_insecure_and_ca_modes() {
        for verify in [TlsVerify::Insecure, TlsVerify::CaPem] {
            let listener = tls_listen(0, CERT_PEM, KEY_PEM).expect("listen");
            let port = listener.local_port();
            let server = echo_once(listener);
            let mut client = tls_connect("127.0.0.1", port, verify, CA_PEM).expect("connect");
            client.write_all(b"ping").expect("write");
            let mut buffer = [0u8; 64];
            let read = client.read(&mut buffer).expect("read");
            assert_eq!(&buffer[..read], b"ping");
            client.shutdown();
            server.join().expect("server thread");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tls_webpki_mode_rejects_self_signed() {
        let listener = tls_listen(0, CERT_PEM, KEY_PEM).expect("listen");
        let port = listener.local_port();
        let server = std::thread::spawn(move || {
            // The handshake must fail on the server side too; the
            // accept error is the expected outcome.
            let _ = listener.accept_timeout(10_000);
        });
        let result = tls_connect("127.0.0.1", port, TlsVerify::WebPki, "");
        assert!(result.is_err(), "self-signed cert must not verify");
        server.join().expect("server thread");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tls_listen_rejects_bad_pem() {
        assert!(tls_listen(0, "not pem", KEY_PEM).is_err());
        assert!(tls_listen(0, CERT_PEM, "not pem").is_err());
    }
}
