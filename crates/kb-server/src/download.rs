//! Dateien ausliefern, ohne sie ganz in den Speicher zu laden.
//!
//! Eine Datei wird zuerst vollständig geprüft und dann blockweise
//! entschlüsselt gesendet; je Download liegen nur wenige Blöcke im Speicher.
//! Ein Platz bleibt belegt, bis der letzte Block abgeholt ist. Damit langsame
//! oder stehende Verbindungen niemanden aussperren, gibt es eine Grenze je
//! Konto, ein Zeitlimit ohne Fortschritt und eine Mindestrate.

use std::{
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};

use axum::body::Bytes;
use http_body::{Frame, SizeHint};
use rusqlite::Connection;
use tokio::{sync::mpsc, time::Instant};

use crate::{
    blobs::{BlobError, Reader},
    db::{Db, DbError},
    slots::{Slot, Slots},
};

/// Gleichzeitige Downloads insgesamt.
const MAX_TOTAL: usize = 32;
/// Gleichzeitige Downloads je Konto.
const MAX_PER_USER: usize = 6;
/// So lange wartet eine Anfrage auf einen freien Platz.
const WAIT: Duration = Duration::from_secs(10);
/// So lange darf ein Client keinen Block abholen, bevor der Download endet.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// Langsamer (Byte je Sekunde, im Mittel) darf ein Download nicht sein.
const MIN_RATE: u64 = 16 * 1024;

/// So oft wird während des Sendens geprüft, ob das Konto noch darf.
const RECHECK: Duration = Duration::from_secs(5);

/// Zeiten eines Downloads.
#[derive(Debug, Clone, Copy)]
struct Limits {
    stall: Duration,
    recheck: Duration,
}

const LIMITS: Limits = Limits {
    stall: STALL_TIMEOUT,
    recheck: RECHECK,
};

static SLOTS: Slots = Slots::new(MAX_TOTAL, MAX_PER_USER);

/// Woraus ein Download seine Blöcke holt. Blockierend.
pub trait Blocks: Send + 'static {
    /// Nächster Block; `None` am Ende.
    fn next_block(&mut self) -> Result<Option<Vec<u8>>, BlobError>;
}

impl Blocks for Reader {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>, BlobError> {
        Self::next_block(self)
    }
}

/// Wartet auf einen Platz; `None`, wenn nach [`WAIT`] keiner frei ist.
pub async fn slot(user: i64) -> Option<Slot> {
    SLOTS.take(user, WAIT).await
}

/// Fragt die Datenbank, ob ein Download weitergehen darf. Lässt sich das nicht
/// klären, endet er.
pub fn ask(
    db: Db,
    allowed: impl Fn(&Connection) -> Result<bool, DbError> + Clone + Send + 'static,
) -> impl Fn() -> BoxFuture + Send + 'static {
    move || {
        let (db, allowed) = (db.clone(), allowed.clone());
        Box::pin(async move {
            db.call(move |c| allowed(c))
                .await
                .inspect_err(|e| tracing::error!(error = %e, "Download: Zugriff nicht prüfbar"))
                .unwrap_or(false)
        })
    }
}

type BoxFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

/// Antwortkörper aus einer geprüften Datei mit `size` Byte. `allowed` sagt, ob der
/// Download noch weitergehen darf, und wird vor dem
/// ersten Block und dann alle [`RECHECK`] gefragt.
pub fn body<F, A>(reader: impl Blocks, size: u64, slot: Slot, allowed: A) -> FileBody
where
    F: Future<Output = bool> + Send + 'static,
    A: Fn() -> F + Send + 'static,
{
    body_with(reader, size, slot, LIMITS, allowed)
}

/// Wie [`body`], wenn die Länge vorher nicht feststeht. `about` ist etwa die Größe
/// in Byte und zählt nur für die Mindestrate.
pub fn stream<F, A>(reader: impl Blocks, about: u64, slot: Slot, allowed: A) -> FileBody
where
    F: Future<Output = bool> + Send + 'static,
    A: Fn() -> F + Send + 'static,
{
    FileBody {
        left: None,
        ..body_with(reader, about, slot, LIMITS, allowed)
    }
}

fn body_with<F, A>(
    reader: impl Blocks,
    size: u64,
    slot: Slot,
    limits: Limits,
    allowed: A,
) -> FileBody
where
    F: Future<Output = bool> + Send + 'static,
    A: Fn() -> F + Send + 'static,
{
    let (tx, rx) = mpsc::channel(1);
    let deadline = Instant::now() + STALL_TIMEOUT + Duration::from_secs(size / MIN_RATE);
    tokio::spawn(send(reader, tx, slot, limits, deadline, allowed));
    FileBody {
        rx,
        left: Some(size),
        done: false,
    }
}

/// Liest und sendet Block für Block. Endet bei Fehler, Abbruch, Stillstand oder
/// wenn das Konto nicht mehr darf; der Platz wird dann frei.
async fn send<F: Future<Output = bool>>(
    mut reader: impl Blocks,
    tx: mpsc::Sender<Option<Bytes>>,
    _slot: Slot,
    limits: Limits,
    deadline: Instant,
    allowed: impl Fn() -> F,
) {
    // Gleich zu Beginn fragen: Auf den Platz und die Prüfung der Datei zu warten
    // kann dauern.
    let mut checked: Option<Instant> = None;
    loop {
        if checked.is_none_or(|t| t.elapsed() >= limits.recheck) {
            if !allowed().await {
                tracing::info!("Download: Sitzung oder Zugriff beendet, abgebrochen");
                return;
            }
            checked = Some(Instant::now());
        }
        let read = tokio::task::spawn_blocking(move || {
            let block = reader.next_block();
            (reader, block)
        })
        .await;
        let block = match read {
            Ok((r, Ok(Some(b)))) => {
                reader = r;
                b
            }
            Ok((_, Ok(None))) => {
                // Ohne diese Meldung gilt der Download als abgebrochen.
                let _ = tokio::time::timeout(limits.stall, tx.send(None)).await;
                return;
            }
            Ok((_, Err(e))) => {
                tracing::error!(error = %e, "Download: Datei während des Sendens nicht lesbar");
                return;
            }
            Err(e) => {
                tracing::error!(error = %e, "Download: Lesen abgebrochen");
                return;
            }
        };
        match tokio::time::timeout_at(
            deadline.min(Instant::now() + limits.stall),
            tx.send(Some(block.into())),
        )
        .await
        {
            Ok(Ok(())) => {}
            // Client hat die Verbindung beendet.
            Ok(Err(_)) => return,
            Err(_) => {
                tracing::info!("Download: Client zu langsam, beendet");
                return;
            }
        }
    }
}

/// Der Download endete vor dem letzten Byte; die Verbindung wird abgebrochen,
/// damit der Browser die Datei nicht für vollständig hält.
#[derive(Debug)]
pub struct Incomplete;

impl std::fmt::Display for Incomplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Download unvollständig")
    }
}

impl std::error::Error for Incomplete {}

/// Antwortkörper eines Downloads.
#[derive(Debug)]
pub struct FileBody {
    /// `None` am Ende.
    rx: mpsc::Receiver<Option<Bytes>>,
    /// Noch so viele Byte; `None`: unbekannt.
    left: Option<u64>,
    done: bool,
}

impl http_body::Body for FileBody {
    type Data = Bytes;
    type Error = Incomplete;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Incomplete>>> {
        if self.is_end_stream() {
            return Poll::Ready(None);
        }
        Poll::Ready(match ready!(self.rx.poll_recv(cx)) {
            Some(Some(block)) => {
                self.left = self.left.map(|n| n.saturating_sub(block.len() as u64));
                Some(Ok(Frame::data(block)))
            }
            end => {
                self.done = true;
                // Bei bekannter Länge fehlt hier noch etwas.
                (end.is_none() || self.left.is_some()).then_some(Err(Incomplete))
            }
        })
    }

    fn is_end_stream(&self) -> bool {
        self.done || self.left == Some(0)
    }

    fn size_hint(&self) -> SizeHint {
        self.left
            .map_or_else(SizeHint::default, SizeHint::with_exact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        blobs::{BlobStore, Stored},
        keys::MasterKey,
    };

    async fn store(len: usize) -> (tempfile::TempDir, BlobStore, Stored, Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let s = BlobStore::open(dir.path(), &MasterKey::from_derived(&[6; 32])).unwrap();
        let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let p = s.write(&data[..], u64::MAX).await.unwrap();
        let g = s.lock().await;
        let st = s.finish(&g, p).await.unwrap().0;
        drop(g);
        (dir, s, st, data)
    }

    async fn yes() -> bool {
        true
    }

    /// Darf das Konto nicht mehr, endet ein laufender Download mit einem Fehler.
    #[tokio::test]
    async fn ends_when_access_ends() {
        let (_d, s, st, _) = store(400_000).await;
        let slot = slot(-5).await.unwrap();
        let (r, slot) = s.open_checked(&st, slot).await.unwrap();
        let limits = Limits {
            stall: STALL_TIMEOUT,
            recheck: Duration::ZERO,
        };
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let allowed = move || {
            let n = asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move { n < 2 }
        };
        assert!(
            collect(body_with(r, st.size, slot, limits, allowed))
                .await
                .is_err()
        );
    }

    async fn collect(b: FileBody) -> Result<Vec<u8>, axum::Error> {
        axum::body::to_bytes(axum::body::Body::new(b), usize::MAX)
            .await
            .map(|b| b.to_vec())
    }

    /// Ohne bekannte Länge zählt die Meldung vom Ende, sonst gilt der Download als
    /// abgebrochen.
    #[tokio::test]
    async fn streams_end_only_when_complete() {
        struct Parts(u8, bool);
        impl Blocks for Parts {
            fn next_block(&mut self) -> Result<Option<Vec<u8>>, BlobError> {
                self.0 += 1;
                match self.0 {
                    1..=3 => Ok(Some(vec![self.0; 5])),
                    _ if self.1 => Err(BlobError::Corrupt),
                    _ => Ok(None),
                }
            }
        }
        let slot = || async { slot(-6).await.unwrap() };
        let all = collect(stream(Parts(0, false), 0, slot().await, yes)).await;
        assert_eq!(all.unwrap().len(), 15);
        let cut = collect(stream(Parts(0, true), 0, slot().await, yes)).await;
        assert!(cut.is_err());
        // Bekannte Länge, aber zu wenig Inhalt.
        assert!(
            collect(body(Parts(0, false), 16, slot().await, yes))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn sends_everything() {
        for len in [0, 1, 200_000] {
            let (_d, s, st, data) = store(len).await;
            let slot = slot(-1).await.unwrap();
            let (r, slot) = s.open_checked(&st, slot).await.unwrap();
            let b = body(r, st.size, slot, yes);
            assert_eq!(collect(b).await.unwrap(), data, "len {len}");
        }
    }

    /// Stehende Downloads belegen nur die Plätze ihres Kontos.
    #[tokio::test]
    async fn stalled_downloads_block_only_their_account() {
        let (_d, s, st, data) = store(300_000).await;
        let mut stalled = Vec::new();
        for _ in 0..MAX_PER_USER {
            let slot = slot(-2).await.unwrap();
            let (r, slot) = s.open_checked(&st, slot).await.unwrap();
            stalled.push(body(r, st.size, slot, yes));
        }
        let short = Duration::from_millis(100);
        assert!(tokio::time::timeout(short, slot(-2)).await.is_err());
        // Ein anderes Konto lädt trotzdem.
        let other = slot(-3).await.unwrap();
        let (r, other) = s.open_checked(&st, other).await.unwrap();
        assert_eq!(collect(body(r, st.size, other, yes)).await.unwrap(), data);
        // Verbindung weg: Platz sofort wieder frei.
        stalled.pop();
        assert!(slot(-2).await.is_some());
    }

    /// Nach dem Zeitlimit wird der Platz frei, und der Download endet mit
    /// einem Fehler statt mit einer scheinbar ganzen Datei.
    #[tokio::test]
    async fn stalled_download_ends_after_the_limit() {
        let (_d, s, st, _) = store(300_000).await;
        // Alle übrigen Plätze des Kontos sind belegt.
        let mut held = Vec::new();
        for _ in 1..MAX_PER_USER {
            held.push(slot(-4).await.unwrap());
        }
        let last = slot(-4).await.unwrap();
        let (r, last) = s.open_checked(&st, last).await.unwrap();
        let b = {
            let limits = Limits {
                stall: Duration::from_millis(200),
                recheck: RECHECK,
            };
            body_with(r, st.size, last, limits, yes)
        };
        assert!(slot(-4).await.is_some());
        assert!(collect(b).await.is_err());
    }
}
