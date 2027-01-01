//! Platz auf dem Datenträger, unabhängig von den Kontingenten der Konten.
//!
//! Ein voller Datenträger hielte auch Datenbank, Anmeldung und Löschen an. Deshalb
//! bleibt immer [`RESERVE`] frei. Zuerst hört auf, was die App von selbst anlegt
//! (Vorschaubilder, gelesene Texte, Vektoren, Anhänge aus Nachrichten), erst danach
//! das, was jemand speichern will.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

/// So viel bleibt für Datenbank und Betrieb frei.
pub const RESERVE: u64 = 256 * 1024 * 1024;
/// So viel Platz bekommt eine Änderung an einer Notiz oder Karte zugesagt, bis sie
/// gespeichert ist. Die längste Notiz belegt mit Version, Suchindex und WAL beim
/// Speichern gut 6 MB.
pub const CHANGE: u64 = 16 * 1024 * 1024;
/// So viel muss über [`RESERVE`] hinaus frei sein, damit die Hintergrundarbeit
/// etwas anlegt. Reicht für je ein Ergebnis aller Durchgänge zugleich, samt
/// Suchindex und der zweiten Schrift im WAL: Vorschau (bis 18 MB) und Text (bis
/// 4 MB, mit Index etwa das Fünffache).
const BACKGROUND: u64 = 128 * 1024 * 1024;

/// Meldung für die Seite, wenn nur noch die Reserve frei ist.
pub const NO_SPACE: &str =
    "Auf dem Server ist nicht mehr genug Speicherplatz frei. Bitte der Verwaltung Bescheid geben.";

/// Freier Platz auf dem Datenträger von `dir` in Byte.
pub fn free_space(dir: &Path) -> std::io::Result<u64> {
    let s = rustix::fs::statvfs(dir)?;
    Ok(s.f_bavail.saturating_mul(s.f_frsize))
}

/// Der Datenträger der Ablage.
#[derive(Debug, Clone)]
pub struct Disk(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    dir: PathBuf,
    /// Zugesagt, aber vielleicht noch nicht geschrieben.
    promised: Mutex<u64>,
    /// Hintergrundarbeit angehalten?
    paused: AtomicBool,
    /// Ersetzt in Tests die Auskunft des Dateisystems.
    #[cfg(test)]
    pretend: Mutex<Option<u64>>,
}

/// Zugesagter Platz; verfällt beim Verwerfen.
#[derive(Debug)]
pub struct Promise {
    disk: Disk,
    bytes: u64,
}

impl Drop for Promise {
    fn drop(&mut self) {
        *self.disk.promised() -= self.bytes;
    }
}

impl Disk {
    /// Datenträger, auf dem `dir` liegt.
    pub fn new(dir: PathBuf) -> Self {
        Self(Arc::new(Inner {
            dir,
            promised: Mutex::new(0),
            paused: AtomicBool::new(false),
            #[cfg(test)]
            pretend: Mutex::new(None),
        }))
    }

    fn promised(&self) -> MutexGuard<'_, u64> {
        self.0
            .promised
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Freier Platz in Byte.
    pub fn free(&self) -> std::io::Result<u64> {
        #[cfg(test)]
        if let Some(n) = *self.0.pretend.lock().unwrap() {
            return Ok(n);
        }
        free_space(&self.0.dir)
    }

    /// Sagt `bytes` zu, wenn danach noch [`RESERVE`] frei ist. Was anderen zugesagt
    /// ist, zählt als belegt: Sonst sähen viele Uploads zugleich denselben Platz.
    pub fn promise(&self, bytes: u64) -> std::io::Result<Option<Promise>> {
        let mut promised = self.promised();
        let need = RESERVE.saturating_add(*promised).saturating_add(bytes);
        if self.free()? < need {
            return Ok(None);
        }
        *promised += bytes;
        Ok(Some(Promise {
            disk: self.clone(),
            bytes,
        }))
    }

    /// Darf die Hintergrundarbeit gerade etwas anlegen? Meldet im Log, wenn sie
    /// anhält und wenn es weitergeht.
    pub fn background(&self) -> bool {
        let need = RESERVE + BACKGROUND + *self.promised();
        let free = match self.free() {
            Ok(n) => n,
            Err(e) => {
                tracing::error!(error = %e, "Freier Speicherplatz nicht feststellbar");
                return false;
            }
        };
        let paused = free < need;
        if self.0.paused.swap(paused, Ordering::Relaxed) != paused {
            if paused {
                tracing::warn!(
                    frei_mb = free / (1024 * 1024),
                    "Datenträger fast voll: Vorschaubilder, Texte, Vektoren und Anhänge warten"
                );
            } else {
                tracing::info!(
                    "Wieder Platz auf dem Datenträger, die Hintergrundarbeit geht weiter"
                );
            }
        }
        !paused
    }

    /// Tut so, als wären `free` Byte frei (`None`: wieder wie es ist).
    #[cfg(test)]
    pub fn pretend(&self, free: Option<u64>) {
        *self.0.pretend.lock().unwrap() = free;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn promises_do_not_overlap_and_leave_the_reserve() {
        let disk = Disk::new(PathBuf::from("/"));
        disk.pretend(Some(RESERVE + 40 * MIB));
        let a = disk.promise(16 * MIB).unwrap().unwrap();
        let _b = disk.promise(16 * MIB).unwrap().unwrap();
        assert!(disk.promise(16 * MIB).unwrap().is_none());
        // Für Kleines reicht es noch.
        assert!(disk.promise(MIB).unwrap().is_some());
        drop(a);
        assert!(disk.promise(16 * MIB).unwrap().is_some());
        disk.pretend(Some(RESERVE - 1));
        assert!(disk.promise(0).unwrap().is_none());
    }

    #[test]
    fn background_work_stops_first() {
        let disk = Disk::new(PathBuf::from("/"));
        disk.pretend(Some(RESERVE + BACKGROUND));
        assert!(disk.background());
        disk.pretend(Some(RESERVE + BACKGROUND - 1));
        assert!(!disk.background());
        assert!(disk.promise(16 * MIB).unwrap().is_some());
    }
}
