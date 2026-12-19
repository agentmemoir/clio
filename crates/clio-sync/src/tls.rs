// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the optional TLS layer of the sync transport:
//! the certificate and key a server serves with, the roots a client trusts, the
//! server handshake under the total request deadline, and the server stream that
//! carries plain TCP or TLS once a connection is accepted.
//!
//! ## Owns
//! - `ServerTls` (the PEM files a server serves TLS with) and the server config
//! - The `https://` remote form that makes the client speak TLS, and the client
//!   roots: the bundled public roots plus an operator-named CA file
//! - `Conn`, the accepted server stream, and its close
//! - The server handshake, bounded by the same deadline as the request read
//!
//! ## Does not own
//! - HTTP framing and the read bounds (`http`)
//! - Connection lifecycle and refusal statuses (`server_conn`)
//! - Where the file paths come from (operator settings, read by the callers)
//!
//! ## Boundary
//!
//! Changes to how the sync transport sets up or carries TLS should normally
//! require changes here. Changes to HTTP framing or route semantics should not.
//!
//! Keep this module focused on the TLS layer of the sync transport.
//!
//! # Why the server does not use `rustls::StreamOwned`
//!
//! A `StreamOwned` read loops on the socket until a whole TLS record, or the
//! whole handshake, has arrived. Each socket read is bounded by the per-read
//! slice, but that loop is not, so a peer that sends one byte per slice could
//! hold a connection slot far past the total request deadline. The server stream
//! here does at most one socket read per call and answers "no plaintext yet" with
//! `WouldBlock`, so the read loop in `http` checks the deadline between socket
//! reads exactly as it does for plain TCP. The client keeps `StreamOwned`: it
//! talks only to the peer its operator named, with the same per-read timeout as
//! its plain path.

use crate::http::{READ_SLICE, ReadRequestError};
use clio_types::{AmError, ErrorCode};
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The remote prefix that makes the sync client speak TLS:
/// `https://host:port`. A bare `host:port` remote stays plain HTTP.
pub(crate) const HTTPS_PREFIX: &str = "https://";

/// The PEM files a sync server serves TLS with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTls {
    /// Certificate chain, leaf first.
    pub cert_file: PathBuf,
    /// Private key of the leaf certificate.
    pub key_file: PathBuf,
}

/// The server config built from the PEM files. It is built when the server
/// starts, so a file that cannot be used refuses the serve call at once instead
/// of failing every handshake later.
///
/// # Errors
/// A file cannot be read, holds no certificate or key, or the key does not fit
/// the certificate.
pub(crate) fn server_config(tls: &ServerTls) -> Result<Arc<ServerConfig>, AmError> {
    let certs = read_certs(&tls.cert_file)?;
    let key = PrivateKeyDer::from_pem_file(&tls.key_file).map_err(|e| {
        setup(format!(
            "the sync TLS key file `{}` could not be read: {e}",
            tls.key_file.display()
        ))
    })?;
    let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| setup(format!("sync TLS setup failed: {e}")))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| {
            setup(format!(
                "the sync TLS certificate and key cannot serve together: {e}"
            ))
        })?;
    Ok(Arc::new(config))
}

/// The client config: the bundled public roots, plus every certificate in the
/// operator's CA file when one is named.
///
/// # Errors
/// The CA file cannot be read or holds no usable certificate.
pub(crate) fn client_config(ca_file: Option<&Path>) -> Result<Arc<ClientConfig>, AmError> {
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    if let Some(path) = ca_file {
        let (added, _) = roots.add_parsable_certificates(read_certs(path)?);
        if added == 0 {
            return Err(setup(format!(
                "the sync TLS CA file `{}` holds no usable certificate",
                path.display()
            )));
        }
    }
    let config = ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| setup(format!("sync TLS setup failed: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Every certificate in a PEM file.
fn read_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, AmError> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(path)
        .and_then(Iterator::collect)
        .map_err(|e| {
            setup(format!(
                "the sync TLS certificate file `{}` could not be read: {e}",
                path.display()
            ))
        })?;
    if certs.is_empty() {
        return Err(setup(format!(
            "the sync TLS certificate file `{}` holds no certificate",
            path.display()
        )));
    }
    Ok(certs)
}

fn setup(message: String) -> AmError {
    AmError::new(ErrorCode::InvalidArgument, message)
}

/// Split a sync remote into the `host:port` to connect to and whether the
/// exchange runs over TLS.
pub(crate) fn split_remote(remote: &str) -> (&str, bool) {
    remote
        .strip_prefix(HTTPS_PREFIX)
        .map_or((remote, false), |addr| (addr, true))
}

/// The TLS server name a `host:port` address names: the host, without the
/// brackets an IPv6 address carries.
pub(crate) fn server_name(addr: &str) -> Result<ServerName<'static>, AmError> {
    let host = addr.rsplit_once(':').map_or(addr, |(host, _)| host);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    ServerName::try_from(host.to_owned()).map_err(|e| {
        setup(format!(
            "the sync remote `{addr}` names no usable TLS server name: {e}"
        ))
    })
}

/// Start TLS on a connected client socket. The handshake runs on the first
/// write, and it fails unless the server's certificate chains to a trusted root
/// and names the host in `addr`.
///
/// # Errors
/// The CA file cannot be used, or `addr` names no usable server name.
pub(crate) fn connect(
    addr: &str,
    sock: TcpStream,
    ca_file: Option<&Path>,
) -> Result<rustls::StreamOwned<ClientConnection, TcpStream>, AmError> {
    let conn = ClientConnection::new(client_config(ca_file)?, server_name(addr)?)
        .map_err(|e| setup(format!("sync TLS setup failed: {e}")))?;
    Ok(rustls::StreamOwned::new(conn, sock))
}

/// One accepted server connection: plain TCP, or TLS over TCP.
pub(crate) enum Conn {
    Plain(TcpStream),
    Tls(Box<TlsConn>),
}

/// A server TLS session and its socket.
pub(crate) struct TlsConn {
    conn: ServerConnection,
    sock: TcpStream,
}

impl Conn {
    fn sock(&self) -> &TcpStream {
        match self {
            Self::Plain(sock) => sock,
            Self::Tls(tls) => &tls.sock,
        }
    }

    /// Bound the next socket read.
    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.sock().set_read_timeout(timeout)
    }

    /// End the response. A TLS stream sends its close alert first, so the peer
    /// reads a clean end; then the write side of the socket is shut down. Best
    /// effort by decision: a peer that is already gone has nothing left to read.
    pub(crate) fn close_write(&mut self) {
        if let Self::Tls(tls) = self {
            tls.conn.send_close_notify();
            let _ = tls.flush_tls();
        }
        let _ = self.sock().shutdown(Shutdown::Write);
    }
}

impl From<TcpStream> for Conn {
    fn from(sock: TcpStream) -> Self {
        Self::Plain(sock)
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(sock) => sock.read(buf),
            Self::Tls(tls) => tls.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(sock) => sock.write(buf),
            Self::Tls(tls) => tls.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(sock) => sock.flush(),
            Self::Tls(tls) => tls.flush(),
        }
    }
}

impl TlsConn {
    /// Send every TLS record rustls has queued.
    fn flush_tls(&mut self) -> io::Result<()> {
        while self.conn.wants_write() {
            self.conn.write_tls(&mut self.sock)?;
        }
        Ok(())
    }

    /// One socket read, then the records it completed. Nothing is written.
    fn ingest(&mut self) -> io::Result<usize> {
        let n = self.conn.read_tls(&mut self.sock)?;
        self.conn.process_new_packets().map_err(io::Error::other)?;
        Ok(n)
    }

    /// [`Self::ingest`], then whatever rustls queued in answer, an alert
    /// included, is sent before the result is reported.
    fn receive(&mut self) -> io::Result<usize> {
        let received = self.ingest();
        let flushed = self.flush_tls();
        received.and_then(|n| flushed.map(|()| n))
    }

    /// Plaintext already decrypted, or `None` when there is none yet.
    fn plaintext(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        match self.conn.reader().read(buf) {
            Ok(n) => Ok(Some(n)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl Read for TlsConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(n) = self.plaintext(buf)? {
            return Ok(n);
        }
        self.receive()?;
        self.plaintext(buf)?
            .ok_or_else(|| io::ErrorKind::WouldBlock.into())
    }
}

impl Write for TlsConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.conn.writer().write(buf)?;
        self.flush_tls()?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.conn.writer().flush()?;
        self.flush_tls()?;
        self.sock.flush()
    }
}

/// Run the server handshake on an accepted socket under the total request
/// deadline, one socket read or write at a time, so a peer that drips its
/// handshake is cut off at the deadline as a slow request is.
///
/// # Errors
/// [`ReadRequestError::Deadline`] when the deadline passes first;
/// [`ReadRequestError::Io`] for a socket failure, a peer that closes, or a
/// handshake rustls refuses.
pub(crate) fn accept(
    config: &Arc<ServerConfig>,
    sock: TcpStream,
    deadline: Instant,
) -> Result<Conn, ReadRequestError> {
    let conn = ServerConnection::new(Arc::clone(config))
        .map_err(|e| ReadRequestError::Io(io::Error::other(e)))?;
    let mut tls = TlsConn { conn, sock };
    while tls.conn.is_handshaking() || tls.conn.wants_write() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ReadRequestError::Deadline);
        }
        let slice = Some(remaining.min(READ_SLICE));
        tls.sock
            .set_read_timeout(slice)
            .and_then(|()| tls.sock.set_write_timeout(slice))
            .map_err(ReadRequestError::Io)?;
        // One socket call per step, so the deadline is checked between them.
        let step = if tls.conn.wants_write() {
            tls.conn.write_tls(&mut tls.sock)
        } else {
            tls.ingest()
        };
        match step {
            Ok(0) => return Err(ReadRequestError::Io(io::ErrorKind::UnexpectedEof.into())),
            Ok(_) => {}
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {
            }
            Err(e) => {
                // Best effort: the alert that names the refusal.
                let _ = tls.conn.write_tls(&mut tls.sock);
                return Err(ReadRequestError::Io(e));
            }
        }
    }
    tls.sock
        .set_write_timeout(Some(READ_SLICE))
        .map_err(ReadRequestError::Io)?;
    Ok(Conn::Tls(Box::new(tls)))
}

#[cfg(test)]
#[path = "tls_tests.rs"]
pub(crate) mod tls_tests;
