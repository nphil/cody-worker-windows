//! Whether somebody watches this PC from afar. The games' own signs say nothing when the owner's desktop is streamed,
//! so Punktfunk, the streaming program, is asked: on this PC only, with the token and the certificate it wrote into
//! its folder for its own icon by the clock. Missing or silent counts as nobody watching.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};

const PATIENCE: Duration = Duration::from_secs(2);
/// Far more than a summary is.
const LIMIT: u64 = 64 * 1024;

/// Exactly this certificate and no other; who signed it does not matter.
#[derive(Debug)]
struct Pinned(CertificateDer<'static>, Arc<CryptoProvider>);

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if end.as_ref() == self.0.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("this is not Punktfunk's certificate".into()))
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, signature, &self.1.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, signature, &self.1.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.signature_verification_algorithms.supported_schemes()
    }
}

/// TLS with `ring`: the other choice wants an assembler to build for Windows from Linux.
#[allow(deprecated)]
pub fn crypto() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The value of a `NAME=value` file, or the file's one line.
fn written(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().next()?.trim();
    Some(line.split_once('=').map_or(line, |(_, value)| value).to_string())
}

/// Whether pictures go to somebody, as Punktfunk whose folder this is says it.
pub fn streaming(folder: &Path) -> bool {
    ask(folder).unwrap_or(false)
}

fn ask(folder: &Path) -> Option<bool> {
    let endpoint = written(&folder.join("mgmt-endpoint"))?;
    let at: SocketAddr = endpoint.trim_start_matches("https://").trim_end_matches('/').parse().ok()?;
    // The token goes to this PC and nowhere else.
    if !at.ip().is_loopback() {
        return None;
    }
    let token = written(&folder.join("tray-token")).filter(|t| t.bytes().all(|b| b.is_ascii_graphic()))?;
    let certificate =
        ["native-cert.pem", "cert.pem"].iter().find_map(|name| CertificateDer::from_pem_file(folder.join(name)).ok())?;
    let provider = crypto();
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned(certificate, provider)))
        .with_no_client_auth();
    let body = fetch(at, Arc::new(config), &token).ok()?;
    serde_json::from_slice::<Summary>(&body).ok().map(|s| s.video_streaming)
}

#[derive(serde::Deserialize)]
struct Summary {
    video_streaming: bool,
}

/// HTTP/1.0, so that the answer ends where the connection ends.
fn fetch(at: SocketAddr, config: Arc<ClientConfig>, token: &str) -> io::Result<Vec<u8>> {
    let socket = TcpStream::connect_timeout(&at, PATIENCE)?;
    socket.set_read_timeout(Some(PATIENCE))?;
    socket.set_write_timeout(Some(PATIENCE))?;
    let name = ServerName::try_from("localhost").map_err(io::Error::other)?;
    let mut stream = StreamOwned::new(ClientConnection::new(config, name).map_err(io::Error::other)?, socket);
    stream.write_all(
        format!("GET /api/v1/local/summary HTTP/1.0\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n").as_bytes(),
    )?;
    let mut answer = Vec::new();
    match (&mut stream).take(LIMIT).read_to_end(&mut answer) {
        Ok(_) => {}
        // Closing without saying goodbye is how some servers end an answer.
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {}
        Err(e) => return Err(e),
    }
    let head = answer.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| io::Error::other("cut off"))?;
    if !answer.starts_with(b"HTTP/1.") || answer.get(9..12) != Some(b"200") {
        return Err(io::Error::other("refused"));
    }
    Ok(answer.split_off(head + 4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A stand-in for Punktfunk in `folder`, answering one request with `answer`; returns what it was sent.
    fn punktfunk(folder: &Path, answer: &'static str) -> std::thread::JoinHandle<String> {
        std::fs::create_dir_all(folder).unwrap();
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        std::fs::write(folder.join("cert.pem"), made.cert.pem()).unwrap();
        let provider = crypto();
        let key = rustls::pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(folder.join("mgmt-endpoint"), format!("PUNKTFUNK_MGMT_URL=https://{}\n", listener.local_addr().unwrap()))
            .unwrap();
        std::fs::write(folder.join("tray-token"), "PUNKTFUNK_TRAY_TOKEN=abc123\n").unwrap();
        std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut stream = StreamOwned::new(rustls::ServerConnection::new(Arc::new(config)).unwrap(), socket);
            let mut request = [0; 512];
            let Ok(n) = stream.read(&mut request) else { return String::new() };
            let _ = stream.write_all(answer.as_bytes());
            stream.conn.send_close_notify();
            let _ = stream.flush();
            String::from_utf8_lossy(&request[..n]).into_owned()
        })
    }

    #[test]
    fn a_stream_is_seen_and_everything_else_counts_as_none() {
        let dir = std::env::temp_dir().join(format!("cody-punktfunk-{}", std::process::id()));
        assert!(!streaming(&dir), "no Punktfunk");
        let cases = [
            ("HTTP/1.0 200 OK\r\n\r\n{\"video_streaming\": true}", true),
            ("HTTP/1.0 200 OK\r\n\r\n{\"video_streaming\": false}", false),
            ("HTTP/1.0 401 Unauthorized\r\n\r\n{\"video_streaming\": true}", false),
        ];
        for (answer, seen) in cases {
            let server = punktfunk(&dir, answer);
            assert_eq!(streaming(&dir), seen, "{answer}");
            assert!(server.join().unwrap().contains("Authorization: Bearer abc123"));
        }
        // Another certificate than the one in the folder gets no token.
        let server = punktfunk(&dir, "HTTP/1.0 200 OK\r\n\r\n");
        let other = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        std::fs::write(dir.join("cert.pem"), other.cert.pem()).unwrap();
        assert!(!streaming(&dir));
        assert_eq!(server.join().unwrap(), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
