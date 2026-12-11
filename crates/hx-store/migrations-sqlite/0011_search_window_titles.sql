-- Search finds window titles too. New focus records get their title as search
-- text when they are normalized; this fills it in for the ones already stored.
-- The full-text index follows through the update trigger on `normalized`.
UPDATE normalized
SET search_text=json_extract(payload,'$.window_title')
WHERE search_text=''
  AND json_type(payload,'$.window_title')='text'
  AND event_id IN (SELECT id FROM events WHERE kind='focus.span');
