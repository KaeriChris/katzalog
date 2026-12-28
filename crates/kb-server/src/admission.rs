//! Obergrenze für Anfragen, die gleichzeitig in Arbeit sind.
//!
//! Alle Anfragen teilen sich eine Datenbankverbindung und warten dort der Reihe
//! nach. Kommen mehr, als sich in vernünftiger Zeit abarbeiten lassen, lehnt die App
//! weitere sofort ab. Das geschieht vor jeder Bearbeitung: Eine abgewiesene Anfrage
//! hat nichts geändert und lässt sich gefahrlos wiederholen.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use ipnet::IpNet;

use crate::{
    app::{AppState, ClientIp},
    pages,
    server::Refused,
};

/// So viele Anfragen dürfen zugleich in Arbeit sein.
const TOTAL: usize = 512;
/// Davon je Adresse. Ein Browser schickt höchstens 64 über eine Verbindung.
const PER_ADDRESS: usize = 128;
/// Uploads und Downloads, die zugleich beginnen oder hochladen; sie zählen getrennt,
/// weil sie lange dauern können.
const TRANSFERS: usize = 256;
/// Davon je Adresse.
const TRANSFERS_PER_ADDRESS: usize = 64;
/// Gleichzeitige Fragen nach dem Lebenszeichen; auch sie brauchen die Datenbank.
const HEALTH: usize = 16;
/// Davon je Adresse.
const HEALTH_PER_ADDRESS: usize = 4;
/// So viele Sekunden soll ein Client bis zum nächsten Versuch warten.
const RETRY_AFTER: HeaderValue = HeaderValue::from_static("5");

/// Anfragen in Arbeit.
#[derive(Debug)]
pub struct Admission {
    total: usize,
    per_address: usize,
    running: Mutex<Running>,
}

#[derive(Debug, Default)]
struct Running {
    total: usize,
    /// Je Adresse, bei IPv6 je /64: Dort hat ein Rechner beliebig viele.
    by: HashMap<IpNet, usize>,
    refused: Refused,
}

/// Platz einer Anfrage. Er wird frei, wenn die Antwort beginnt.
#[derive(Clone)]
struct Place {
    held: Arc<Mutex<Option<Held>>>,
    limit: Limit,
    ip: IpAddr,
}

#[derive(Debug)]
struct Held {
    admission: Arc<Admission>,
    net: IpNet,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut running = self.admission.running();
        running.total -= 1;
        if let Some(n) = running.by.get_mut(&self.net) {
            *n -= 1;
            if *n == 0 {
                running.by.remove(&self.net);
            }
        }
    }
}

impl Admission {
    fn new(total: usize, per_address: usize) -> Arc<Self> {
        Arc::new(Self {
            total,
            per_address,
            running: Mutex::default(),
        })
    }

    fn running(&self) -> MutexGuard<'_, Running> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Belegt einen Platz; `None`, wenn insgesamt oder für `ip` keiner frei ist.
    fn enter(self: &Arc<Self>, ip: IpAddr) -> Option<Held> {
        let ip = ip.to_canonical();
        let net = match ip {
            IpAddr::V6(_) => IpNet::new(ip, 64).map_or(ip.into(), |n| n.trunc()),
            IpAddr::V4(_) => ip.into(),
        };
        let mut running = self.running();
        let own = running.by.get(&net).copied().unwrap_or_default();
        if running.total >= self.total || own >= self.per_address {
            if let Some(n) = running.refused.count() {
                tracing::warn!(client = %ip, abgewiesen = n, "Zu viele Anfragen gleichzeitig, abgelehnt");
            }
            return None;
        }
        running.total += 1;
        running.by.insert(net, own + 1);
        Some(Held {
            admission: self.clone(),
            net,
        })
    }
}

/// Zustand für [`limit`].
#[derive(Clone)]
pub struct Limit {
    state: Arc<AppState>,
    pages: Arc<Admission>,
    transfers: Arc<Admission>,
    health: Arc<Admission>,
}

impl Limit {
    /// Mit den üblichen Grenzen.
    pub fn new(state: Arc<AppState>) -> Self {
        Self {
            state,
            pages: Admission::new(TOTAL, PER_ADDRESS),
            transfers: Admission::new(TRANSFERS, TRANSFERS_PER_ADDRESS),
            health: Admission::new(HEALTH, HEALTH_PER_ADDRESS),
        }
    }

    fn refuse(&self, headers: &HeaderMap) -> Response {
        // Das Ablagefeld zeigt nur reinen Text an.
        let mut res = if headers.contains_key("x-kb-upload") {
            (StatusCode::SERVICE_UNAVAILABLE, pages::OVERLOADED).into_response()
        } else {
            pages::overloaded(&self.state)
        };
        res.headers_mut().insert(header::RETRY_AFTER, RETRY_AFTER);
        res
    }
}

/// Lässt eine Anfrage nur durch, wenn ein Platz frei ist. Feste Dateien der
/// Oberfläche kosten nichts und kommen immer durch.
pub async fn limit(State(l): State<Limit>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path.starts_with("/static/") {
        return next.run(req).await;
    }
    let Some(ClientIp(ip)) = req.extensions().get().copied() else {
        tracing::error!("Anfrage ohne Client-Adresse abgelehnt");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    // Eigene Plätze: Unter Last soll der Healthcheck die App nicht krank melden.
    let admission = if path == "/healthz" {
        &l.health
    } else {
        &l.pages
    };
    let Some(held) = admission.enter(ip) else {
        return l.refuse(req.headers());
    };
    let place = Place {
        held: Arc::new(Mutex::new(Some(held))),
        limit: l,
        ip,
    };
    req.extensions_mut().insert(place.clone());
    let res = next.run(req).await;
    place.set(None);
    res
}

impl Place {
    fn set(&self, held: Option<Held>) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = held;
    }
}

/// Tauscht nach der Anmeldeprüfung den Platz gegen einen für Übertragungen. Ein
/// Upload dauert bis zu einer halben Stunde und soll so lange keine Seite aufhalten.
pub async fn transfer(req: Request, next: Next) -> Response {
    let Some(place) = req.extensions().get::<Place>() else {
        tracing::error!("Übertragung ohne Platz abgelehnt");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(held) = place.limit.transfers.enter(place.ip) else {
        return place.limit.refuse(req.headers());
    };
    place.set(Some(held));
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_leaves_room_for_others() {
        let a = Admission::new(3, 2);
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let first = a.enter(ip("10.0.0.1")).unwrap();
        let _second = a.enter(ip("::ffff:10.0.0.1")).unwrap();
        assert!(a.enter(ip("10.0.0.1")).is_none(), "Anteil voll");
        let _other = a.enter(ip("fd00::1")).unwrap();
        assert!(a.enter(ip("10.0.0.2")).is_none(), "insgesamt voll");
        drop(first);
        assert!(a.enter(ip("10.0.0.1")).is_some());
        let _same_net = a.enter(ip("fd00::2")).unwrap();
        assert_eq!(a.running().by.len(), 2);
    }
}
