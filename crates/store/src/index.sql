CREATE VIRTUAL TABLE IF NOT EXISTS said USING fts5(text, content='', columnsize=0, detail=none, tokenize='porter unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS titles USING fts5(title, content='chats', content_rowid='id',
  columnsize=0, detail=none, tokenize='porter unicode61');

CREATE TABLE IF NOT EXISTS whole(word TEXT PRIMARY KEY, uses INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS damaged(entry INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS unsure(entry INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS unread(block INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE);

CREATE TRIGGER IF NOT EXISTS title_changed AFTER UPDATE OF title ON chats WHEN OLD.title IS NOT NEW.title
BEGIN
  INSERT INTO titles(titles,rowid,title) SELECT 'delete',OLD.id,OLD.title WHERE OLD.title IS NOT NULL;
  INSERT INTO titles(rowid,title) SELECT NEW.id,NEW.title WHERE NEW.title IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS title_removed AFTER DELETE ON chats WHEN OLD.title IS NOT NULL
BEGIN
  INSERT INTO titles(titles,rowid,title) VALUES('delete',OLD.id,OLD.title);
END;
