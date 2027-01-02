//! Schlüssel-Handling.
//!
//! Ein Hauptschlüssel (aus Datei oder Passphrase) wird nie direkt
//! verwendet. Per HKDF-SHA256 werden daraus getrennte Schlüssel für jeden Zweck
//! abgeleitet, damit ein Zweck nie den Schlüssel eines anderen kennt.

use std::{
    fmt, fs,
    io::{self, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{backup, token};

/// Mindestlänge des Inhalts der Schlüsseldatei in Bytes.
pub const MIN_KEY_FILE_LEN: usize = 32;
/// Höchstlänge, damit niemand versehentlich eine riesige Datei einliest.
const MAX_KEY_FILE_LEN: u64 = 4096;
/// Was schon vor der Datenbank im Datenverzeichnis liegen darf: nichts davon ist
/// mit dem Hauptschlüssel verschlüsselt. `lost+found` bringt ein eigenes Dateisystem mit.
const WITHOUT_KEY: [&str; 4] = ["lock", "tls", "settings", "lost+found"];

/// Zweck eines abgeleiteten Schlüssels. Die Kennungen sind Teil des Formats
/// und dürfen sich nie ändern.
#[derive(Debug, Clone, Copy)]
pub enum Purpose {
    /// SQLCipher-Schlüssel der Datenbank.
    Database,
    /// Verschlüsselung der Dateiablage.
    Blobs,
    /// HMAC für Dateinamen in der Ablage.
    BlobNames,
    /// Prüfsumme (HMAC) über ganze Backup-Dateien.
    Backups,
}

impl Purpose {
    fn info(self) -> &'static [u8] {
        match self {
            Self::Database => b"knowledgebase/v1/database",
            Self::Blobs => b"knowledgebase/v1/blobs",
            Self::BlobNames => b"knowledgebase/v1/blob-names",
            Self::Backups => b"knowledgebase/v1/backups",
        }
    }
}

/// Hauptschlüssel, wird beim Verwerfen aus dem Speicher gelöscht.
#[derive(Clone)]
pub struct MasterKey(Zeroizing<Vec<u8>>);

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(***)")
    }
}

/// Fehler beim Laden des Schlüssels.
#[derive(Debug)]
pub enum KeyError {
    /// Datei fehlt oder ist nicht lesbar.
    Io(io::Error),
    /// Datei ist für Gruppe oder andere lesbar.
    Permissions(u32),
    /// Inhalt zu kurz oder zu lang.
    Length(usize),
    /// Kein Schlüssel, aber schon Daten: Ein neuer passte nicht dazu.
    Missing,
    /// Neuer Schlüssel ließ sich nicht anlegen.
    Create(io::Error),
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "Schlüsseldatei nicht lesbar: {e}"),
            Self::Permissions(mode) => write!(
                f,
                "Schlüsseldatei hat Rechte {mode:o}, erlaubt sind nur Rechte für den Besitzer \
                 (z. B. 400)"
            ),
            Self::Length(n) => write!(
                f,
                "Schlüsseldatei hat {n} Byte, nötig sind mindestens {MIN_KEY_FILE_LEN} \
                 (z. B. 'head -c 32 /dev/urandom | base64')"
            ),
            Self::Missing => f.write_str(
                "Der Hauptschlüssel fehlt, es gibt aber schon Daten. Ein neuer könnte sie nicht \
                 lesen, deshalb wird keiner angelegt. Den bisherigen Schlüssel zurücklegen, siehe \
                 „Von 1.1.0 oder älter“ in docs/installation.md",
            ),
            Self::Create(e) => write!(f, "Hauptschlüssel lässt sich nicht anlegen: {e}"),
        }
    }
}

impl std::error::Error for KeyError {}

impl MasterKey {
    /// Lädt den Schlüssel aus einer Datei (Docker-Secret). Die Datei darf nur
    /// für ihren Besitzer lesbar sein; umgebende Leerzeichen werden ignoriert.
    pub fn from_file(path: &Path) -> Result<Self, KeyError> {
        let file = fs::File::open(path).map_err(KeyError::Io)?;
        let meta = file.metadata().map_err(KeyError::Io)?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(KeyError::Permissions(mode));
        }
        let mut buf = Zeroizing::new(Vec::new());
        file.take(MAX_KEY_FILE_LEN + 1)
            .read_to_end(&mut buf)
            .map_err(KeyError::Io)?;
        Self::from_bytes(&buf)
    }

    /// Schlüssel aus 32 binären Bytes (aus der Passphrase abgeleitet). Anders als
    /// beim Datei-Inhalt wird nichts gekürzt: jedes Byte zählt.
    pub fn from_derived(raw: &[u8; 32]) -> Self {
        Self(Zeroizing::new(raw.to_vec()))
    }

    /// Schlüssel aus dem Inhalt einer Schlüsseldatei (umgebende Leerzeichen zählen nicht).
    pub(crate) fn from_bytes(raw: &[u8]) -> Result<Self, KeyError> {
        let trimmed = raw.trim_ascii();
        if trimmed.len() < MIN_KEY_FILE_LEN || trimmed.len() as u64 > MAX_KEY_FILE_LEN {
            return Err(KeyError::Length(trimmed.len()));
        }
        Ok(Self(Zeroizing::new(trimmed.to_vec())))
    }

    /// Leitet einen 256-Bit-Schlüssel für einen Zweck ab.
    pub fn derive(&self, purpose: Purpose) -> Zeroizing<[u8; 32]> {
        let hk = Hkdf::<Sha256>::new(Some(b"knowledgebase-hkdf-salt-v1"), &self.0);
        let mut out = Zeroizing::new([0u8; 32]);
        // 32 Byte liegen weit unter der HKDF-Grenze (255 * 32), expand kann hier nicht
        // scheitern. Falls doch: beenden, statt mit einem bekannten Schlüssel zu arbeiten.
        if hk.expand(purpose.info(), out.as_mut_slice()).is_err() {
            tracing::error!("Schlüsselableitung fehlgeschlagen");
            std::process::abort();
        }
        out
    }
}

/// Legt beim allerersten Start einen Hauptschlüssel an und meldet, ob sie das getan
/// hat. Nur wenn der Ordner der Schlüsseldatei ein eigenes Volume ist: Sonst ginge der
/// Schlüssel mit dem Container verloren. Fehlt es, meldet [`MasterKey::from_file`] den
/// fehlenden Schlüssel. Braucht die Sperre auf das Datenverzeichnis.
pub fn provide(path: &Path, data_dir: &Path) -> Result<bool, KeyError> {
    let Some(dir) = path.parent() else {
        return Ok(false);
    };
    if fs::symlink_metadata(path).is_ok() || !backup::is_mount(dir).map_err(KeyError::Io)? {
        return Ok(false);
    }
    create_for_empty(path, data_dir)?;
    Ok(true)
}

fn create_for_empty(path: &Path, data_dir: &Path) -> Result<(), KeyError> {
    if has_data(data_dir).map_err(KeyError::Io)? {
        return Err(KeyError::Missing);
    }
    create(path).map_err(KeyError::Create)
}

/// Liegt etwas im Datenverzeichnis, das zu einem Schlüssel gehören könnte? Was die App
/// nicht kennt, zählt mit; leere Ordner nicht.
fn has_data(data_dir: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(data_dir)? {
        let entry = entry?;
        if WITHOUT_KEY.iter().any(|n| entry.file_name() == *n) {
            continue;
        }
        if !entry.file_type()?.is_dir() || fs::read_dir(entry.path())?.next().is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Schreibt einen neuen Schlüssel: erst vollständig daneben, dann unter seinem Namen.
/// So gibt es nie einen halben, und ein vorhandener wird nie ersetzt.
fn create(path: &Path) -> io::Result<()> {
    let raw = Zeroizing::new(token::random32().map_err(io::Error::other)?);
    let text = Zeroizing::new(token::hex(raw.as_slice()));
    let part = path.with_extension("neu");
    match fs::remove_file(&part) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&part)?;
    file.write_all(text.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::hard_link(&part, path)?;
    fs::remove_file(&part)?;
    if let Some(dir) = path.parent() {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_short_and_accepts_long_enough() {
        assert!(matches!(
            MasterKey::from_bytes(b"short"),
            Err(KeyError::Length(5))
        ));
        assert!(MasterKey::from_bytes(&[b'a'; 32]).is_ok());
        assert!(MasterKey::from_bytes(&[b'a'; 5000]).is_err());
    }

    #[test]
    fn derived_keys_differ_per_purpose_and_are_stable() {
        let k = MasterKey::from_bytes(b"  0123456789abcdef0123456789abcdef\n").unwrap();
        let k2 = MasterKey::from_bytes(b"0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(*k.derive(Purpose::Database), *k2.derive(Purpose::Database));
        assert_ne!(*k.derive(Purpose::Database), *k.derive(Purpose::Blobs));
        assert_ne!(*k.derive(Purpose::Database), [0u8; 32]);
    }

    #[test]
    fn file_permissions_checked() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("key");
        let mut f = fs::File::create(&p).unwrap();
        f.write_all(&[b'x'; 40]).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            MasterKey::from_file(&p),
            Err(KeyError::Permissions(0o644))
        ));
        fs::set_permissions(&p, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(MasterKey::from_file(&p).is_ok());
    }

    #[test]
    fn new_key_only_without_data() {
        let (keys, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let path = keys.path().join("master_key");
        // Was vor der Datenbank entsteht, zählt nicht als Daten.
        fs::write(data.path().join("lock"), "").unwrap();
        fs::create_dir(data.path().join("tls")).unwrap();
        fs::write(data.path().join("tls/cert.pem"), "x").unwrap();
        fs::create_dir(data.path().join("blobs")).unwrap();
        // Rest eines abgebrochenen Starts.
        fs::write(path.with_extension("neu"), "halb").unwrap();
        create_for_empty(&path, data.path()).unwrap();
        let first = fs::read(&path).unwrap();
        assert!(MasterKey::from_file(&path).is_ok());
        assert_eq!(fs::read_dir(keys.path()).unwrap().count(), 1);

        // Ein vorhandener Schlüssel wird nie ersetzt.
        assert!(matches!(
            create_for_empty(&path, data.path()),
            Err(KeyError::Create(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), first);

        for file in ["blobs/ab", "db/vault", "backups/a.kbb", "unbekannt"] {
            let other = tempfile::tempdir().unwrap();
            let file = other.path().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "x").unwrap();
            let path = other.path().with_extension("key");
            assert!(matches!(
                create_for_empty(&path, other.path()),
                Err(KeyError::Missing)
            ));
            assert!(!path.exists());
        }
    }

    #[test]
    fn new_key_only_in_its_own_volume() {
        let (keys, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let path = keys.path().join("master_key");
        assert!(!provide(&path, data.path()).unwrap());
        assert!(!path.exists());
    }

    #[test]
    fn debug_does_not_leak() {
        let k = MasterKey::from_bytes(&[b'z'; 32]).unwrap();
        assert_eq!(format!("{k:?}"), "MasterKey(***)");
    }
}
