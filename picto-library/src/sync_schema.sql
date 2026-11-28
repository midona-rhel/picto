-- The tables of the sync file, a SQLite database next to the library
-- database. The statements create only what is missing, so they run every
-- time the file is opened.
--
-- A change record is (kind, key, field, value, timestamp). The timestamp is a
-- hybrid logical clock: wall time in milliseconds, a counter and the device
-- id of the computer that recorded it, compared in that order.

-- The device id and the clock of this library, and the library revision that
-- the recorder has recorded up to. While the library syncs through a cloud
-- folder, the row also holds the id of the cloud library, the path of the
-- cloud folder that holds it, the machine id of the computer that last
-- synced this copy, the sequence number of the last change file this device
-- wrote, whether sync is paused, when this device last wrote its
-- device.json, in milliseconds since 1970, and the base snapshots that
-- sync_value was last built from (a JSON list of snapshot ids) with, for each
-- device, the greatest of their covers (a JSON object).
CREATE TABLE IF NOT EXISTS sync_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    device_id TEXT NOT NULL,
    clock_ms INTEGER NOT NULL,
    clock_counter INTEGER NOT NULL,
    recorded_revision INTEGER NOT NULL,
    library_id TEXT,
    cloud_folder TEXT,
    machine_id TEXT,
    written_seq INTEGER NOT NULL DEFAULT 0,
    paused INTEGER NOT NULL DEFAULT 0,
    synced_at_ms INTEGER,
    adopted_snapshots TEXT NOT NULL DEFAULT '[]',
    adopted_covers TEXT NOT NULL DEFAULT '{}'
) STRICT;

-- The snapshots of the cloud library that this computer has seen without a
-- manifest or without all their shards, with the time it first saw each one
-- so, in milliseconds since 1970. A snapshot that stays incomplete for seven
-- days from then is deleted.
CREATE TABLE IF NOT EXISTS sync_incomplete (
    snapshot_id TEXT PRIMARY KEY,
    first_seen_ms INTEGER NOT NULL
) STRICT;

-- The originals in the cloud folder that no item record of the synced values
-- named when this computer last wrote a snapshot, with the time it first saw
-- each one so, in milliseconds since 1970. Such an original is deleted once a
-- snapshot of another device, written at least seven days after that time,
-- does not name it either.
CREATE TABLE IF NOT EXISTS sync_unnamed (
    hash TEXT PRIMARY KEY,
    first_seen_ms INTEGER NOT NULL
) STRICT;

-- For each other device, the sequence number of the last of its change files
-- that this library has read and merged.
CREATE TABLE IF NOT EXISTS sync_read (
    device_id TEXT PRIMARY KEY,
    seq INTEGER NOT NULL
) STRICT;

-- Every sync key that the synced values or the library know, with the
-- number that stands for it in sync_value. local_id is the local entity
-- (item, collection, tag, tag group, folder, smart folder) that had this key
-- when the recorder last recorded it; it stays after the entity is deleted,
-- so that an item that an undo brings back under the same local id is
-- recognized. A local id is unique across kinds and never used again,
-- because every kind takes its ids from library_meta.next_local_id. The
-- library's settings, view settings and duplicate decisions have no local
-- id.
CREATE TABLE IF NOT EXISTS sync_identity (
    entity INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    local_id INTEGER UNIQUE,
    UNIQUE(kind, key)
) STRICT;

-- The number that stands for each device id in sync_value.
CREATE TABLE IF NOT EXISTS sync_device (
    device INTEGER PRIMARY KEY,
    device_id TEXT NOT NULL UNIQUE
) STRICT;

-- The synced values: for each field of each entity, the change record with
-- the latest timestamp. `value` is JSON. A field `tag:<name>` or
-- `folder:<uuid>` is stored as the field `tag` or `folder` with the tag or
-- folder as `target`; other fields have the target 0. For the other fields
-- `reference` is the entity that the value names. Targets and references
-- find the entities that refer to a key when that key's entity appears or
-- disappears. The key starts with the field, so that a change of one field
-- on many entities (a rating or a tag given to 200,000 items) writes few
-- pages.
CREATE TABLE IF NOT EXISTS sync_value (
    entity INTEGER NOT NULL,
    field TEXT NOT NULL,
    target INTEGER NOT NULL,
    value TEXT NOT NULL,
    clock_ms INTEGER NOT NULL,
    clock_counter INTEGER NOT NULL,
    device INTEGER NOT NULL,
    reference INTEGER,
    PRIMARY KEY(field, target, entity)
) WITHOUT ROWID, STRICT;
CREATE INDEX IF NOT EXISTS idx_sync_value_entity ON sync_value(entity);
CREATE INDEX IF NOT EXISTS idx_sync_value_reference
    ON sync_value(reference) WHERE reference IS NOT NULL;

-- The change records of this library that no change file holds yet, the
-- latest one for each field, stored as in sync_value. Their device is this
-- library's.
CREATE TABLE IF NOT EXISTS sync_outbox (
    entity INTEGER NOT NULL,
    field TEXT NOT NULL,
    target INTEGER NOT NULL,
    value TEXT NOT NULL,
    clock_ms INTEGER NOT NULL,
    clock_counter INTEGER NOT NULL,
    PRIMARY KEY(field, target, entity)
) WITHOUT ROWID, STRICT;

-- The entities whose synced values still have to be written into the
-- library. State 0: write what the synced values show. State 1: the same,
-- with the entity counted as visible although the synced values delete it;
-- this is an item or collection that came back in the library under its old
-- local id, as an undo of Delete Permanently brings it back. State 2: such an
-- entity was written; the recorder records its full state next. State 3: the
-- records merged for the entity change only its lifecycle, rating, tags,
-- name, notes, links, modification date, view time or sources, which are
-- written into its rows and bitmaps directly.
CREATE TABLE IF NOT EXISTS sync_pending (
    entity INTEGER PRIMARY KEY,
    state INTEGER NOT NULL CHECK (state IN (0, 1, 2, 3))
) STRICT;
-- The next entities to write, and whether any entity waits to be revived or
-- recorded, are found without reading every waiting entity.
CREATE INDEX IF NOT EXISTS sync_pending_state ON sync_pending(state, entity);

-- For each field of a waiting entity that records from other computers
-- changed, the value it had before them, stored as in sync_value. The
-- library holds that value until the entity is written, so the recorder
-- does not take a library value that equals it for a change of the
-- library's own. A value is removed when the entity is written or the
-- recorder records the field.
CREATE TABLE IF NOT EXISTS sync_pending_value (
    entity INTEGER NOT NULL,
    field TEXT NOT NULL,
    target INTEGER NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY(entity, field, target)
) WITHOUT ROWID, STRICT;
-- The waiting entities in the same folder as another are found through this
-- index (`pending_projection`).
CREATE INDEX IF NOT EXISTS sync_pending_value_target ON sync_pending_value(field, target);

-- Copies of the library's membership bitmaps and ordered lists as the
-- recorder last recorded them. Comparing a changed row of the library with
-- its copy gives the roots that entered or left a lifecycle, rating, tag,
-- folder or collection, and the order a list had before.
CREATE TABLE IF NOT EXISTS recorded_bitmap (
    domain INTEGER NOT NULL,
    key_id INTEGER NOT NULL,
    high_bits INTEGER NOT NULL,
    checksum BLOB NOT NULL,
    payload BLOB NOT NULL,
    PRIMARY KEY(domain, key_id, high_bits)
) WITHOUT ROWID, STRICT;
CREATE TABLE IF NOT EXISTS recorded_order (
    owner_kind INTEGER NOT NULL,
    owner_id INTEGER NOT NULL,
    chunk_index INTEGER NOT NULL,
    checksum BLOB NOT NULL,
    payload BLOB NOT NULL,
    PRIMARY KEY(owner_kind, owner_id, chunk_index)
) WITHOUT ROWID, STRICT;

-- The Recently viewed list as the recorder last recorded it: the view time
-- of each root in it, and in recorded_view_state the latest of those times
-- and a checksum of the whole list. Viewing an item writes a time later than
-- every other, so a pass of the recorder finds the new views as the times
-- after `latest`, and the checksum tells whether anything else in the list
-- changed (`record::viewed_changes`).
CREATE TABLE IF NOT EXISTS recorded_view (
    root_id INTEGER PRIMARY KEY,
    viewed_at INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS recorded_view_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    latest INTEGER NOT NULL,
    checksum INTEGER NOT NULL
) STRICT;
