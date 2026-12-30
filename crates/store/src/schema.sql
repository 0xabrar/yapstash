CREATE TABLE info(
  schema   INTEGER NOT NULL,
  generation INTEGER NOT NULL DEFAULT (random()),
  saved_at INTEGER
) STRICT;

CREATE TABLE chats(
  id           INTEGER PRIMARY KEY,
  app          TEXT NOT NULL,
  kind         TEXT NOT NULL,
  entry_count INTEGER NOT NULL DEFAULT 0 CHECK(entry_count>=0),
  title        TEXT,
  project      TEXT,
  provider     TEXT,
  model        TEXT,
  started_at   INTEGER,
  last_at      INTEGER,
  finished_at  INTEGER,
  finished_how TEXT,
  state        TEXT NOT NULL CHECK(state IN ('live', 'deleted')),
  deleted_at   INTEGER,
  cached_in    INTEGER NOT NULL,
  uncached_in  INTEGER NOT NULL,
  output       INTEGER NOT NULL,
  git          TEXT,
  CHECK((finished_at IS NULL) = (finished_how IS NULL)),
  CHECK((deleted_at IS NULL) = (state = 'live'))
) STRICT;


CREATE TABLE chat_links(
  child INTEGER PRIMARY KEY REFERENCES chats(id),
  parent INTEGER NOT NULL REFERENCES chats(id),
  kind TEXT NOT NULL,
  CHECK(parent <> child)
) STRICT;
CREATE INDEX by_parent ON chat_links(parent);

CREATE TABLE sources(
  source_key INTEGER PRIMARY KEY,
  store      TEXT NOT NULL,
  id         TEXT NOT NULL,
  chat_id    INTEGER NOT NULL REFERENCES chats(id),
  ref        TEXT NOT NULL,
  present    INTEGER NOT NULL,
  gone_at    INTEGER,
  read_up_to BLOB NOT NULL,
  checked_at INTEGER,
  cached_in   INTEGER NOT NULL,
  uncached_in INTEGER NOT NULL,
  output      INTEGER NOT NULL,
  UNIQUE(store, id),
  CHECK((gone_at IS NULL) = (present = 1))
) STRICT;
CREATE INDEX sources_of_chat ON sources(chat_id);


CREATE TABLE blocks(
  id INTEGER PRIMARY KEY,
  chat_id INTEGER NOT NULL REFERENCES chats(id),
  seq INTEGER NOT NULL,
  first_at INTEGER NOT NULL,
  last_at INTEGER NOT NULL,
  body BLOB NOT NULL,
  UNIQUE(chat_id,seq)
) STRICT;

CREATE TABLE entries(
  id INTEGER PRIMARY KEY,
  block_id INTEGER NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
  slot INTEGER NOT NULL CHECK(slot>=0),
  UNIQUE(block_id,slot)
) STRICT;

CREATE TABLE texts(
  id INTEGER PRIMARY KEY,
  body BLOB NOT NULL
) STRICT;

CREATE TABLE block_texts(
  block_id INTEGER NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
  text_id INTEGER NOT NULL REFERENCES texts(id),
  PRIMARY KEY(block_id,text_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX by_text ON block_texts(text_id);
