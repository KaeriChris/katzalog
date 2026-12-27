-- 0036: Welche Dateien haben einen gelesenen Text?
--
-- „Ähnliche Inhalte“ sieht nach jeder Änderung nach, ob ein Vektor fehlt (similar.rs).
-- Mit dem Index geht das, ohne alle Texte zu lesen.
CREATE INDEX texts_read ON texts (blob_id) WHERE body IS NOT NULL;
