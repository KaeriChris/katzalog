//! Das Team-Board: ein Board für alle Konten, mit Archiv.
//!
//! Es entsteht mit Migration 0038 und hat feste Listen: kurzfristig, langfristig
//! und Verleih ([`crate::loans`]). **Rechte:** Alle Konten lesen. Genau eine
//! Gruppe, die ein Admin auswählt, darf alles daran ändern; das steht als Rolle
//! „Schreiben“ in [`crate::spaces`]. Dazu zwei Ausnahmen für alle anderen: eine
//! freie Aufgabe übernehmen ([`Card::can_take`]) und an einer mitarbeiten, für die
//! man zuständig ist ([`Card::can_work`]).
//!
//! [`Card::can_take`]: crate::cards::Card::can_take
//! [`Card::can_work`]: crate::cards::Card::can_work

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    boards::{self, Board, Outcome, Refused},
    cards::{self, TOO_MANY_CARDS},
    db::DbError,
    spaces::{Denied, Role},
    token,
};

/// Karten je Seite des Archivs.
pub const PAGE: i64 = 50;

pub const ONLY_TEAM: &str = "Ein Archiv gibt es nur auf dem Team-Board.";

/// Das Team-Board, wie `user` es sieht.
pub fn get(c: &Connection, user: i64, need: Role) -> Result<Result<Board, Denied>, DbError> {
    let id: Option<i64> = c
        .query_row(
            "SELECT b.id FROM boards b JOIN spaces s ON s.id = b.space_id WHERE s.team = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    match id {
        Some(id) => boards::get(c, user, id, need),
        None => Ok(Err(Denied::NotFound)),
    }
}

/// Name der Gruppe, die das Team-Board bearbeitet.
pub fn group_name(c: &Connection) -> Result<Option<String>, DbError> {
    Ok(
        c.query_row("SELECT name FROM groups WHERE team_board = 1", [], |r| {
            r.get(0)
        })
        .optional()?,
    )
}

/// Legt fest, welche Gruppe das Team-Board bearbeitet; `None`: keine. Die Rollen
/// setzen Trigger. `false`, wenn es die Gruppe nicht gibt.
pub fn set_group(c: &mut Connection, group: Option<i64>) -> Result<bool, DbError> {
    let tx = c.transaction()?;
    tx.execute(
        "UPDATE groups SET team_board = 0 WHERE team_board = 1 AND id IS NOT ?1",
        [group],
    )?;
    if let Some(id) = group
        && tx.execute("UPDATE groups SET team_board = 1 WHERE id = ?1", [id])? == 0
    {
        return Ok(false);
    }
    tx.commit()?;
    Ok(true)
}

/// Legt eine Karte ins Archiv oder holt sie zurück (braucht „Schreiben“). Ein
/// verliehenes Gerät ist im Archiv zurückgegeben und wieder verliehen, wenn man
/// es zurückholt.
pub fn archive(c: &mut Connection, user: i64, id: i64, on: bool) -> Outcome<()> {
    let tx = c.transaction()?;
    let card = match cards::get(&tx, user, id, Role::Write)? {
        Ok(k) => k,
        Err(d) => return Ok(Err(d.into())),
    };
    if !card.board.space.team {
        return Ok(Err(Refused::No(ONLY_TEAM)));
    }
    if card.archived_at.is_some() == on {
        return Ok(Ok(()));
    }
    let loan = card.loan.is_some();
    if on {
        tx.execute(
            "UPDATE cards SET archived_at = ?2, \
                    done_at = CASE WHEN ?3 THEN coalesce(done_at, ?2) ELSE done_at END \
             WHERE entry_id = ?1",
            params![id, token::now(), loan],
        )?;
    } else {
        if !cards::has_room(&tx, card.board.id)? {
            return Ok(Err(Refused::No(TOO_MANY_CARDS)));
        }
        // Unten anhängen: Die alte Stelle hat inzwischen eine andere Karte.
        tx.execute(
            "UPDATE cards SET archived_at = NULL, \
                    done_at = CASE WHEN ?2 THEN NULL ELSE done_at END, \
                    position = 1 + (SELECT max(position) FROM cards WHERE list_id = ?3) \
             WHERE entry_id = ?1",
            params![id, loan, card.list_id],
        )?;
    }
    cards::touch(&tx, &card)?;
    tx.commit()?;
    Ok(Ok(()))
}

/// Legt alle erledigten Karten ins Archiv (braucht „Schreiben“).
pub fn archive_done(c: &mut Connection, user: i64) -> Outcome<()> {
    let tx = c.transaction()?;
    let board = match get(&tx, user, Role::Write)? {
        Ok(b) => b,
        Err(d) => return Ok(Err(d.into())),
    };
    // Über den Eintrag, damit auch offene Seiten der Karten davon erfahren.
    tx.execute(
        "UPDATE entries SET updated_at = ?2 WHERE id IN \
         (SELECT k.entry_id FROM cards k JOIN board_lists l ON l.id = k.list_id \
          WHERE l.board_id = ?1 AND k.done_at IS NOT NULL AND k.archived_at IS NULL)",
        params![board.id, token::now()],
    )?;
    tx.execute(
        "UPDATE cards SET archived_at = ?2 WHERE done_at IS NOT NULL AND archived_at IS NULL \
         AND list_id IN (SELECT id FROM board_lists WHERE board_id = ?1)",
        params![board.id, token::now()],
    )?;
    boards::touch(&tx, board.id)?;
    tx.commit()?;
    Ok(Ok(()))
}

/// Karte im Archiv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archived {
    /// Karte.
    pub id: i64,
    /// Titel.
    pub title: String,
    /// Liste, aus der sie kommt.
    pub list: String,
    /// Bei einem verliehenen Gerät: wer es hatte.
    pub borrower: Option<String>,
    /// Erledigt?
    pub done: bool,
    /// Im Archiv seit (Unix-Sekunden).
    pub archived_at: i64,
}

/// Archiv eines Boards, das Neueste zuerst: eine Karte mehr als [`PAGE`], wenn es
/// weitergeht. `page` zählt ab 0. Rechte prüft der Aufrufer mit [`get`].
pub fn archived(c: &Connection, board: i64, page: i64) -> Result<Vec<Archived>, DbError> {
    let mut stmt = c.prepare(
        "SELECT k.entry_id, e.title, l.title, v.borrower, k.done_at IS NOT NULL, k.archived_at \
         FROM cards k JOIN entries e ON e.id = k.entry_id JOIN board_lists l ON l.id = k.list_id \
         LEFT JOIN card_loans v ON v.card_id = k.entry_id \
         WHERE k.archived_at IS NOT NULL AND l.board_id = ?1 \
         ORDER BY k.archived_at DESC, k.entry_id DESC LIMIT ?2 OFFSET ?3",
    )?;
    let rows = stmt.query_map([board, PAGE + 1, page.saturating_mul(PAGE)], |r| {
        Ok(Archived {
            id: r.get(0)?,
            title: r.get(1)?,
            list: r.get(2)?,
            borrower: r.get(3)?,
            done: r.get(4)?,
            archived_at: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        boards::Refused::Denied as No,
        cards::{Answer, CheckChange, Place, tests::with_board},
        comments, entries, folders, groups, links, loans, notes,
        quota::{self, At, Full, Quota, Usage},
        reminders::{self, tests::daily},
        spaces::{self, Change, Refusal},
        tasks::{self, For},
        users,
    };

    /// Anna ist in der Gruppe, Bob nicht. Liefert Gruppe, Board und Listen.
    fn setup(c: &mut Connection, anna: i64) -> (i64, Board, Vec<i64>) {
        let g = groups::create(c, "Planung").unwrap().unwrap();
        groups::add(c, g, anna).unwrap();
        assert!(set_group(c, Some(g)).unwrap());
        let b = get(c, anna, Role::Write).unwrap().unwrap();
        let lists = boards::lists(c, b.id).unwrap();
        assert_eq!(
            lists.iter().map(|l| l.loans).collect::<Vec<_>>(),
            [false, false, true]
        );
        (g, b, lists.into_iter().map(|l| l.id).collect())
    }

    #[tokio::test]
    async fn the_role_follows_exactly_one_group() {
        with_board(|c, w| {
            let role = |c: &Connection, who| get(c, who, Role::Read).unwrap().unwrap().space.role;
            // Ohne Gruppe liest jeder nur, auch Admins.
            c.execute("UPDATE users SET is_admin = 1 WHERE id = ?1", [w.eve])?;
            for who in [w.anna, w.bob, w.eve] {
                assert_eq!(role(c, who), Role::Read);
            }
            let (g, b, _) = setup(c, w.anna);
            assert_eq!([role(c, w.anna), role(c, w.bob)], [Role::Write, Role::Read]);
            groups::add(c, g, w.bob)?;
            assert_eq!(role(c, w.bob), Role::Write);
            groups::remove(c, g, w.bob)?;
            assert_eq!(role(c, w.bob), Role::Read);
            // Andere Gruppen zählen nicht, auch nicht beim Verlassen.
            let other = groups::create(c, "Andere")?.unwrap();
            groups::add(c, other, w.bob)?;
            groups::add(c, other, w.anna)?;
            groups::remove(c, other, w.anna)?;
            assert_eq!([role(c, w.anna), role(c, w.bob)], [Role::Write, Role::Read]);
            // Wechsel der Gruppe, unbekannte Gruppe, löschen.
            assert!(set_group(c, Some(other))?);
            assert_eq!([role(c, w.anna), role(c, w.bob)], [Role::Read, Role::Write]);
            assert!(!set_group(c, Some(99))?);
            assert_eq!(group_name(c)?.as_deref(), Some("Andere"));
            groups::delete(c, other)?;
            assert_eq!(role(c, w.bob), Role::Read);
            assert!(set_group(c, Some(g))? && set_group(c, None)?);
            assert_eq!(role(c, w.anna), Role::Read);
            // Neue Konten lesen sofort mit.
            let zoe = users::create(c, "zoe", "Zoe", "$argon2id$dummy-hash-xx", true)?;
            assert_eq!(role(c, zoe), Role::Read);
            assert_eq!(boards::get(c, zoe, b.id, Role::Read)?.unwrap().id, b.id);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn nothing_else_fits_into_its_space() {
        with_board(|c, w| {
            let (_, b, lists) = setup(c, w.anna);
            let (space, anna) = (b.space.id, w.anna);
            assert_eq!(
                spaces::require(c, anna, space, Role::Write)?.map(|_| ()),
                Err(Denied::Forbidden)
            );
            assert_eq!(
                notes::create(c, anna, space, "x", "")?,
                Err(Denied::Forbidden)
            );
            assert_eq!(
                boards::create(c, anna, space, "Zwei", &[])?,
                Err(No(Denied::Forbidden))
            );
            assert!(folders::create_free(c, anna, space, None, "x")?.is_err());
            // Auch an der App vorbei nicht.
            for sql in [
                "INSERT INTO entries (id, space_id, kind, title, created_at, updated_at) \
                 VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'entries'), ?1, 'note', 'x', 0, 0)",
                "INSERT INTO boards (id, space_id, title, created_at, updated_at) \
                 VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'boards'), ?1, 'x', 0, 0)",
                "DELETE FROM boards WHERE space_id = ?1",
                "DELETE FROM board_lists WHERE board_id IN (SELECT id FROM boards WHERE space_id = ?1)",
                "DELETE FROM spaces WHERE id = ?1",
            ] {
                assert!(c.execute(sql, [space]).is_err(), "{sql}");
            }
            let n = notes::create(c, anna, w.space, "Notiz", "")?.unwrap();
            let into = c.execute("UPDATE entries SET space_id = ?2 WHERE id = ?1", [n, space]);
            assert!(into.is_err());
            // Name und Listen stehen fest.
            let fixed = Refused::No(boards::TEAM_FIXED);
            assert_eq!(boards::rename(c, anna, b.id, "x")?, Err(fixed));
            assert_eq!(boards::delete(c, anna, b.id)?, Err(fixed));
            assert_eq!(boards::add_list(c, anna, b.id, "x")?, Err(fixed));
            assert_eq!(boards::rename_list(c, anna, lists[0], "x")?, Err(fixed));
            assert_eq!(boards::move_list(c, anna, lists[0], None)?, Err(fixed));
            assert_eq!(boards::delete_list(c, anna, lists[0], &[])?, Err(fixed));
            assert_eq!(
                boards::rename(c, w.bob, b.id, "x")?,
                Err(No(Denied::Forbidden))
            );
            // Mitglieder pflegt niemand von Hand, und kein Bereich zeigt es an.
            for ch in [Change::Remove(anna), Change::SetRole(w.bob, Role::Manage)] {
                assert_eq!(
                    spaces::change_member(c, space, ch)?,
                    Err(Refusal::NotShared)
                );
            }
            assert_eq!(
                spaces::assign_manager(c, w.eve, space, w.bob)?,
                Err(Refusal::NotShared)
            );
            assert_eq!(
                spaces::delete_abandoned(c, space)?,
                Err(Refusal::NotShared)
            );
            assert!(spaces::list_for(c, anna)?.iter().all(|s| s.space.id != space));
            assert!(spaces::all_shared(c)?.iter().all(|s| s.id != space));
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn everyone_may_take_a_free_task_and_work_on_it() {
        with_board(|c, w| {
            let (_, _, lists) = setup(c, w.anna);
            let forbidden = Err(No(Denied::Forbidden));
            let k = cards::create(c, w.anna, lists[0], "Aufgabe")?.unwrap().1;
            cards::add_check(c, w.anna, k, "Punkt")?.unwrap();
            let check = cards::checks(c, k)?[0].id;
            comments::add(c, w.anna, k, "Von Anna")?.unwrap();
            let first = comments::of_card(c, k)?[0].id;
            let tick = CheckChange::Done(true);
            // Noch frei: Bob sieht sie, ändert aber nichts.
            assert_eq!(comments::add(c, w.bob, k, "x")?, forbidden);
            assert_eq!(cards::change_check(c, w.bob, k, check, tick)?, forbidden);
            assert_eq!(cards::set_done(c, w.bob, k, true)?, forbidden);
            assert_eq!(
                cards::create(c, w.bob, lists[0], "x")?.map(|_| ()),
                forbidden
            );
            // Übernehmen geht nur für sich selbst.
            assert_eq!(cards::assign(c, w.bob, k, w.eve, true)?, forbidden);
            let offers = |c: &Connection, why| tasks::free(c, w.bob, why).unwrap().rows.len();
            assert_eq!([offers(c, For::Taking), offers(c, For::Sharing)], [1, 0]);
            cards::assign(c, w.bob, k, w.bob, true)?.unwrap();
            assert_eq!(offers(c, For::Taking), 0);
            assert_eq!(tasks::mine(c, w.bob, Answer::Accepted)?.rows.len(), 1);
            // Vergeben: Eve kommt nicht mehr dazu.
            assert_eq!(cards::assign(c, w.eve, k, w.eve, true)?, forbidden);

            cards::change_check(c, w.bob, k, check, tick)?.unwrap();
            comments::add(c, w.bob, k, "Von Bob")?.unwrap();
            let own = comments::of_card(c, k)?[1].id;
            comments::edit(c, w.bob, k, own, "Geändert")?.unwrap();
            assert!(comments::growth(c, w.bob, k, own, "Geändert und länger")?.bytes > 0);
            assert_eq!(
                comments::delete(c, w.bob, k, first)?,
                Err(Refused::No(comments::NOT_ALLOWED))
            );
            cards::set_done(c, w.bob, k, true)?.unwrap();
            cards::set_done(c, w.bob, k, false)?.unwrap();
            // Alles andere bleibt der Gruppe.
            assert_eq!(
                cards::update(c, w.bob, k, 1, "x", "")?.map(|_| ()),
                forbidden
            );
            assert_eq!(cards::set_due(c, w.bob, k, "2030-01-01")?, forbidden);
            assert_eq!(
                cards::move_to(c, w.bob, k, lists[1], Place::Top)?,
                forbidden
            );
            assert_eq!(cards::add_check(c, w.bob, k, "x")?, forbidden);
            assert_eq!(
                cards::change_check(c, w.bob, k, check, CheckChange::Delete)?,
                forbidden
            );
            assert_eq!(cards::assign(c, w.bob, k, w.eve, true)?, forbidden);
            assert_eq!(cards::assign(c, w.bob, k, w.bob, false)?, forbidden);
            assert_eq!(cards::delete(c, w.bob, k)?.map(|_| ()), forbidden);
            assert_eq!(archive(c, w.bob, k, true)?, forbidden);
            assert_eq!(archive_done(c, w.bob)?, forbidden);
            assert_eq!(links::set(c, w.bob, k, 1, true)?, forbidden);
            // Die Speichergrenze gilt auch hier, für die Gruppe wie fürs Mitarbeiten.
            let none = Quota {
                bytes: 0,
                shared: 0,
                entries: 0,
            };
            let add = Usage {
                bytes: 1,
                entries: 0,
            };
            for (who, place) in [
                (w.anna, At::List(lists[0])),
                (w.anna, At::Entry(k)),
                (w.bob, At::Entry(k)),
            ] {
                assert_eq!(quota::check(c, who, place, none, add)?, Err(Full::Shared));
            }
            assert!(crate::tags::remove(c, w.bob, k, "x")?.is_err());
            // Die Gruppe räumt auch fremde Kommentare weg.
            comments::delete(c, w.anna, k, own)?.unwrap();
            // Ablehnen beendet das Mitarbeiten.
            cards::answer(c, w.bob, k, false)?.unwrap();
            assert_eq!(comments::add(c, w.bob, k, "x")?, forbidden);
            assert_eq!(offers(c, For::Taking), 1);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn other_boards_keep_their_rules() {
        with_board(|c, w| {
            // Bob ist auf einem normalen Board zuständig, liest dort aber nur.
            let k = cards::tests::card(c, &w, 0, "Karte");
            let forbidden = Err(No(Denied::Forbidden));
            assert_eq!(cards::assign(c, w.bob, k, w.bob, true)?, forbidden);
            cards::assign(c, w.anna, k, w.bob, true)?.unwrap();
            assert_eq!(comments::add(c, w.bob, k, "x")?, forbidden);
            assert_eq!(cards::set_done(c, w.bob, k, true)?, forbidden);
            assert_eq!(archive(c, w.anna, k, true)?, Err(Refused::No(ONLY_TEAM)));
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn the_archive_hides_cards_until_they_return() {
        with_board(|c, w| {
            let (_, b, lists) = setup(c, w.anna);
            let make = |c: &mut Connection, t: &str| {
                cards::create(c, w.anna, lists[0], t).unwrap().unwrap().1
            };
            let (a, z) = (make(c, "A"), make(c, "Z"));
            cards::assign(c, w.anna, a, w.bob, true)?.unwrap();
            cards::set_due(c, w.anna, a, "2020-01-01")?.unwrap();
            reminders::create(c, w.bob, a, false, &daily("2020-01-01"), 0)?.unwrap();
            let shown = |c: &Connection| -> Vec<String> {
                let rows = cards::on_board(c, w.anna, b.id).unwrap();
                rows.into_iter().map(|r| r.title).collect()
            };
            archive(c, w.anna, a, true)?.unwrap();
            assert_eq!(shown(c), ["Z"]);
            assert!(tasks::mine(c, w.bob, Answer::Open)?.rows.is_empty());
            assert!(reminders::upcoming(c, w.bob)?.is_empty());
            assert_eq!(reminders::fire(c, token::now())?, 0);
            let card = cards::get(c, w.bob, a, Role::Read)?.unwrap();
            assert!(!card.overdue && !card.can_work() && card.done_at.is_none());
            // Im Archiv ändert sich nichts, auch für Zuständige nicht.
            let stored = Err(Refused::No(cards::ARCHIVED));
            assert_eq!(cards::set_due(c, w.anna, a, "")?, stored);
            assert_eq!(cards::update(c, w.anna, a, 1, "x", "")?.map(|_| ()), stored);
            assert_eq!(cards::answer(c, w.bob, a, true)?, stored);
            assert_eq!(comments::add(c, w.bob, a, "x")?, stored);
            let tag = ["x".to_owned()];
            assert_eq!(
                crate::tags::add(c, w.anna, a, &tag)?,
                Err(Denied::Forbidden)
            );
            // Zurück ans Ende der Liste.
            archive(c, w.anna, a, false)?.unwrap();
            assert_eq!(shown(c), ["Z", "A"]);
            // Aufräumen nimmt nur Erledigtes.
            cards::set_done(c, w.anna, z, true)?.unwrap();
            archive_done(c, w.anna)?.unwrap();
            assert_eq!(shown(c), ["A"]);
            let old = archived(c, b.id, 0)?;
            assert_eq!(
                (old.len(), old[0].title.as_str(), old[0].done),
                (1, "Z", true)
            );
            assert!(archived(c, b.id, 1)?.is_empty());
            // Löschen geht auch von dort.
            cards::delete(c, w.anna, z)?.unwrap();
            assert!(archived(c, b.id, 0)?.is_empty());
            assert!(entries::get(c, w.anna, z, Role::Read)?.is_err());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn returned_devices_go_to_the_archive() {
        with_board(|c, w| {
            let (_, b, lists) = setup(c, w.anna);
            let verleih = lists[2];
            let raw = loans::tests::raw();
            assert_eq!(
                loans::lend(c, w.bob, verleih, &raw)?,
                Err(No(Denied::Forbidden))
            );
            assert_eq!(
                loans::lend(c, w.anna, lists[0], &raw)?,
                Err(Refused::No(loans::NOT_A_LOAN))
            );
            assert_eq!(
                cards::create(c, w.anna, verleih, "x")?.map(|_| ()),
                Err(Refused::No(loans::NEEDS_DETAILS))
            );
            loans::lend(c, w.anna, verleih, &raw)?.unwrap();
            let row = cards::on_board(c, w.bob, b.id)?.remove(0);
            assert_eq!(
                (row.title.as_str(), row.borrower.as_deref(), row.overdue),
                ("Laptop 0815", Some("Bob"), true)
            );
            let k = row.id;
            // Kein freier Auftrag, und sie bleibt unter „Verleih“.
            assert!(
                tasks::free(c, w.anna, For::Taking)?
                    .rows
                    .iter()
                    .all(|t| t.id != k)
            );
            assert_eq!(
                cards::assign(c, w.bob, k, w.bob, true)?,
                Err(No(Denied::Forbidden))
            );
            assert_eq!(
                cards::move_to(c, w.anna, k, lists[0], Place::Top)?,
                Err(Refused::No(loans::STAYS))
            );
            assert!(
                c.execute(
                    "UPDATE cards SET list_id = ?2 WHERE entry_id = ?1",
                    [k, lists[0]]
                )
                .is_err()
            );
            assert_eq!(
                cards::set_due(c, w.anna, k, "")?,
                Err(Refused::No(loans::HAS_DURATION))
            );
            // Verlängern ändert den Termin, der Titel kommt nur von hier.
            let longer = loans::Raw {
                number: "0816".into(),
                amount: "900".into(),
                ..raw
            };
            loans::update(c, w.anna, k, &longer)?.unwrap();
            cards::update(c, w.anna, k, 1, "Anders", "Mit Ladegerät")?.unwrap();
            let card = cards::get(c, w.anna, k, Role::Read)?.unwrap();
            assert_eq!(card.entry.title, "Laptop 0816");
            assert!(!card.overdue && card.body == "Mit Ladegerät");
            // Zurückgegeben: im Archiv. Zurückholen heißt wieder verliehen.
            cards::set_done(c, w.anna, k, true)?.unwrap();
            assert_eq!(archived(c, b.id, 0)?[0].borrower.as_deref(), Some("Bob"));
            archive(c, w.anna, k, false)?.unwrap();
            assert!(
                cards::get(c, w.anna, k, Role::Read)?
                    .unwrap()
                    .done_at
                    .is_none()
            );
            Ok(())
        })
        .await;
    }
}
