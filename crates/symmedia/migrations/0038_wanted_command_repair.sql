-- The first version of 0037 rebuilt `command` without keeping `wanted.command_id`, so every
-- wish lost the request it came from: the activity page showed requests without their stage,
-- progress or library title. A wish row is written when its request is executed, by the same
-- account and for the same title, so the link is restored from those. Wishes imported without
-- a request (Mediarium) have no matching command and stay unlinked.
UPDATE wanted SET command_id = (
    SELECT c.id FROM command c
     WHERE c.kind = 'wanted' AND c.state = 'executed'
       AND c.account_id IS wanted.account_id
       AND json_extract(c.payload, '$.kind') = wanted.kind
       AND ((wanted.wikidata_id IS NOT NULL AND json_extract(c.payload, '$.wikidata_id') = wanted.wikidata_id)
            OR (wanted.tvmaze_id IS NOT NULL AND json_extract(c.payload, '$.tvmaze_id') = wanted.tvmaze_id))
       AND NOT EXISTS (SELECT 1 FROM wanted o WHERE o.command_id = c.id)
     ORDER BY abs(COALESCE(c.decided_at, c.created_at) - wanted.created_at), c.id DESC
     LIMIT 1)
 WHERE command_id IS NULL;
