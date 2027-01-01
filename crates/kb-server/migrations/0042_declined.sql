-- 0042: Wer eine Karte früher abgelehnt hat, ist nicht mehr zuständig.

-- Annehmen und Ablehnen gibt es nicht mehr, seitdem zählt jede Zeile als zuständig.

-- Karten mit Ablehnungen, und ob danach noch jemand zuständig ist.
CREATE TEMP TABLE declined_cards AS
SELECT d.card_id AS id, EXISTS (
    SELECT 1 FROM card_members m JOIN users u ON u.id = m.user_id
    WHERE m.card_id = d.card_id AND m.state <> 'declined' AND u.disabled = 0
) AS others
FROM (SELECT DISTINCT card_id FROM card_members WHERE state = 'declined') d;

-- Fällige gemeinsame Erinnerungen: Ist niemand mehr zuständig, bekommt sie, wer sie
-- angelegt hat. Sonst ginge der Termin verloren.
INSERT INTO reminder_hits (reminder_id, user_id, due_at, show_at)
SELECT r.id, r.created_by, max(h.due_at), max(h.due_at)
FROM declined_cards k
JOIN reminders r ON r.card_id = k.id AND r.for_all = 1
JOIN reminder_hits h ON h.reminder_id = r.id
JOIN entries e ON e.id = r.card_id
JOIN space_members s ON s.space_id = e.space_id AND s.user_id = r.created_by
WHERE k.others = 0
GROUP BY r.id
ON CONFLICT DO NOTHING;

DELETE FROM reminder_hits WHERE EXISTS (
    SELECT 1 FROM reminders r
    JOIN declined_cards k ON k.id = r.card_id
    JOIN card_members m ON m.card_id = r.card_id AND m.user_id = reminder_hits.user_id
    WHERE r.id = reminder_hits.reminder_id AND r.for_all = 1 AND m.state = 'declined'
      AND (k.others = 1 OR r.created_by IS NOT m.user_id)
);

DELETE FROM card_members WHERE state = 'declined';
DROP TABLE declined_cards;
