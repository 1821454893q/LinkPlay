use aes::{
    cipher::{BlockDecrypt, BlockEncrypt, KeyInit},
    Aes128,
};
use rand::{random, rngs::OsRng};
use rsa::{
    pkcs8::{DecodePublicKey, EncodePrivateKey},
    Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey,
};
use rustls::{
    client::danger::HandshakeSignatureValid,
    crypto,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    DigitallySignedStruct, DistinguishedName, Error, ServerConfig, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::{net::IpAddr, sync::Arc, time::Instant};
use x509_parser::{parse_x509_certificate, pem::parse_x509_pem};

// LinkPlay's Windows GNU toolchain uses ring for the RSA-based GameStream handshake.
#[allow(deprecated)]
fn provider() -> crypto::CryptoProvider { crypto::ring::default_provider() }

pub struct Identity {
    key: RsaPrivateKey,
    pub pem: String,
    pub id: String,
    signature: Vec<u8>,
    pub tls: Arc<ServerConfig>,
}

// iOS probes the HTTPS identity before pairing. Verify proof of key ownership
// during TLS, then compare the exact leaf with the PIN-authorized cert in HTTP.
#[derive(Debug)]
struct ClientProof;
impl ClientCertVerifier for ClientProof {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn client_auth_mandatory(&self) -> bool {
        false
    }
    fn verify_client_cert(
        &self,
        leaf: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        if leaf.len() > 8192 {
            return Err(Error::General("client certificate too long".into()));
        }
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        crypto::verify_tls12_signature(
            m,
            c,
            d,
            &provider().signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        crypto::verify_tls13_signature(
            m,
            c,
            d,
            &provider().signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}
impl Identity {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let key = RsaPrivateKey::new(&mut OsRng, 2048)?;
        let der = key.to_pkcs8_der()?;
        let pair = rcgen::KeyPair::try_from(der.as_bytes())?;
        let mut params = rcgen::CertificateParams::new(vec!["linkplay.local".to_owned()])?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "LinkPlay");
        let cert = params.self_signed(&pair)?;
        let signature = parse_x509_certificate(cert.der())
            .map_err(|_| "certificate")?
            .1
            .signature_value
            .data
            .to_vec();
        let tls = ServerConfig::builder_with_provider(Arc::new(provider()))
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(Arc::new(ClientProof))
            .with_single_cert(
                vec![cert.der().clone()],
                PrivatePkcs8KeyDer::from(der.as_bytes().to_vec()).into(),
            )?;
        let hash = hex::encode(Sha256::digest(cert.der()));
        let id = format!(
            "{}-{}-{}-{}-{}",
            &hash[..8],
            &hash[8..12],
            &hash[12..16],
            &hash[16..20],
            &hash[20..32]
        );
        Ok(Self {
            key,
            pem: cert.pem(),
            signature,
            id,
            tls: Arc::new(tls),
        })
    }
}

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}
enum Stage {
    Challenge,
    Response,
    Secret([u8; 32]),
}
pub struct Pair {
    pub peer: IpAddr,
    pub started: Instant,
    client: Vec<u8>,
    cipher: Aes128,
    secret: [u8; 16],
    challenge: [u8; 16],
    stage: Stage,
}
impl Pair {
    pub fn new(peer: IpAddr, cert: &str, salt: &str, pin: &str) -> Option<Self> {
        let client = parse_x509_pem(&hex::decode(cert).ok()?).ok()?.1.contents;
        parse_x509_certificate(&client).ok()?;
        let salt: [u8; 16] = hex::decode(salt).ok()?.try_into().ok()?;
        let key = digest(&[&salt, pin.as_bytes()]);
        Some(Self {
            peer,
            started: Instant::now(),
            client,
            cipher: Aes128::new_from_slice(&key[..16]).ok()?,
            secret: random(),
            challenge: random(),
            stage: Stage::Challenge,
        })
    }
    pub fn step(
        &mut self,
        host: &Identity,
        q: &super::Query,
        paired: &mut Option<Vec<u8>>,
    ) -> Option<String> {
        match self.stage {
            Stage::Challenge => {
                let mut challenge: [u8; 16] = hex::decode(q.get("clientchallenge")?)
                    .ok()?
                    .try_into()
                    .ok()?;
                self.cipher.decrypt_block((&mut challenge).into());
                let mut response = digest(&[&challenge, &host.signature, &self.secret]).to_vec();
                response.extend(self.challenge);
                for block in response.chunks_exact_mut(16) {
                    self.cipher.encrypt_block(block.into());
                }
                self.stage = Stage::Response;
                Some(format!(
                    "<challengeresponse>{}</challengeresponse>",
                    hex::encode(response)
                ))
            }
            Stage::Response => {
                let mut hash: [u8; 32] = hex::decode(q.get("serverchallengeresp")?)
                    .ok()?
                    .try_into()
                    .ok()?;
                for block in hash.chunks_exact_mut(16) {
                    self.cipher.decrypt_block(block.into());
                }
                self.stage = Stage::Secret(hash);
                let sig = host
                    .key
                    .sign_with_rng(
                        &mut OsRng,
                        Pkcs1v15Sign::new::<Sha256>(),
                        &Sha256::digest(self.secret),
                    )
                    .ok()?;
                Some(format!(
                    "<pairingsecret>{}{}</pairingsecret>",
                    hex::encode(self.secret),
                    hex::encode(sig)
                ))
            }
            Stage::Secret(hash) => {
                let bytes = hex::decode(q.get("clientpairingsecret")?).ok()?;
                let (secret, sig) = bytes.split_at_checked(16)?;
                let cert = parse_x509_certificate(&self.client).ok()?.1;
                if digest(&[&self.challenge, &cert.signature_value.data, secret]) != hash {
                    return None;
                }
                let key = RsaPublicKey::from_public_key_der(cert.public_key().raw).ok()?;
                key.verify(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(secret), sig)
                    .ok()?;
                *paired = Some(self.client.clone());
                Some(String::new())
            }
        }
    }
}
