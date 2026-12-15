// Use an ephemeral trust root and DNS override only in this test. The request
// still needs to negotiate TLS and authenticate the external hostname.
use super::*;
use std::{fs, process::Command, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_rustls::{
    rustls::{
        pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
        ServerConfig,
    },
    TlsAcceptor,
};

#[tokio::test]
#[ignore = "needs openssl and permission to bind a loopback port"]
async fn https_review_checks_certificate_and_hostname() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let cert = tmp.path().join("cert.pem");
    let key = tmp.path().join("key.pem");
    let generated = Command::new("openssl")
        .current_dir(tmp.path())
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=review.example.test",
            "-addext",
            "subjectAltName=DNS:review.example.test",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
            "-keyout",
            "key.pem",
            "-out",
            "cert.pem",
        ])
        .output()?;
    ensure!(
        generated.status.success(),
        "could not generate a temporary TLS certificate"
    );
    #[allow(
        deprecated,
        reason = "Use the same ring backend as reqwest in this loopback fixture"
    )]
    let server = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from_pem_file(&cert)?],
        PrivateKeyDer::from_pem_file(key)?,
    )?;
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let endpoint_url = format!(
        "https://review.example.test:{}/v1/chat/completions",
        addr.port()
    );
    let cfg = AiConfig {
        api_url: endpoint_url.clone(),
        model: "review-test".into(),
        ..Default::default()
    };
    cfg.validate()?;
    let server_task = tokio::spawn(async move {
        for _ in 0..2 {
            let (tcp, _) = listener.accept().await?;
            ensure!(
                acceptor.accept(tcp).await.is_err(),
                "invalid certificate was accepted"
            );
        }
        let (tcp, _) = listener.accept().await?;
        let tls = acceptor.accept(tcp).await?;
        assert_eq!(tls.get_ref().1.server_name(), Some("review.example.test"));
        let mut stream = BufReader::new(tls);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            ensure!(stream.read_line(&mut request).await? > 0, "unexpected EOF");
        }
        assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1"));
        let headers = request.to_ascii_lowercase();
        assert!(headers.contains("authorization: bearer test-only"));
        let size: usize = headers
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .context("no length")?
            .parse()?;
        let mut bytes = vec![0; size];
        stream.read_exact(&mut bytes).await?;
        let payload: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(payload["model"], "review-test");
        assert!(!payload.to_string().contains("test-only"));
        let body=json!({"choices":[{"message":{"content":r#"{"decision":"approve","reason":"read only"}"#}}]}).to_string();
        stream
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .as_bytes(),
            )
            .await?;
        stream.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    });
    let client = || {
        client_builder()
            .timeout(Duration::from_secs(4))
            .resolve("review.example.test", addr)
            .resolve("wrong.example.test", addr)
    };
    let trusted = client()
        .add_root_certificate(reqwest::Certificate::from_pem(&fs::read(cert)?)?)
        .build()?;
    let url = endpoint(&endpoint_url)?;
    let input = json!({"command":"pwd","history":[]});
    let untrusted = cfg
        .send(&client().build()?, url.clone(), input.clone(), "test-only")
        .await;
    assert_eq!(untrusted.error, Some("AI_CONNECT"));
    let wrong = endpoint(&endpoint_url.replace("review.example.test", "wrong.example.test"))?;
    let mismatch = cfg.send(&trusted, wrong, input.clone(), "test-only").await;
    assert_eq!(mismatch.error, Some("AI_CONNECT"));
    let result = cfg.send(&trusted, url, input, "test-only").await;
    tokio::time::timeout(Duration::from_secs(5), server_task).await???;
    assert_eq!(result.status, Some(200));
    assert_eq!(result.decision, Some(true));
    Ok(())
}
