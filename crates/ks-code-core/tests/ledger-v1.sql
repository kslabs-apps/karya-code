-- A ledger written by version 1 of the schema, with events of version 1. Frozen: never edit it.
CREATE TABLE events (
    seq     INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms   INTEGER NOT NULL,
    version INTEGER NOT NULL,
    payload TEXT    NOT NULL
) STRICT;
CREATE TRIGGER events_are_never_changed BEFORE UPDATE ON events
    BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
CREATE TRIGGER events_are_never_deleted BEFORE DELETE ON events
    BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
CREATE TABLE ledger_meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) STRICT, WITHOUT ROWID;
PRAGMA application_id = 1263756108;
PRAGMA user_version = 1;
INSERT INTO events(at_ms, version, payload) VALUES
(1790000000000, 1, 'event = "project-added"
project = "p1"
name = "पुराना काम"
folder = "/work/old"
'),
(1790000000001, 1, 'event = "thread-started"
thread = "t1"
project = "p1"
title = ""

[model]
provider = "one"
model = "large"
'),
(1790000000002, 1, 'event = "thread-renamed"
thread = "t1"
title = "Old question"
'),
(1790000000002, 1, 'event = "message-added"
thread = "t1"
message = "m1"
role = "user"
text = """
Old question
with two lines"""
'),
(1790000000002, 1, 'event = "turn-started"
thread = "t1"
turn = "r1"

[model]
provider = "one"
model = "large"
'),
(1790000000003, 1, 'event = "message-added"
thread = "t1"
message = "m2"
role = "assistant"
text = "Let me look."

[model]
provider = "one"
model = "large"
'),
(1790000000003, 1, 'event = "tool-called"
thread = "t1"
call = "c1"
name = "read"
input = ''{"path":"a.txt"}''
'),
(1790000000004, 1, 'event = "tool-finished"
thread = "t1"
call = "c1"
status = "not-run"
output = ""
'),
(1790000000005, 1, 'event = "message-added"
thread = "t1"
message = "m3"
role = "assistant"
text = "Old answer"

[model]
provider = "one"
model = "large"
'),
(1790000000005, 1, 'event = "turn-ended"
thread = "t1"
turn = "r1"
outcome = "done"
'),
(1790000000006, 1, 'event = "model-switched"
thread = "t1"

[model]
provider = "two"
model = "small"
'),
(1790000000007, 1, 'event = "thread-branched"
thread = "t2"
from = "t1"
at = 4
title = "Second way"
'),
(1790000000008, 1, 'event = "message-added"
thread = "t2"
message = "m4"
role = "user"
text = "other way"
'),
(1790000000008, 1, 'event = "turn-started"
thread = "t2"
turn = "r2"

[model]
provider = "one"
model = "large"
'),
(1790000000009, 1, 'event = "project-renamed"
project = "p1"
name = "पुराना काम"
'),
(1790000000009, 1, 'event = "thread-archived"
thread = "t1"
archived = false
');
