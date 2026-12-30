//! MASQUE endpoint authentication: the enrollment SPKI is
//! the trust anchor. Own port of the MIT usque-rs TLS shape
//! (see NOTICE). H3 uses rustls with a pin verifier (quiche/
//! boring cannot link beside wreq's btls); H2 uses btls
//! with the same pin. Client certificate is short-lived,
//! self-signed from the device key, never written to disk.

use std::sync::Arc;

use anyhow::{Context, ensure};
use base64::Engine as _;
use btls::asn1::Asn1Time;
use btls::bn::BigNum;
use btls::hash::MessageDigest;
use btls::pkey::{PKey, Private, Public};
use btls::ssl::{
    SslAlert, SslConnector, SslContextBuilder, SslMethod, SslVerifyError, SslVerifyMode,
};
use btls::x509::{X509, X509Name};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};

use super::register::Credentials;

#[derive(Clone)]
pub struct TlsMaterial {
    key: PKey<Private>,
    pin: PKey<Public>,
}

pub fn prepare(credentials: &Credentials) -> anyhow::Result<TlsMaterial> {
    let der = base64::engine::general_purpose::STANDARD
        .decode(&credentials.private_key)
        .context("stored device key is not base64")?;
    let key = PKey::private_key_from_der(&der).context("stored device key is invalid")?;
    ensure!(key.ec_key().is_ok(), "device key must be ECDSA");
    let pin = PKey::public_key_from_pem(credentials.endpoint_pub_key.as_bytes())
        .context("invalid endpoint public key PEM")?;
    ensure!(pin.ec_key().is_ok(), "endpoint key must be ECDSA");
    Ok(TlsMaterial { key, pin })
}

fn client_certificate(key: &PKey<Private>) -> anyhow::Result<X509> {
    let mut builder = X509::builder()?;
    builder.set_version(2)?;
    let serial = BigNum::from_u32(1)?.to_asn1_integer()?;
    builder.set_serial_number(&serial)?;
    let name = X509Name::builder()?.build();
    builder.set_subject_name(&name)?;
    builder.set_issuer_name(&name)?;
    builder.set_pubkey(key)?;
    let now = Asn1Time::days_from_now(0)?;
    builder.set_not_before(&now)?;
    let tomorrow = Asn1Time::days_from_now(1)?;
    builder.set_not_after(&tomorrow)?;
    builder.sign(key, MessageDigest::sha256())?;
    Ok(builder.build())
}

fn matches_pin(peer: Option<&X509>, pin: &PKey<Public>) -> anyhow::Result<()> {
    let cert = peer.context("missing endpoint certificate")?;
    ensure!(
        cert.public_key()?.public_eq(pin),
        "endpoint certificate does not match the pinned key"
    );
    Ok(())
}

/// rustls verifier: accept only the enrollment SPKI pin.
/// Signature checks still run through the aws-lc-rs provider.
#[derive(Debug)]
struct PinVerifier {
    spki_der: Vec<u8>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let (_, cert) = x509_parser::parse_x509_certificate(end_entity.as_ref())
            .map_err(|_| rustls::Error::General("unparsable endpoint certificate".into()))?;
        if cert.public_key().raw == self.spki_der.as_slice() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "endpoint certificate does not match the pinned key".into(),
            ))
        }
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
            &self.provider.signature_verification_algorithms,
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
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl TlsMaterial {
    pub fn quic_client_config(&self) -> anyhow::Result<quinn::ClientConfig> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = PinVerifier {
            spki_der: self.pin.public_key_to_der()?,
            provider: provider.clone(),
        };
        let cert = client_certificate(&self.key)?;
        let cert_der = CertificateDer::from(cert.to_der()?);
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            self.key.private_key_to_der_pkcs8()?,
        ));
        let mut rustls_config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_client_auth_cert(vec![cert_der], key_der)?;
        rustls_config.alpn_protocols = vec![b"h3".to_vec()];
        let quic_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(rustls_config)
            .context("rustls config rejected for QUIC")?;
        let mut client = quinn::ClientConfig::new(Arc::new(quic_crypto));
        // MASQUE session is long-lived with idle gaps
        // between provider requests: keep-alive prevents
        // NAT/endpoint idle teardown resetting the first
        // CONNECT stream after a quiet period; idle
        // timeout stays generous but bounded. MTU left
        // to quinn discovery (device path unknown).
        let mut transport = quinn::TransportConfig::default();
        transport.keep_alive_interval(Some(std::time::Duration::from_secs(15)));
        transport.max_idle_timeout(Some(
            quinn::IdleTimeout::try_from(std::time::Duration::from_secs(120))
                .context("idle timeout out of range")?,
        ));
        transport.max_concurrent_bidi_streams(256u32.into());
        client.transport_config(Arc::new(transport));
        Ok(client)
    }

    fn configure_btls(&self, tls: &mut SslContextBuilder) -> anyhow::Result<()> {
        tls.set_curves_list("X25519MLKEM768:X25519:P-256:P-384")?;
        let cert = client_certificate(&self.key)?;
        tls.set_certificate(&cert)?;
        tls.set_private_key(&self.key)?;
        tls.check_private_key()?;
        let pin = self.pin.clone();
        // Reject a pin mismatch before sending our client
        // certificate, including on a resumed connection.
        tls.set_custom_verify_callback(SslVerifyMode::PEER, move |ssl| {
            matches_pin(ssl.peer_certificate().as_ref(), &pin)
                .map_err(|_| SslVerifyError::Invalid(SslAlert::BAD_CERTIFICATE))
        });
        Ok(())
    }

    pub async fn connect_h2(
        &self,
        endpoint: std::net::SocketAddr,
        sni: &str,
    ) -> anyhow::Result<tokio_btls::SslStream<tokio::net::TcpStream>> {
        let mut tls = SslConnector::builder(SslMethod::tls())?;
        tls.set_alpn_protos(b"\x02h2")?;
        self.configure_btls(&mut tls)?;
        let connector = tls.build();
        let socket = connect_tcp(endpoint).await?;
        socket.set_nodelay(true)?;
        let ssl = connector.configure()?.into_ssl(sni)?;
        let mut stream = tokio_btls::SslStream::new(ssl, socket)?;
        std::pin::Pin::new(&mut stream)
            .connect()
            .await
            .map_err(|error| {
                // Bounded, classified log text: raw
                // btls cert tokens in the serve log
                // read as cert spam on device probes;
                // the pin-mismatch meaning is kept.
                let text = error.to_string();
                if text.contains("CERTIFICATE") || text.contains("certificate") {
                    anyhow::anyhow!(
                        "HTTP/2 TLS handshake failed: endpoint certificate does not match pinned key"
                    )
                } else {
                    anyhow::anyhow!("HTTP/2 TLS handshake failed: {text}")
                }
            })?;
        ensure!(
            stream.ssl().peer_certificate().is_some(),
            "endpoint sent no certificate"
        );
        ensure!(
            stream.ssl().selected_alpn_protocol() == Some(b"h2"),
            "endpoint did not negotiate h2 ALPN"
        );
        Ok(stream)
    }
}

/// TCP to the MASQUE endpoint. Sandboxed VMs intercept
/// direct TCP and only allow egress through an HTTP proxy;
/// when a proxy env is present, tunnel via CONNECT first
/// (mTLS pin still verifies end-to-end). On device there
/// is no proxy env and this is a plain direct connect.
async fn connect_tcp(endpoint: std::net::SocketAddr) -> anyhow::Result<tokio::net::TcpStream> {
    // Egress proxies occasionally close CONNECT with no
    // response; bounded retry, then fail honestly.
    let mut last_error = None;
    for _ in 0..3 {
        match connect_tcp_once(endpoint).await {
            Ok(socket) => return Ok(socket),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.expect("retry loop ran"))
}

async fn connect_tcp_once(endpoint: std::net::SocketAddr) -> anyhow::Result<tokio::net::TcpStream> {
    use std::fmt::Write as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let proxy = std::env::var("HTTPS_PROXY")
        .or_else(|_| std::env::var("https_proxy"))
        .ok()
        .filter(|value| !value.is_empty());
    let Some(proxy) = proxy else {
        return Ok(tokio::net::TcpStream::connect(endpoint).await?);
    };
    let authority = proxy
        .strip_prefix("http://")
        .context("only http:// proxy env supported for warp h2")?;
    let (credentials, host_port) = match authority.rsplit_once('@') {
        Some((credentials, host_port)) => (Some(credentials), host_port),
        None => (None, authority),
    };
    // Try every resolved proxy address (IPv6 first): some
    // egress proxies only accept on one family.
    let mut addresses: Vec<std::net::SocketAddr> =
        tokio::net::lookup_host(host_port).await?.collect();
    addresses.sort_by_key(|addr| !addr.is_ipv6());
    let mut socket = None;
    for address in addresses {
        if let Ok(stream) = tokio::net::TcpStream::connect(address).await {
            socket = Some(stream);
            break;
        }
    }
    let mut socket = socket.context("proxy connect failed")?;
    let mut request = format!("CONNECT {endpoint} HTTP/1.1\r\nHost: {endpoint}\r\n");
    if let Some(credentials) = credentials {
        let encoded = base64::engine::general_purpose::STANDARD.encode(credentials);
        let _ = write!(request, "Proxy-Authorization: Basic {encoded}\r\n");
    }
    request.push_str("\r\n");
    socket.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    let mut byte = [0u8; 1];
    while !response.ends_with(b"\r\n\r\n") {
        ensure!(response.len() < 8192, "proxy CONNECT response too large");
        let read = socket.read(&mut byte).await?;
        ensure!(
            read == 1,
            "proxy closed during CONNECT after {} bytes: {}",
            response.len(),
            String::from_utf8_lossy(&response)
        );
        response.push(byte[0]);
    }
    let status = std::str::from_utf8(&response)
        .ok()
        .and_then(|text| text.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .context("proxy CONNECT response invalid")?;
    ensure!(status == 200, "proxy CONNECT rejected with HTTP {status}");
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use super::{client_certificate, matches_pin};
    use btls::ec::{EcGroup, EcKey};
    use btls::nid::Nid;
    use btls::pkey::PKey;

    fn key() -> PKey<btls::pkey::Private> {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
    }

    #[test]
    fn pin_rejects_unrelated_certificate() {
        let device = key();
        let cert = client_certificate(&device).unwrap();
        let other = client_certificate(&key()).unwrap();
        let public = PKey::public_key_from_der(&device.public_key_to_der().unwrap()).unwrap();
        assert!(matches_pin(None, &public).is_err());
        assert!(matches_pin(Some(&other), &public).is_err());
        matches_pin(Some(&cert), &public).unwrap();
    }
}
