//! Wer `http://` eintippt, landet auf HTTPS: derselbe Port, sonst nichts.
//!
//! Über die unverschlüsselte Verbindung kommt nur die Umleitung, nie ein Inhalt der
//! App, und die Anfrage erreicht sie nicht.

use std::{convert::Infallible, net::IpAddr, time::Duration};

use axum::{
    body::Body,
    http::{HeaderValue, Method, Request, Response, StatusCode, Uri, header},
};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};

use crate::net::{SharedPolicy, Verdict};

/// So lange darf die ganze Verbindung dauern.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Mehr Kopfzeilen braucht eine Anfrage hier nicht.
const MAX_BUF: usize = 16 * 1024;

/// Beginnt die Verbindung mit einer HTTP-Anfrage statt mit TLS? Die Methode steht in
/// Großbuchstaben, TLS beginnt mit 0x16. Liest nichts weg.
pub async fn is_plain(stream: &TcpStream) -> std::io::Result<bool> {
    let mut first = [0];
    let n = stream.peek(&mut first).await?;
    Ok(n == 1 && first[0].is_ascii_uppercase())
}

/// Beantwortet eine Anfrage mit der Umleitung und beendet die Verbindung.
pub async fn serve<S>(stream: S, peer: IpAddr, policy: SharedPolicy)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let svc = service_fn(move |req: Request<Incoming>| {
        let res = answer(peer, &policy, &req);
        async move { Ok::<_, Infallible>(res) }
    });
    let conn = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(TIMEOUT)
        .max_buf_size(MAX_BUF)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), svc);
    match tokio::time::timeout(TIMEOUT, conn).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::debug!(%peer, error = %e, "Umleitung auf HTTPS abgebrochen"),
        Err(_) => tracing::debug!(%peer, "Umleitung auf HTTPS: Zeitüberschreitung"),
    }
}

fn answer<B>(peer: IpAddr, policy: &SharedPolicy, req: &Request<B>) -> Response<Body> {
    // Nur Seitenaufrufe: Ein Formular soll der Browser nicht still noch einmal senden.
    let target = matches!(*req.method(), Method::GET | Method::HEAD)
        .then(|| policy.check(peer, req.uri(), req.headers()))
        .filter(|verdict| {
            let allowed = matches!(verdict, Verdict::Allow(_));
            if !allowed {
                tracing::warn!(%peer, grund = ?verdict, "Umleitung auf HTTPS abgelehnt");
            }
            allowed
        })
        .and_then(|_| https(req));
    let mut res = if let Some(target) = target {
        let mut res = Response::new(Body::empty());
        // Vorläufig, damit sich der Browser nichts merkt: Später steht hier vielleicht
        // ein Reverse Proxy.
        *res.status_mut() = StatusCode::TEMPORARY_REDIRECT;
        res.headers_mut().insert(header::LOCATION, target);
        res
    } else {
        let mut res = Response::new(Body::from("Nur über https:// erreichbar.\n"));
        *res.status_mut() = StatusCode::BAD_REQUEST;
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        res
    };
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// Dieselbe Adresse mit `https://`. Den Host hat [`SharedPolicy::check`] schon geprüft.
fn https<B>(req: &Request<B>) -> Option<HeaderValue> {
    let host = match req.uri().authority() {
        Some(a) => a.as_str(),
        None => req.headers().get(header::HOST)?.to_str().ok()?,
    };
    let path = req.uri().path_and_query().map_or("/", |p| p.as_str());
    // Baut die Adresse neu zusammen; was keine gültige ergibt, fällt durch.
    let uri = Uri::builder()
        .scheme("https")
        .authority(host)
        .path_and_query(path)
        .build()
        .ok()?;
    // Kein Name vor dem Host (`nutzer@…`), der über das Ziel täuscht.
    if uri.authority()?.as_str().contains('@') {
        return None;
    }
    HeaderValue::try_from(uri.to_string()).ok()
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;
    use crate::net::AccessPolicy;

    fn policy() -> SharedPolicy {
        SharedPolicy::new(AccessPolicy::new(
            vec!["192.168.0.0/16".parse().unwrap()],
            Vec::new(),
            vec!["kb.home.arpa".into()],
            Vec::new(),
        ))
    }

    async fn ask(request: &str) -> String {
        let (server, mut client) = tokio::io::duplex(64 * 1024);
        let peer = "192.168.1.5".parse().unwrap();
        let task = tokio::spawn(serve(server, peer, policy()));
        client.write_all(request.as_bytes()).await.unwrap();
        let mut out = String::new();
        client.read_to_string(&mut out).await.unwrap();
        task.await.unwrap();
        out.to_ascii_lowercase()
    }

    #[tokio::test]
    async fn pages_move_to_https_on_the_same_port() {
        for (request, target) in [
            (
                "GET / HTTP/1.1\r\nHost: 192.168.1.10:8080\r\n\r\n",
                "https://192.168.1.10:8080/",
            ),
            (
                "GET /suche?a=1 HTTP/1.1\r\nHost: KB.home.arpa\r\n\r\n",
                "https://kb.home.arpa/suche?a=1",
            ),
            (
                "HEAD //evil.example/ HTTP/1.1\r\nHost: [fd00::1]:8080\r\n\r\n",
                "https://[fd00::1]:8080//evil.example/",
            ),
        ] {
            let res = ask(request).await;
            assert!(res.starts_with("http/1.1 307 "), "{res}");
            assert!(
                res.contains(&format!("\r\nlocation: {target}\r\n")),
                "{res}"
            );
            assert!(!res.contains("set-cookie"), "{res}");
        }
    }

    #[tokio::test]
    async fn everything_else_is_refused() {
        for request in [
            "GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n",
            "GET http://evil.example/ HTTP/1.1\r\nHost: 192.168.1.10\r\n\r\n",
            "GET http://a@192.168.1.10/ HTTP/1.1\r\nHost: 192.168.1.10\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: a@192.168.1.10\r\n\r\n",
            "GET / HTTP/1.1\r\n\r\n",
            "POST /anmelden HTTP/1.1\r\nHost: 192.168.1.10\r\nContent-Length: 0\r\n\r\n",
        ] {
            let res = ask(request).await;
            assert!(res.starts_with("http/1.1 400 "), "{request}: {res}");
            assert!(!res.contains("location:"), "{res}");
        }
    }

    #[tokio::test]
    async fn plain_http_is_told_from_tls() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        for (sent, plain) in [
            (&b"GET /"[..], true),
            (&[0x16, 3, 1][..], false),
            (b"", false),
        ] {
            let mut client = TcpStream::connect(addr).await.unwrap();
            let (mut server, _) = listener.accept().await.unwrap();
            client.write_all(sent).await.unwrap();
            client.shutdown().await.unwrap();
            assert_eq!(is_plain(&server).await.unwrap(), plain);
            // Nichts ist schon gelesen.
            let mut rest = Vec::new();
            server.read_to_end(&mut rest).await.unwrap();
            assert_eq!(rest, sent);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn slow_clients_are_cut_off() {
        let (server, mut client) = tokio::io::duplex(1024);
        let peer = "192.168.1.5".parse().unwrap();
        client.write_all(b"GET / HT").await.unwrap();
        serve(server, peer, policy()).await;
    }
}
