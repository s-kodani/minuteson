CREATE TRIGGER vocabulary_snapshot_no_update BEFORE UPDATE ON vocabulary_snapshots
BEGIN SELECT RAISE(ABORT, 'vocabulary snapshot is immutable'); END;
